//! Route desktop drop events to WordCraft's existing file intake.

use std::path::Path;
use std::sync::Arc;

use craft::platform::open::{DroppedFile, IntakeSender};
use eframe::ViewportHooks;
use egui::{Context, RawInput, ViewportId};

/// The ordinary app input hook leaves files in `raw` for the runtime's own reading.
pub(crate) fn forward_app_input(sender: &IntakeSender, raw: &RawInput) {
    sender.dropped(
        raw.dropped_files
            .iter()
            .map(|file| {
                dropped_path(file.path()).unwrap_or_else(|| DroppedFile { path: None, name: String::new(), bytes: file.bytes().ok().map(Arc::from) })
            })
            .collect(),
    );
}

fn dropped_path(path: &Path) -> Option<DroppedFile> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Some(DroppedFile { path: Some(path.to_path_buf()), name, bytes: None })
}

/// Immediate child input in the windowless trial.
pub(crate) struct ChildDrops(pub(crate) IntakeSender);

impl ViewportHooks for ChildDrops {
    fn raw_input(&self, _ctx: &Context, raw: &mut RawInput) {
        // Immediate viewports skip App::raw_input_hook. The regular ROOT input still goes there.
        // Consume this child batch so no later hook or pass feeds it again. Native OS drops carry
        // paths: pass those through without reading the files on the event loop.
        if raw.viewport_id != ViewportId::ROOT && !raw.dropped_files.is_empty() {
            self.0.dropped(raw.dropped_files.drain(..).filter_map(|file| dropped_path(file.path())).collect());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use craft::host::Wake;
    use craft::platform::open::{FileIntake, Intake};

    #[derive(Debug)]
    struct NativeDrop(PathBuf);

    impl egui::DroppedFile for NativeDrop {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            panic!("the raw-input hook must not read native dropped files");
        }
    }

    fn raw_drops(viewport_id: ViewportId, paths: &[PathBuf]) -> RawInput {
        RawInput {
            viewport_id,
            dropped_files: paths.iter().map(|path| Arc::new(NativeDrop(path.clone())) as egui::DroppedFileHandle).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn child_drop_enters_intake_once_in_drop_order() {
        let (intake, sender) = FileIntake::new(Wake::none());
        let hooks = ChildDrops(sender.clone());
        let ctx = Context::default();
        let child = ViewportId::from_hash_of("document");
        let paths = [std::env::temp_dir().join("second.docx"), std::env::temp_dir().join("first.docx")];
        let mut raw = raw_drops(child, &paths);

        // The immediate child goes through the viewport hook, not the App hook.
        hooks.raw_input(&ctx, &mut raw);
        let batches = intake.take();
        let [Intake::Dropped { files }] = batches.as_slice() else { panic!("expected one child drop batch, got {batches:?}") };
        assert!(files.iter().map(|file| file.path.as_ref()).eq(paths.iter().map(Some)));

        // A replay of this input, or another input path seeing it, cannot send it again.
        hooks.raw_input(&ctx, &mut raw);
        forward_app_input(&sender, &raw);
        assert!(intake.take().is_empty());
    }

    #[test]
    fn root_drop_still_reaches_intake_only_from_app_input() {
        let (intake, sender) = FileIntake::new(Wake::none());
        let hooks = ChildDrops(sender.clone());
        let ctx = Context::default();
        let path = std::env::temp_dir().join("document.docx");
        let mut raw = raw_drops(ViewportId::ROOT, std::slice::from_ref(&path));

        // Pinned eframe calls both hooks on ROOT, in this order.
        hooks.raw_input(&ctx, &mut raw);
        assert!(intake.take().is_empty());
        forward_app_input(&sender, &raw);
        let batches = intake.take();
        let [Intake::Dropped { files }] = batches.as_slice() else { panic!("expected one root drop batch, got {batches:?}") };
        assert!(matches!(files.as_slice(), [file] if file.path.as_ref() == Some(&path)));
        assert!(matches!(raw.dropped_files.as_slice(), [file] if file.path() == path.as_path()));
    }
}
