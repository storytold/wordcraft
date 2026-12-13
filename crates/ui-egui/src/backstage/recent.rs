//! Recent document details. Stat only the displayed history, off the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use craft::i18n::{AgeStyle, DateLength, DateStyle, DateTime, TimeZone};
use craft::ui::fonts::FontRef;
use craft::ui::primitives::{ContentPainterCx, DocRun, DocText};
use craft::ui::runtime::env::Env;
use craft::ui::shell::RecentFile;
use craft::ui::style::DataColor;
use egui::{Color32, Rect, Shape, Stroke, Ui, vec2};
use wordcraft_engine::{file_access, io};

type Stamps = HashMap<PathBuf, SystemTime>;

/// Skip relative paths, UNC shares, symlink entries, devices and offline placeholders.
fn stamp(path: &Path) -> Option<SystemTime> {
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
    meta.is_file().then_some(meta.modified().ok()?)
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
            let viewport = ctx.viewport_id();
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
                    repaint.request_repaint_of(viewport);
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

pub(super) fn wide(ui: &Ui) -> bool {
    ui.available_width() >= 14.0 * Env::of(ui).tokens.size.control.md
}

pub(super) fn files(ui: &Ui, app: &mut crate::WordApp) -> Vec<RecentFile> {
    let paths = &app.ui.recent[..app.ui.recent_shown().min(app.ui.recent.len())];
    let stamps = app.backstage_state.recent.refresh(ui.ctx(), paths);
    let env = Env::of(ui);
    // Keep the same subsecond precision as the file's timestamp at minute and day boundaries.
    // The web app has no local metadata, and its target does not support SystemTime::now().
    let now = if stamps.is_empty() { SystemTime::UNIX_EPOCH } else { SystemTime::now() };
    paths.iter().map(|path| row(path, stamps.get(Path::new(path)).copied(), &env, now)).collect()
}

fn row(path: &str, info: Option<SystemTime>, env: &Env, now: SystemTime) -> RecentFile {
    let name = Path::new(path).file_name().map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned());
    let file = RecentFile::new(path, name);
    let Some(info) = info else { return file };
    file.note(modified(env, info, now))
}

fn modified(env: &Env, time: SystemTime, now: SystemTime) -> String {
    let seconds = match now.duration_since(time) {
        Ok(age) if age.as_secs() < 86_400 => age.as_secs(),
        Err(skew) if skew.duration().as_secs() < 60 => 0,
        _ => {
            let short = DateStyle { date: Some(DateLength::Short), time: None };
            return env.dates().format(DateTime::from_system(time, TimeZone::Local), short);
        }
    };
    env.relative_age(seconds, AgeStyle::Short)
}

/// Derive the badge solely from the file name, even when the file cannot be reached.
fn extension(file: &RecentFile) -> Option<String> {
    let (_, ext) = file.name_and_extension();
    let ext = ext?;
    let key = ext.to_ascii_lowercase();
    if !io::OPEN_EXTS.contains(&key.as_str()) {
        return None;
    }
    Some(match ext.as_str() {
        "MARKDOWN" => "MD".into(),
        "MHTML" => "MHT".into(),
        "LATEX" => "TEX".into(),
        _ => ext,
    })
}

