use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io;
use std::iter::Peekable;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::SystemTime;

use craft::host::PickRequest;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Politeness, Props as _, Show as _};
use craft::ui::controls::disclosure::DisclosureGlyph;
use craft::ui::display::Text;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::primitives::IconSpec;
use egui::Ui;
use serde_json::{Value, json};

use crate::WordApp;
use crate::file_dialogs::{AfterPick, DOCUMENTS};

const MAX_ENTRIES_PER_FOLDER: usize = 512;
const MAX_SCANNED_PER_FOLDER: usize = 20_000;
const MAX_OPEN_FOLDERS: usize = 64;

#[derive(Default)]
pub(crate) struct FolderDocuments {
    root: Option<Root>,
    // Jobs whose replies were discarded still count until their scans finish.
    pending: Arc<AtomicUsize>,
}

struct Root {
    path: PathBuf,
    canonical: Option<PathBuf>,
    folders: BTreeMap<PathBuf, ListingState>,
}

enum ListingState {
    Pending(Receiver<Result<Listing, ReadError>>),
    Ready(Result<Listing, ReadError>),
}

#[derive(Debug)]
enum ReadError {
    LinkedRoot,
    Changed,
    Io(io::Error),
}

impl From<io::Error> for ReadError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

struct ScanSlot(Arc<AtomicUsize>);

impl Drop for ScanSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Listing {
    canonical_root: PathBuf,
    entries: Vec<Entry>,
    warning: Option<io::Error>,
    // Retain the directory position without caching earlier pages or rescanning them.
    next: Option<Box<DirectoryCursor>>,
    later_page: bool,
}

struct DirectoryCursor {
    items: Peekable<fs::ReadDir>,
    stamp: DirectoryStamp,
}

#[derive(PartialEq, Eq)]
struct DirectoryStamp {
    #[cfg(unix)]
    identity: (u64, u64),
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
}

impl DirectoryStamp {
    fn of(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;

        Self {
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino()),
            created: meta.created().ok(),
            modified: meta.modified().ok(),
        }
    }
}

struct Entry {
    path: PathBuf,
    label: String,
    folder: bool,
}

enum Action {
    Toggle(PathBuf),
    Open(PathBuf),
    NextPage(PathBuf),
    FirstPage(PathBuf),
}

impl FolderDocuments {
    fn reserve_scan(&self) -> Option<ScanSlot> {
        self.pending.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| (count < MAX_OPEN_FOLDERS).then_some(count + 1)).ok()?;
        Some(ScanSlot(Arc::clone(&self.pending)))
    }
}

impl Root {
    fn poll(&mut self) {
        for (path, folder) in &mut self.folders {
            let ListingState::Pending(reply) = folder else { continue };
            let listing = match reply.try_recv() {
                Ok(listing) => listing,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => Err(io::Error::from(io::ErrorKind::Interrupted).into()),
            };
            if *path == self.path
                && let Ok(listing) = &listing
            {
                self.canonical = Some(listing.canonical_root.clone());
            }
            *folder = ListingState::Ready(listing);
        }
    }

