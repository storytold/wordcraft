//! Recent document details. Stat only the displayed history, off the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use craft::i18n::{AgeStyle, DateLength, DateStyle, DateTime, TimeZone};
use craft::ui::primitives::{LoadedPicture, Revision, ThumbRender, ThumbRequest, ThumbSource};
use craft::ui::runtime::env::Env;
use craft::ui::shell::{RecentFile, ThumbKey};
use egui::{ColorImage, Ui};
use wordcraft_engine::{file_access, io};
use wordcraft_geom::Region;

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

pub(super) fn files(ui: &Ui, app: &mut crate::WordApp) -> (Vec<RecentFile>, RecentThumbs) {
    let paths = &app.ui.recent[..app.ui.recent_shown().min(app.ui.recent.len())];
    let details = &mut app.backstage_state.recent;
    let previous = details.stamps.clone();
    let stamps = details.refresh(ui.ctx(), paths);
    // A vanished or replaced file must not keep its old picture as a loading stand-in.
    if !Arc::ptr_eq(&previous, &details.stamps) {
        let store = super::thumbs::store(ui.ctx());
        for (path, old) in previous.iter() {
            if details.stamps.get(path) != Some(old) {
                store.cache().forget(ui.ctx(), &ThumbKey::Recent(path.clone()));
            }
        }
    }
    let env = Env::of(ui);
    // Keep the same subsecond precision as the file's timestamp at minute and day boundaries.
    // The web app has no local metadata, and its target does not support SystemTime::now().
    let now = if stamps.is_empty() { SystemTime::UNIX_EPOCH } else { SystemTime::now() };
    let files = paths.iter().map(|path| row(path, stamps.get(Path::new(path)), &env, now)).collect();
    (files, RecentThumbs { stamps, region: app.session.region() })
}

fn row(path: &str, info: Option<&Stamp>, env: &Env, now: SystemTime) -> RecentFile {
    let name = Path::new(path).file_name().map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned());
    let file = RecentFile::new(path, name);
    let Some(info) = info else { return file };
    file.size(info.size).note(modified(env, info.modified, now))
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

/// Only painted rows enqueue a render; the thumbnail store also caches missing pictures.
pub(super) struct RecentThumbs {
    stamps: Arc<Stamps>,
    region: Region,
}

impl ThumbSource<ThumbKey> for RecentThumbs {
    fn revision(&self, key: &ThumbKey, _request: &ThumbRequest) -> Revision {
        match key {
            ThumbKey::Recent(path) => Revision::of(&(self.stamps.get(path), self.region.uses_letter())),
            _ => Revision::new(0),
        }
    }

    fn render(&self, key: &ThumbKey, request: &ThumbRequest) -> ThumbRender {
        let ThumbKey::Recent(path) = key else {
            return ThumbRender::Blank;
        };
        let Some(&expected) = self.stamps.get(path) else { return ThumbRender::Blank };
        let Some(limit) = byte_limit(path) else { return ThumbRender::Blank };
        if expected.size > limit {
            return ThumbRender::Blank;
        }
        let (path, region, side) = (path.clone(), self.region.clone(), request.side);
        ThumbRender::Later(Box::new(move |cancel| {
            let image = preview(&path, expected, &region, side, || cancel.is_cancelled());
            Ok(image.map_or(LoadedPicture::Blank, LoadedPicture::Image))
        }))
    }
}

/// Packages can contain pictures; don't spend the same budget importing a plain-text file.
fn byte_limit(path: &Path) -> Option<u64> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !io::OPEN_EXTS.contains(&ext.as_str()) {
        return None;
    }
    Some(match ext.as_str() {
        "txt" | "md" | "markdown" | "tex" | "ltx" | "latex" => 256 * 1024,
        _ => 8 * 1024 * 1024,
    })
}

fn preview(path: &Path, expected: Stamp, region: &Region, side: u32, cancelled: impl Fn() -> bool) -> Option<ColorImage> {
    if cancelled() || stamp(path)? != expected {
        return None;
    }
    let bytes = io::read_regular_file_within(path, expected.size)?;
    if cancelled() || stamp(path)? != expected {
        return None;
    }
    let doc = io::read_preview(path.to_str()?, &bytes, region)?;
    if cancelled() {
        return None;
    }
    first_page(&doc, side, cancelled)
}

/// Layout paginates all stories. Bound both the text and the structure, including nested tables,
/// before shaping even a single glyph. Paragraph lengths are byte counts, not a text scan.
fn fits_layout(doc: &wordcraft_doc::Document) -> bool {
    fn fits(blocks: &wordcraft_doc::Blocks, depth: usize, left: &mut usize) -> bool {
        let count = blocks.len().max(1); // An empty cell still has to be laid out.
        if depth > wordcraft_doc::PARA_WALK_DEPTH || count > *left / 128 {
            return false;
        }
        *left -= count * 128;
        blocks.iter().all(|block| match block.as_ref() {
            wordcraft_doc::Block::Para(p) => {
                if p.len() > (*left).min(32 * 1024) {
                    return false;
                }
                *left -= p.len();
                true
            }
            wordcraft_doc::Block::Table(table) => {
                table.rows.len() <= 256 && table.rows.iter().all(|row| row.cells.iter().all(|cell| fits(&cell.blocks, depth + 1, left)))
            }
        })
    }
    let mut left = 128 * 1024;
    fits(&doc.body, 0, &mut left) && doc.parts.values().all(|part| fits(&part.blocks, 0, &mut left))
}