/// Decorative only: the list row already speaks the full file name including its suffix.
pub(super) fn file_icon(file: &RecentFile) -> impl FnOnce(&ContentPainterCx, Rect) + 'static {
    let extension = extension(file);
    move |cx, rect| {
        let at = |x, y| rect.min + vec2(x * rect.width(), y * rect.height());
        let paper = vec![
            at(0.05, 0.0),
            at(0.76, 0.0),
            at(1.0, 0.22),
            at(1.0, 0.95),
            at(0.98, 0.99),
            at(0.95, 1.0),
            at(0.05, 1.0),
            at(0.01, 0.99),
            at(0.0, 0.95),
            at(0.0, 0.05),
            at(0.01, 0.01),
        ];
        cx.data_shapes([
            Shape::convex_polygon(paper, Color32::WHITE, Stroke::new(0.75, Color32::from_gray(190))),
            Shape::convex_polygon(vec![at(0.76, 0.0), at(1.0, 0.22), at(0.76, 0.22)], Color32::from_gray(209), Stroke::NONE),
        ]);
        let Some(ext) = extension else { return };
        let run = DocRun::new(ext, FontRef::proportional(), rect.height() * 0.32, DataColor::new(Color32::from_gray(86))).bold();
        let mut runs = [run];
        let width = cx.layout(&DocText::new(&runs)).size().x;
        runs[0].size *= (0.90 * rect.width() / width).min(1.0);
        let layout = cx.layout(&DocText::new(&runs));
        let bounds = Rect::from_center_size(at(0.5, 0.54), layout.size());
        cx.with_draw(|draw| draw.galley(bounds.min, &layout));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modification_uses_the_local_clock_without_changing_last_opened() {
        let env = Env::of_root(&egui::Context::default());
        let info = SystemTime::UNIX_EPOCH + Duration::from_secs(1_680_000_000);
        let local = DateTime::from_system(info, TimeZone::Local);
        let now = info + Duration::from_secs(86_400);
        let file = row("docs/report.docx", Some(info), &env, now);
        assert_eq!(file.name, "report.docx");
        let date = env.dates().format(local, DateStyle { date: Some(DateLength::Short), time: None });
        assert_eq!(file.note.as_deref(), Some(date.as_str()));
        assert_eq!(modified(&env, info, info - Duration::from_secs(3600)), date);
        assert_eq!((file.opened, file.created), (None, None));
        assert!(row("missing.docx", None, &env, now).note.is_none());
    }

    #[test]
    fn recent_modifications_use_the_short_forms_until_a_day_has_passed() {
        let env = Env::of_root(&egui::Context::default());
        let info = SystemTime::UNIX_EPOCH + Duration::from_millis(1_680_000_000_750);
        let at = |age| row("notes.txt", Some(info), &env, info + Duration::from_secs(age));
        for age in [0, 59, 60, 32 * 60, 3599, 3600, 86_399] {
            let file = at(age);
            assert_eq!(file.note, Some(env.relative_age(age, AgeStyle::Short)));
            assert_eq!(file.opened, None);
        }
        assert_ne!(at(59).note, at(60).note);
        assert_ne!(at(86_399).note, at(86_400).note);
        assert_eq!(modified(&env, info, info - Duration::from_secs(1)), env.relative_age(0, AgeStyle::Short));
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn clearing_the_list_discards_even_a_completed_pending_snapshot() {
        let mut details = Details::default();
        details.paths.push("old.docx".into());
        Arc::make_mut(&mut details.stamps).insert("old.docx".into(), SystemTime::UNIX_EPOCH);
        details.pending = Some(Arc::new(std::sync::OnceLock::from(details.stamps.clone())));
        assert!(details.refresh(&egui::Context::default(), &[]).is_empty());
        assert!(details.pending.is_none());
    }

    #[test]
    fn confined_frames_do_not_reuse_local_file_details() {
        let mut details = Details::default();
        let roots = file_access::AutomationRoots::none();
        let path = "report.docx".to_string();
        Arc::make_mut(&mut details.stamps).insert(path.clone().into(), SystemTime::UNIX_EPOCH);
        file_access::confine(Some(&roots), || {
            assert!(details.refresh(&egui::Context::default(), &[path]).is_empty());
            assert!(details.pending.is_none());
        });
    }

    #[test]
    fn file_icons_use_only_the_name_even_without_local_metadata() {
        let env = Env::of_root(&egui::Context::default());
        for (name, expected) in [
            ("Draft.DoCx", Some("DOCX")),
            ("file.odt", Some("ODT")),
            ("file.TXT", Some("TXT")),
            ("file.doc", Some("DOC")),
            ("Draft.v2.rtf", Some("RTF")),
            ("notes.markdown", Some("MD")),
            ("unknown.xyz", None),
            ("README", None),
            (".docx", None),
        ] {
            let file = row(name, None, &env, SystemTime::UNIX_EPOCH);
            assert_eq!(extension(&file).as_deref(), expected, "{name}");
            assert_eq!(file.name, name);
            assert!(file.note.is_none());
        }
    }
}