    fn draw_folder(&self, ui: &mut Ui, path: &Path, action: &mut Option<Action>) {
        let Some(folder) = self.folders.get(path) else { return };
        let listing = match folder {
            ListingState::Pending(_) => {
                Text::new(tl!("Loading folder…")).show(ui);
                return;
            }
            ListingState::Ready(Err(error)) => {
                let message = match error {
                    ReadError::Changed => tl!("This folder changed during browsing.").to_string(),
                    ReadError::Io(error) => format!("{} {error}", tl!("Could not read this folder.")),
                    ReadError::LinkedRoot => {
                        Text::new(tl!("This folder is a link. Choose the folder itself.")).show(ui);
                        return;
                    }
                };
                Text::new(message).show(ui);
                if Button::new(tl!("Start folder scan again")).show(ui).clicked() {
                    *action = Some(Action::FirstPage(path.to_path_buf()));
                }
                return;
            }
            ListingState::Ready(Ok(listing)) => listing,
        };
        if let Some(error) = &listing.warning {
            Notice::new(Tone::Warn, format!("{} {error}", tl!("Some folder entries could not be read.")))
                .layout(NoticeLayout::Inline)
                .announce(Politeness::Polite)
                .show(ui);
            if Button::new(tl!("Start folder scan again")).show(ui).clicked() {
                *action = Some(Action::FirstPage(path.to_path_buf()));
            }
        } else if listing.later_page && Button::new(tl!("Back to first entries")).show(ui).clicked() {
            *action = Some(Action::FirstPage(path.to_path_buf()));
        }
        if listing.next.is_some() && Button::new(tl!("Show next folder entries")).show(ui).clicked() {
            *action = Some(Action::NextPage(path.to_path_buf()));
        }
        if listing.entries.is_empty() && listing.warning.is_none() {
            let message = if listing.next.is_some() {
                tl!("No matching entries in this part of the folder.")
            } else if listing.later_page {
                tl!("No more documents or folders.")
            } else {
                tl!("No documents or folders.")
            };
            Text::new(message).show(ui);
        }
        for entry in &listing.entries {
            ui.push_id(&entry.path, |ui| {
                if entry.folder {
                    let expanded = self.folders.contains_key(&entry.path);
                    let glyph = DisclosureGlyph::new(if expanded { 1.0 } else { 0.0 });
                    if Button::new(entry.label.clone()).icon(IconSpec::glyph(&glyph)).expanded(expanded).show(ui).clicked() {
                        *action = Some(Action::Toggle(entry.path.clone()));
                    }
                    if expanded {
                        ui.indent("children", |ui| self.draw_folder(ui, &entry.path, action));
                    }
                } else if Button::new(entry.label.clone()).show(ui).clicked() {
                    *action = Some(Action::Open(entry.path.clone()));
                }
            });
        }
    }
}

impl WordApp {
    pub(crate) fn pick_documents_folder(&mut self) {
        if wordcraft_engine::file_access::current().is_some() {
            self.backstage_state.open_error = Some(tl!("Choose a folder directly in the WordCraft window.").to_string());
            return;
        }
        self.backstage_state.open_error = None;
        let _ = self.ask_file(PickRequest::folder("documents"), AfterPick::DocumentsFolder { fallback: self.fallback_chooser });
    }

    pub(crate) fn set_documents_folder(&mut self, path: PathBuf) -> Result<Value, String> {
        if wordcraft_engine::file_access::current().is_some() {
            return Err(tl!("Choose a folder directly in the WordCraft window.").to_string());
        }
        if !local_absolute(&path) {
            let error = tl!("Choose a local folder.").to_string();
            self.backstage_state.open_error = Some(error.clone());
            return Err(error);
        }
        let Some(slot) = self.folder_documents.reserve_scan() else {
            let error = tl!("Wait for the current folder scans to finish, then try again.").to_string();
            self.backstage_state.open_error = Some(error.clone());
            return Err(error);
        };
        if !self.has_document() {
            self.run("file.new", json!({}))?;
        }
        let listing = self.scan_documents_folder(path.clone(), path.clone(), None, None, slot);
        self.folder_documents.root = Some(Root { canonical: None, folders: BTreeMap::from([(path.clone(), listing)]), path });
        self.documents_pane_open = true;
        self.ui.backstage = false;
        Ok(json!({"open": true}))
    }

    fn scan_documents_folder(
        &self,
        root: PathBuf,
        path: PathBuf,
        canonical: Option<PathBuf>,
        next: Option<Box<DirectoryCursor>>,
        slot: ScanSlot,
    ) -> ListingState {
        let (send, receive) = mpsc::channel();
        let wake = self.ctx.clone();
        self.host.jobs().spawn(
            "wordcraft-documents-folder",
            Box::new(move || {
                let result = read_folder(&root, &path, canonical.as_deref(), next);
                drop(slot);
                if send.send(result).is_ok()
                    && let Some(ctx) = wake
                {
                    ctx.request_repaint();
                }
            }),
        );
        ListingState::Pending(receive)
    }

