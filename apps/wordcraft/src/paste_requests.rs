//! Answers `egui::ViewportCommand::RequestPaste` in immediate viewports (#11842).
//!
//! The macOS Edit menu takes ⌘V as a key equivalent, and craft's menu driver sends it to the window that has the keys
//! as a `RequestPaste`. Edit › Paste with a text field focused and the Paste row of a context menu ask the same way.
//! eframe answers the request with the clipboard's content as a paste event in the window's next input, but at the
//! pinned egui revision only for the root and deferred viewports: an immediate viewport's request is queued and
//! never read. On macOS the root has no window and every WordCraft window is an immediate viewport, so nothing was
//! pasted.
//!
//! Windows has the same windowless root. Ctrl+V does not ask this way there (egui-winit turns the key into the paste
//! event itself), but Paste in a text field's right-click menu does, as does any Paste command the framework hands to
//! the focused text field: it did nothing in a dialog's field, such as the Link dialog's Address box (#12667).
//!
//! [`PasteRequests`] takes these requests out of each pass's output and puts the paste event in the window's next
//! input itself. eframe never sees a request taken here, so one that answers immediate viewports too
//! (storytold/egui#142) finds nothing to answer: a request is one paste before and after the egui pin moves. Once it
//! has moved to a revision with that fix, this module can go.

use std::sync::{Arc, Mutex, PoisonError};

#[cfg(any(target_os = "macos", target_os = "windows"))]
use craft::ui::runtime::commands::ClipboardHandle;
use egui::{Event, FullOutput, RawInput, ViewportCommand, ViewportId};

/// The immediate viewports whose paste request waits for their next input, one entry per request.
#[derive(Default)]
pub(crate) struct PasteRequests(Mutex<Vec<ViewportId>>);

impl PasteRequests {
    /// Takes the paste requests for immediate viewports out of a pass's `output`, to be answered by
    /// [`PasteRequests::answer`], and returns the viewports they are for. Requests for the root and for deferred
    /// viewports stay, since eframe answers those.
    fn take(&self, output: &mut FullOutput) -> Vec<ViewportId> {
        let mut taken = Vec::new();
        for (id, viewport) in &mut output.viewport_output {
            // Only a deferred viewport has a callback for eframe to run. The output's class does not tell an immediate
            // viewport from the root: egui sets it for deferred ones alone.
            if *id == ViewportId::ROOT || viewport.viewport_ui_cb.is_some() {
                continue;
            }
            viewport.commands.retain(|command| {
                let paste = matches!(command, ViewportCommand::RequestPaste);
                if paste {
                    taken.push(*id);
                }
                !paste
            });
        }
        self.0.lock().unwrap_or_else(PoisonError::into_inner).extend(&taken);
        taken
    }

    /// Adds one `paste()` event to `raw` for each request waiting for its viewport. Requests for windows that are
    /// gone are dropped, so a window opened later under the same id gets no paste nobody asked for.
    pub(crate) fn answer(&self, raw: &mut RawInput, mut paste: impl FnMut() -> Event) {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if waiting.is_empty() {
            return;
        }
        let mut asked = 0_usize;
        waiting.retain(|id| {
            if *id == raw.viewport_id {
                asked += 1;
                return false;
            }
            // Input that lists no viewports (a test's) says nothing about which windows are open.
            raw.viewports.is_empty() || raw.viewports.contains_key(id)
        });
        drop(waiting);
        raw.events.extend(std::iter::repeat_with(&mut paste).take(asked));
    }
}

/// The paste event for what the installed clipboard holds, as egui-winit makes it for ⌘V: its text, else its image,
/// else an empty paste.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn clipboard_event(ctx: &egui::Context) -> Event {
    let clipboard = ClipboardHandle::of(ctx);
    if let Some(text) = clipboard.read_text().ok().flatten() {
        return Event::Paste(text.replace("\r\n", "\n"));
    }
    let image = clipboard.read_image().ok().flatten().and_then(|image| {
        let size = [usize::try_from(image.width).ok()?, usize::try_from(image.height).ok()?];
        (size[0].checked_mul(size[1])?.checked_mul(4)? == image.rgba.len()).then(|| egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba))
    });
    image.map_or_else(|| Event::Paste(String::new()), |image| Event::PasteImage(Arc::new(image)))
}

struct Plugin(Arc<PasteRequests>);

impl egui::Plugin for Plugin {
    fn debug_name(&self) -> &'static str {
        "wordcraft.paste_requests"
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut FullOutput) {
        // The answer goes in the window's next input: make sure there is one.
        for viewport in self.0.take(output) {
            ctx.request_repaint_of(viewport);
        }
    }
}

