//! Recent document details. Stat only the displayed history, off the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use craft::i18n::{DateStyle, DateTime, TimeZone};
use craft::ui::runtime::env::Env;
use craft::ui::shell::RecentFile;
use egui::Ui;
use wordcraft_engine::file_access;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Stamp {
    modified: SystemTime,
    size: u64,
}

type Stamps = HashMap<PathBuf, Stamp>;

/// Skip relative paths, UNC shares, symlink entries, devices and offline placeholders.
fn stamp(path: &Path) -> Option<Stamp> {
    if file_access::current().is_some() || !path.is_absolute() || path.to_str()?.starts_with("//") {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = path.components().next() else { return None };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return None;
        }
    }
    let meta = path.symlink_metadata().ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reparse point, offline, recall on open, recall on data access.
        if meta.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0 {
            return None;
        }
    }
    meta.is_file().then_some(Stamp { modified: meta.modified().ok()?, size: meta.len() })
}

#[derive(Default)]
pub(super) struct Details {
    paths: Vec<String>,
    stamps: Arc<Stamps>,
    pending: Option<Arc<std::sync::OnceLock<Arc<Stamps>>>>,
    next: f64,
}

impl Details {
    fn refresh(&mut self, ctx: &egui::Context, paths: &[String]) -> Arc<Stamps> {
        // Never take a confined frame's reads into a worker without roots, or show cached results there.
        if cfg!(target_arch = "wasm32") || file_access::current().is_some() {
            return Arc::default();
        }
        let now = ctx.input(|i| i.time);
        if self.paths != paths {
            self.paths = paths.to_vec();
            self.pending = None;
            Arc::make_mut(&mut self.stamps).retain(|p, _| paths.iter().any(|name| Path::new(name) == p));
            self.next = now;
        }
        if paths.is_empty() {
            return self.stamps.clone();
        }
        const INTERVAL: Duration = Duration::from_secs(10);
        if let Some(ready) = self.pending.as_ref().and_then(|slot| slot.get()).cloned() {
            self.stamps = ready;
            self.pending = None;
            self.next = now + INTERVAL.as_secs_f64();
        }
        if self.pending.is_none() && now >= self.next {
            self.next = now + INTERVAL.as_secs_f64();
            let slot = Arc::new(std::sync::OnceLock::new());
            let result = Arc::downgrade(&slot);
            let paths = self.paths.clone();
            let repaint = ctx.clone();
            let worker = std::thread::Builder::new().name("wordcraft-recent".into()).spawn(move || {
                let mut stamps = Stamps::new();
                for path in paths.into_iter().map(PathBuf::from) {
                    if result.strong_count() == 0 {
                        return;
                    }
                    if let Some(info) = stamp(&path) {
                        stamps.insert(path, info);
                    }
                }
                // Publish before waking the UI: a frame can start before this thread exits.
                if let Some(slot) = result.upgrade() {
                    let _ = slot.set(Arc::new(stamps));
                    repaint.request_repaint();
                }
            });
            if worker.is_ok() {
                self.pending = Some(slot);
            }
        }
        let wait = if self.pending.is_some() { INTERVAL } else { Duration::from_secs_f64(self.next - now) };
        ctx.request_repaint_after(wait);
        self.stamps.clone()
    }
}

fn wide(ui: &Ui) -> bool {
    ui.available_width() >= 14.0 * Env::of(ui).tokens.size.control.md
}

pub(super) fn files(ui: &Ui, app: &mut crate::WordApp) -> Vec<RecentFile> {
    let paths = &app.ui.recent[..app.ui.recent_shown().min(app.ui.recent.len())];
    let stamps = app.backstage_state.recent.refresh(ui.ctx(), paths);
    let dates = Env::of(ui).dates();
    let spacious = wide(ui);
    paths.iter().map(|path| row(path, stamps.get(Path::new(path)), &dates, spacious)).collect()
}

fn row(path: &str, info: Option<&Stamp>, dates: &craft::i18n::DateFormat, spacious: bool) -> RecentFile {
    let name = Path::new(path).file_name().map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned());
    let file = RecentFile::new(path, name);
    let Some(info) = info else { return file };
    let style = if spacious { DateStyle::DATE_TIME } else { DateStyle::DATE };
    let date = dates.format(DateTime::from_system(info.modified, TimeZone::Local), style);
    file.size(info.size).note(if spacious { format!("{}: {date}", tl!("Modified")) } else { date })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modification_uses_the_local_clock_without_changing_last_opened() {
        let dates = craft::i18n::DateFormat::from_tag("de-DE");
        let info = Stamp { modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1_680_000_000), size: 42 };
        let local = DateTime::from_system(info.modified, TimeZone::Local);
        let file = row("docs/report.docx", Some(&info), &dates, false);
        assert_eq!(file.name, "report.docx");
        assert_eq!(file.note, Some(dates.format(local, DateStyle::DATE)));
        assert_eq!((file.opened, file.created), (None, None));
        assert!(row("missing.docx", None, &dates, false).note.is_none());
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn clearing_the_list_discards_even_a_completed_pending_snapshot() {
        let mut details = Details::default();
        details.paths.push("old.docx".into());
        Arc::make_mut(&mut details.stamps).insert("old.docx".into(), Stamp { modified: SystemTime::UNIX_EPOCH, size: 42 });
        details.pending = Some(Arc::new(std::sync::OnceLock::from(details.stamps.clone())));
        assert!(details.refresh(&egui::Context::default(), &[]).is_empty());
        assert!(details.pending.is_none());
    }

    #[test]
    fn confined_frames_do_not_reuse_local_file_details() {
        let mut details = Details::default();
        let roots = file_access::AutomationRoots::none();
        let path = "report.docx".to_string();
        Arc::make_mut(&mut details.stamps).insert(path.clone().into(), Stamp { modified: SystemTime::UNIX_EPOCH, size: 42 });
        file_access::confine(Some(&roots), || {
            assert!(details.refresh(&egui::Context::default(), &[path]).is_empty());
            assert!(details.pending.is_none());
        });
    }
}