    fn toggle_documents_folder(&mut self, path: PathBuf) {
        if wordcraft_engine::file_access::current().is_some() {
            return;
        }
        let Some(root) = self.folder_documents.root.as_mut() else { return };
        if root.folders.contains_key(&path) {
            root.folders.retain(|entry, _| !entry.starts_with(&path));
            return;
        }
        let Some(canonical) = root.canonical.clone() else { return };
        if root.folders.len() >= MAX_OPEN_FOLDERS {
            self.status(tl!("Collapse a folder before opening another one."));
            return;
        }
        let base = root.path.clone();
        let Some(slot) = self.folder_documents.reserve_scan() else {
            self.status(tl!("Wait for the current folder scans to finish, then try again."));
            return;
        };
        let listing = self.scan_documents_folder(base, path.clone(), Some(canonical), None, slot);
        if let Some(root) = self.folder_documents.root.as_mut() {
            root.folders.insert(path, listing);
        }
    }

    fn show_documents_page(&mut self, path: PathBuf, later: bool) {
        if wordcraft_engine::file_access::current().is_some() {
            return;
        }
        // Reserve first so the current page and its cursor can stay put when the queue is full.
        let Some(slot) = self.folder_documents.reserve_scan() else {
            self.status(tl!("Wait for the current folder scans to finish, then try again."));
            return;
        };
        let Some(root) = self.folder_documents.root.as_mut() else { return };
        let canonical = root.canonical.clone();
        if canonical.is_none() && path != root.path {
            return;
        }
        let next = match root.folders.get_mut(&path) {
            Some(ListingState::Ready(Ok(listing))) if later => {
                let Some(next) = listing.next.take() else { return };
                Some(next)
            }
            Some(ListingState::Ready(_)) if !later => None,
            _ => return,
        };
        let base = root.path.clone();
        // Expanded children from the previous page no longer have visible rows.
        root.folders.retain(|entry, _| entry == &path || !entry.starts_with(&path));
        let listing = self.scan_documents_folder(base, path.clone(), canonical, next, slot);
        if let Some(root) = self.folder_documents.root.as_mut() {
            root.folders.insert(path, listing);
        }
    }

    fn open_workspace_document(&mut self, path: &Path) -> Result<Value, String> {
        if wordcraft_engine::file_access::current().is_some() {
            return Err(tl!("Open this document directly in the WordCraft window.").to_string());
        }
        let root = self.folder_documents.root.as_ref().ok_or_else(|| tl!("Choose a folder first.").to_string())?;
        let canonical = root.canonical.as_deref().ok_or_else(|| tl!("Choose a folder first.").to_string())?;
        let usable = path
            .to_str()
            .filter(|_| supported_document(path))
            .filter(|_| checked_entry(&root.path, canonical, path).is_ok_and(|meta| meta.is_file()));
        let Some(usable) = usable else { return Err(tl!("This document is no longer available in the selected folder.").to_string()) };
        self.open_file(usable, None)
    }
}

pub(crate) fn show(app: &mut WordApp, ui: &mut Ui) {
    let Some(root) = app.folder_documents.root.as_mut() else { return };
    root.poll();
    Text::new(root.path.display().to_string()).show(ui);
    let mut action = None;
    egui::ScrollArea::vertical().show(ui, |ui| root.draw_folder(ui, &root.path, &mut action));
    match action {
        Some(Action::Toggle(path)) => app.toggle_documents_folder(path),
        Some(Action::NextPage(path)) => app.show_documents_page(path, true),
        Some(Action::FirstPage(path)) => app.show_documents_page(path, false),
        Some(Action::Open(path)) => {
            if let Err(error) = app.open_workspace_document(&path) {
                app.status(error);
            }
        }
        None => {}
    }
}

fn local_absolute(path: &Path) -> bool {
    #[cfg(windows)]
    if !matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
    ) {
        return false;
    }
    path.is_absolute() && !path.components().any(|part| part == Component::ParentDir)
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn plain_metadata(path: &Path) -> io::Result<Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if is_link(&meta) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(meta)
}