/// Starts taking the paste requests of `ctx`'s immediate viewports into `requests`; whoever hands those viewports
/// their input calls [`PasteRequests::answer`] on it.
pub(crate) fn install(ctx: &egui::Context, requests: Arc<PasteRequests>) {
    ctx.add_plugin(Plugin(requests));
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: &str = "document window";

    /// A context whose immediate viewports are separate windows, as under eframe: each is a pass of its own whose
    /// input went through [`PasteRequests::answer`], with "pasted" on the clipboard.
    struct Windows {
        ctx: egui::Context,
        /// The paste requests left in the passes' output for `WINDOW`: the ones eframe gets.
        left_for_eframe: std::rc::Rc<std::cell::Cell<usize>>,
        text: std::rc::Rc<std::cell::RefCell<String>>,
    }

    impl Windows {
        fn new() -> Windows {
            let ctx = egui::Context::default();
            ctx.set_embed_viewports(false);
            let requests = Arc::new(PasteRequests::default());
            install(&ctx, requests.clone());
            let left_for_eframe = std::rc::Rc::new(std::cell::Cell::new(0));
            let left = left_for_eframe.clone();
            egui::Context::set_immediate_viewport_renderer(move |ctx, viewport| {
                let mut raw = RawInput { viewport_id: viewport.ids.this, focused: true, ..Default::default() };
                raw.viewports.insert(viewport.ids.this, Default::default());
                requests.answer(&mut raw, || Event::Paste("pasted".to_owned()));
                let mut ui_cb = viewport.viewport_ui_cb;
                let mut output = ctx.run_ui(raw, |ui| ui_cb(ui));
                // Nothing paints, so the texture uploads are dropped on purpose (egui panics on an unhandled drop).
                output.textures_delta.clear();
                left.set(left.get() + count(&output, viewport.ids.this));
            });
            Windows { ctx, left_for_eframe, text: Default::default() }
        }

        /// One frame: the root's pass, which runs `logic` and shows the window with a focused text field.
        fn frame(&self, logic: impl Fn(&egui::Context)) -> FullOutput {
            let text = self.text.clone();
            let mut output = self.ctx.run_ui(RawInput::default(), |ui| {
                logic(ui.ctx());
                ui.ctx().show_viewport_immediate(window(), egui::ViewportBuilder::default(), |ui, _| {
                    ui.text_edit_singleline(&mut *text.borrow_mut()).request_focus();
                });
            });
            output.textures_delta.clear();
            self.left_for_eframe.set(self.left_for_eframe.get() + count(&output, window()));
            output
        }
    }

    fn window() -> ViewportId {
        ViewportId::from_hash_of(WINDOW)
    }

    fn count(output: &FullOutput, viewport: ViewportId) -> usize {
        output.viewport_output.get(&viewport).map_or(0, |v| v.commands.iter().filter(|c| matches!(c, ViewportCommand::RequestPaste)).count())
    }

    /// A paste asked of a document or dialog window, as the menu driver asks for ⌘V, reaches the window's focused
    /// text field once, and eframe gets no request to answer a second time (#11842).
    #[test]
    fn a_paste_asked_of_an_immediate_viewport_arrives_once() {
        let windows = Windows::new();
        windows.frame(|_| {});
        windows.frame(|ctx| ctx.send_viewport_cmd_to(window(), ViewportCommand::RequestPaste));
        for _ in 0..3 {
            windows.frame(|_| {});
        }
        assert_eq!(*windows.text.borrow(), "pasted");
        assert_eq!(windows.left_for_eframe.get(), 0, "eframe would paste again once it answers immediate viewports");
    }

    /// eframe answers the requests for the root and for deferred viewports, so those stay in the output.
    #[test]
    fn requests_for_other_viewports_are_left_to_eframe() {
        let windows = Windows::new();
        let deferred = ViewportId::from_hash_of("deferred");
        windows.frame(|_| {});
        let output = windows.frame(|ctx| {
            ctx.show_viewport_deferred(deferred, egui::ViewportBuilder::default(), |_, _| {});
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaste);
            ctx.send_viewport_cmd_to(deferred, ViewportCommand::RequestPaste);
        });
        assert_eq!((count(&output, ViewportId::ROOT), count(&output, deferred)), (1, 1));
        windows.frame(|_| {});
        assert_eq!(*windows.text.borrow(), "", "the window was not asked to paste");
    }

    /// A request for a window that closed before its next input is dropped, and one request is one paste.
    #[test]
    fn a_request_is_answered_once_and_only_while_its_window_is_open() {
        let requests = PasteRequests::default();
        let (open, closed) = (ViewportId::from_hash_of("open"), ViewportId::from_hash_of("closed"));
        requests.0.lock().unwrap().extend([open, closed]);
        let paste = || Event::Paste("pasted".to_owned());

        let mut other = RawInput { viewport_id: ViewportId::ROOT, ..Default::default() };
        other.viewports.insert(ViewportId::ROOT, Default::default());
        other.viewports.insert(open, Default::default());
        requests.answer(&mut other, paste);
        assert!(other.events.is_empty(), "another window's request");

        let mut raw = RawInput { viewport_id: open, ..Default::default() };
        requests.answer(&mut raw, paste);
        assert_eq!(raw.events, [paste()]);
        requests.answer(&mut raw, paste);
        assert_eq!(raw.events.len(), 1);

        let mut reopened = RawInput { viewport_id: closed, ..Default::default() };
        requests.answer(&mut reopened, paste);
        assert!(reopened.events.is_empty(), "the request died with its window");
    }
}