fn first_page(doc: &wordcraft_doc::Document, side: u32, cancelled: impl Fn() -> bool) -> Option<ColorImage> {
    // Word packages may already carry a first-page picture. Decode it under a separate budget.
    for key in ["docProps/thumbnail.jpeg", "docProps/thumbnail.jpg", "docProps/thumbnail.png"] {
        if let Some(bytes) = doc.passthrough.get(key)
            && let Ok(image) = wordcraft_geom::picture::decode(bytes, 8 * 1024 * 1024)
        {
            let rgba = image.thumbnail(side, side).into_rgba8();
            return Some(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba));
        }
    }
    if !fits_layout(doc) {
        return None;
    }
    let layout = wordcraft_layout::layout(doc, &mut Default::default(), &Default::default());
    let page = layout.pages.first()?;
    if cancelled() {
        return None;
    }
    let scale = side as f32 / page.w.max(page.h).max(1.0);
    let image = wordcraft_render::render_page(doc, page, scale, &crate::canvas::thumbnail_render_options());
    Some(ColorImage::from_rgba_unmultiplied([image.width as usize, image.height as usize], &image.to_straight()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modification_uses_the_local_clock_without_changing_last_opened() {
        let env = Env::of_root(&egui::Context::default());
        let info = Stamp { modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1_680_000_000), size: 42 };
        let local = DateTime::from_system(info.modified, TimeZone::Local);
        let now = info.modified + Duration::from_secs(86_400);
        let file = row("docs/report.docx", Some(&info), &env, now);
        assert_eq!(file.name, "report.docx");
        let date = env.dates().format(local, DateStyle { date: Some(DateLength::Short), time: None });
        assert_eq!(file.note.as_deref(), Some(date.as_str()));
        assert_eq!(modified(&env, info.modified, info.modified - Duration::from_secs(3600)), date);
        assert_eq!((file.opened, file.created), (None, None));
        assert!(row("missing.docx", None, &env, now).note.is_none());
    }

    #[test]
    fn recent_modifications_use_the_short_forms_until_a_day_has_passed() {
        let env = Env::of_root(&egui::Context::default());
        let info = Stamp { modified: SystemTime::UNIX_EPOCH + Duration::from_millis(1_680_000_000_750), size: 42 };
        let at = |age| row("notes.txt", Some(&info), &env, info.modified + Duration::from_secs(age));
        for age in [0, 59, 60, 32 * 60, 3599, 3600, 86_399] {
            let file = at(age);
            assert_eq!(file.note, Some(env.relative_age(age, AgeStyle::Short)));
            assert_eq!(file.opened, None);
        }
        assert_ne!(at(59).note, at(60).note);
        assert_ne!(at(86_399).note, at(86_400).note);
        assert_eq!(modified(&env, info.modified, info.modified - Duration::from_secs(1)), env.relative_age(0, AgeStyle::Short));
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

    #[test]
    fn pictures_are_deferred_and_a_new_modification_invalidates_the_cache() {
        let path = PathBuf::from("report.docx");
        let key = ThumbKey::Recent(path.clone());
        let request = ThumbRequest::for_cell(64.0, 1.0);
        let mut source = RecentThumbs { stamps: Arc::default(), region: Region::default() };
        assert!(matches!(source.render(&key, &request), ThumbRender::Blank));
        let stamp = Stamp { modified: SystemTime::UNIX_EPOCH, size: 42 };
        Arc::make_mut(&mut source.stamps).insert(path.clone(), stamp);
        assert!(matches!(source.render(&key, &request), ThumbRender::Later(_)));
        let before = source.revision(&key, &request);
        Arc::make_mut(&mut source.stamps).insert(path, Stamp { modified: stamp.modified + Duration::from_secs(1), ..stamp });
        assert!(source.revision(&key, &request) != before);
    }

    #[test]
    fn large_plain_text_and_a_table_inside_one_block_do_not_start_layout() {
        assert!(byte_limit(Path::new("report.TXT")).unwrap() < 8 * 1024 * 1024);
        let mut doc = wordcraft_doc::Document::from_text(&"x".repeat(64 * 1024));
        assert!(!fits_layout(&doc));
        doc.body = vec![Arc::new(wordcraft_doc::Block::Table(wordcraft_doc::Table::new(48, 24, 500.0)))];
        assert!(!fits_layout(&doc));
    }

    #[test]
    fn a_saved_page_picture_wins_and_a_broken_one_falls_back_to_layout() {
        let mut doc = io::read_preview("report.txt", b"First page", &Region::default()).unwrap();
        let picture = image::RgbaImage::from_pixel(32, 16, image::Rgba([0, 128, 255, 255]));
        let png = wordcraft_geom::picture::encode_format(&picture.into(), image::ImageFormat::Png).unwrap();
        let key = "docProps/thumbnail.png".to_owned();
        doc.passthrough.insert(key.clone(), Arc::new(png));
        assert_eq!(first_page(&doc, 32, || false).unwrap().size, [32, 16]);
        doc.passthrough.insert(key, Arc::new(vec![0]));
        let page = first_page(&doc, 128, || false).unwrap();
        assert_eq!(page.height(), 128);
        assert!(page.width() < page.height());
    }
}