fn checked_entry(root: &Path, canonical_root: &Path, path: &Path) -> io::Result<Metadata> {
    let relative = path.strip_prefix(root).map_err(|_| io::ErrorKind::PermissionDenied)?;
    let mut part = root.to_path_buf();
    let mut meta = plain_metadata(&part)?;
    if !meta.is_dir() || root.canonicalize()? != canonical_root {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    for name in relative.components() {
        let Component::Normal(name) = name else { return Err(io::ErrorKind::PermissionDenied.into()) };
        part.push(name);
        meta = plain_metadata(&part)?;
    }
    if !path.canonicalize()?.starts_with(canonical_root) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(meta)
}

fn supported_document(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| DOCUMENTS.iter().any(|known| known.eq_ignore_ascii_case(ext)))
}

fn read_folder(root: &Path, path: &Path, canonical: Option<&Path>, next: Option<Box<DirectoryCursor>>) -> Result<Listing, ReadError> {
    if !local_absolute(root) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
    }
    let meta = fs::symlink_metadata(root)?;
    if is_link(&meta) {
        return Err(ReadError::LinkedRoot);
    }
    if !meta.is_dir() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
    }
    let canonical_root = match canonical {
        Some(root) => root.to_path_buf(),
        None => root.canonicalize()?,
    };
    let stamp = directory_stamp(root, path, &canonical_root)?;
    let later_page = next.is_some();
    let mut items = match next {
        Some(cursor) if cursor.stamp == stamp => cursor.items,
        Some(_) => return Err(ReadError::Changed),
        None => fs::read_dir(path)?.peekable(),
    };
    let (entries, warning) = collect_entries(&mut items, listing_entry)?;
    let has_next = items.peek().is_some();
    if directory_stamp(root, path, &canonical_root)? != stamp {
        return Err(ReadError::Changed);
    }
    let next = has_next.then(|| Box::new(DirectoryCursor { items, stamp }));
    Ok(Listing { canonical_root, entries, warning, next, later_page })
}

fn directory_stamp(root: &Path, path: &Path, canonical_root: &Path) -> io::Result<DirectoryStamp> {
    if !local_absolute(canonical_root) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let meta = checked_entry(root, canonical_root, path)?;
    if !meta.is_dir() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(DirectoryStamp::of(&meta))
}

fn listing_entry(item: fs::DirEntry) -> io::Result<Option<Entry>> {
    let path = item.path();
    let metadata = fs::symlink_metadata(&path);
    entry_from_metadata(path, item.file_name(), metadata)
}

fn entry_from_metadata(path: PathBuf, label: std::ffi::OsString, metadata: io::Result<Metadata>) -> io::Result<Option<Entry>> {
    let meta = match metadata {
        Ok(meta) => meta,
        // A file can disappear between enumeration and the metadata lookup.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let folder = meta.is_dir();
    if is_link(&meta) || !(folder || meta.is_file() && supported_document(&path)) {
        return Ok(None);
    }
    Ok(label.into_string().ok().map(|label| Entry { path, label, folder }))
}

fn collect_entries<T>(
    items: &mut Peekable<impl Iterator<Item = io::Result<T>>>,
    mut classify: impl FnMut(T) -> io::Result<Option<Entry>>,
) -> io::Result<(Vec<Entry>, Option<io::Error>)> {
    let mut entries = Vec::new();
    let mut warning = None;
    for item in items.by_ref().take(MAX_SCANNED_PER_FOLDER) {
        // An enumeration failure stops the scan. A child metadata failure leaves
        // the directory cursor intact, so keep the other entries on this page.
        match classify(item?) {
            Ok(Some(entry)) => entries.push(entry),
            Ok(None) => continue,
            Err(error) => {
                warning.get_or_insert(error);
                continue;
            }
        }
        if entries.len() == MAX_ENTRIES_PER_FOLDER {
            break;
        }
    }
    if entries.is_empty()
        && items.peek().is_none()
        && let Some(error) = warning
    {
        return Err(error);
    }
    entries.sort_unstable_by(|a, b| b.folder.cmp(&a.folder).then_with(|| a.label.cmp(&b.label)));
    Ok((entries, warning))
}

#[cfg(test)]
mod tests;
