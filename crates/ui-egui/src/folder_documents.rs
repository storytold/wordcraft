use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use craft::host::PickRequest;
use craft::ui::buttons::Button;
use craft::ui::contract::Show as _;
use craft::ui::controls::disclosure::DisclosureGlyph;
use craft::ui::display::Text;
use craft::ui::primitives::IconSpec;
use egui::Ui;
use serde_json::{Value, json};

use crate::WordApp;
use crate::file_dialogs::{AfterPick, DOCUMENTS};

const MAX_ENTRIES_PER_FOLDER: usize = 512;
const MAX_OPEN_FOLDERS: usize = 64;

#[derive(Default)]
pub(crate) struct FolderDocuments {
    root: Option<Root>,
    shown: bool,
}

struct Root {
    path: PathBuf,
    canonical: Option<PathBuf>,
    folders: BTreeMap<PathBuf, Folder>,
}

struct Folder {
    expanded: bool,
    listing: ListingState,
}

enum ListingState {
    Pending(Receiver<io::Result<Listing>>),
    Ready(io::Result<Listing>),
}

struct Listing {
    canonical_root: PathBuf,
    entries: Vec<Entry>,
    truncated: bool,
}

struct Entry {
    path: PathBuf,
    label: String,
    folder: bool,
}

enum Action {
    Toggle(PathBuf),
    Open(PathBuf),
}

impl FolderDocuments {
    pub(crate) fn visible(&self) -> bool {
        self.shown
    }

    pub(crate) fn hide(&mut self) {
        self.shown = false;
    }
}

impl Root {
    fn poll(&mut self) {
        for (path, folder) in &mut self.folders {
            let ListingState::Pending(reply) = &folder.listing else { continue };
            let listing = match reply.try_recv() {
                Ok(listing) => listing,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => Err(io::ErrorKind::Interrupted.into()),
            };
            if *path == self.path {
                self.canonical = listing.as_ref().ok().map(|value| value.canonical_root.clone());
            }
            folder.listing = ListingState::Ready(listing);
        }
    }

    fn draw_folder(&self, ui: &mut Ui, path: &Path, action: &mut Option<Action>) {
        let Some(folder) = self.folders.get(path).filter(|folder| folder.expanded) else { return };
        let listing = match &folder.listing {
            ListingState::Pending(_) => {
                Text::new(tl!("Loading folder…")).show(ui);
                return;
            }
            ListingState::Ready(Err(error)) => {
                Text::new(format!("{} {error}", tl!("Could not read this folder."))).show(ui);
                return;
            }
            ListingState::Ready(Ok(listing)) => listing,
        };
        if listing.entries.is_empty() {
            Text::new(tl!("No documents or folders.")).show(ui);
        }
        for entry in &listing.entries {
            ui.push_id(&entry.path, |ui| {
                if entry.folder {
                    let expanded = self.folders.get(&entry.path).is_some_and(|folder| folder.expanded);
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
        if listing.truncated {
            Text::new(tl!("This folder has more entries than can be shown.")).show(ui);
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
        if !self.has_document() {
            self.run("file.new", json!({}))?;
        }
        let listing = self.scan_documents_folder(path.clone(), path.clone(), None);
        self.folder_documents =
            FolderDocuments { root: Some(Root { canonical: None, folders: BTreeMap::from([(path.clone(), listing)]), path }), shown: true };
        self.ui.backstage = false;
        Ok(json!({"open": true}))
    }

    fn scan_documents_folder(&self, root: PathBuf, path: PathBuf, canonical: Option<PathBuf>) -> Folder {
        let (send, receive) = mpsc::channel();
        let wake = self.ctx.clone();
        self.host.jobs().spawn(
            "wordcraft-documents-folder",
            Box::new(move || {
                let result = read_folder(&root, &path, canonical.as_deref());
                if send.send(result).is_ok()
                    && let Some(ctx) = wake
                {
                    ctx.request_repaint();
                }
            }),
        );
        Folder { expanded: true, listing: ListingState::Pending(receive) }
    }

    fn toggle_documents_folder(&mut self, path: PathBuf) {
        if wordcraft_engine::file_access::current().is_some() {
            return;
        }
        let Some(root) = self.folder_documents.root.as_mut() else { return };
        if let Some(folder) = root.folders.get_mut(&path) {
            folder.expanded = !folder.expanded;
            return;
        }
        let Some(canonical) = root.canonical.clone() else { return };
        if root.folders.len() >= MAX_OPEN_FOLDERS {
            self.status(tl!("Choose the folder again to clear the list of expanded folders."));
            return;
        }
        let base = root.path.clone();
        let listing = self.scan_documents_folder(base, path.clone(), Some(canonical));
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

fn plain_metadata(path: &Path) -> io::Result<Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    if meta.file_type().is_symlink() {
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

fn read_folder(root: &Path, path: &Path, canonical: Option<&Path>) -> io::Result<Listing> {
    if !local_absolute(root) || !plain_metadata(root)?.is_dir() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let canonical_root = match canonical {
        Some(root) => root.to_path_buf(),
        None => root.canonicalize()?,
    };
    if !local_absolute(&canonical_root) || !checked_entry(root, &canonical_root, path)?.is_dir() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut entries = Vec::new();
    let mut truncated = false;
    for (index, item) in fs::read_dir(path)?.enumerate() {
        if index == MAX_ENTRIES_PER_FOLDER {
            truncated = true;
            break;
        }
        let item = item?;
        let path = item.path();
        let Ok(meta) = plain_metadata(&path) else { continue };
        if (meta.is_dir() || (meta.is_file() && supported_document(&path)))
            && let Some(label) = item.file_name().to_str().map(str::to_owned)
        {
            entries.push(Entry { path, label, folder: meta.is_dir() });
        }
    }
    entries.sort_unstable_by(|a, b| b.folder.cmp(&a.folder).then_with(|| a.label.cmp(&b.label)));
    Ok(Listing { canonical_root, entries, truncated })
}

#[cfg(test)]
mod tests;
