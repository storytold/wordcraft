//! The Paragraph (with its Tabs page), Borders and Shading, Page Setup, Footnote and Endnote, Track Changes Options
//! and picture Size dialogs as Mac utility panels (`Services::paragraph_window`): the app shows each
//! in a window of its own, and this ties that window to the document window it was opened from,
//! as a child window. It moves with that window, stays just above it, goes behind another
//! document's window with it, and hides while WordCraft is in the background. It is not listed
//! in the Window menu. Each document window may have its own panels open, but only the frontmost
//! document's show: the others are hidden until their document comes to the front.
//!
//! The one exception to the workspace's no-`unsafe` rule (AGENTS.md names this module): AppKit
//! marks `addChildWindow:ordered:` unsafe, and nothing else in these bindings ties two windows.

use std::sync::Arc;

use egui::{Context, ViewportId};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSWindow, NSWindowOrderingMode};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::DialogWindows;

/// Only the panel pass knows the document that opened it. A control request can leave a different document in front.
pub fn install(ctx: &Context, windows: Arc<DialogWindows>) {
    ctx.on_begin_pass(
        "wordcraft.panels",
        Arc::new(move |ui| {
            let ctx = ui.ctx();
            let Some(owner) = panel_owner(ctx) else { return };
            let Some(mtm) = MainThreadMarker::new() else { return };
            let app = NSApplication::sharedApplication(mtm);
            let native = |id| {
                let window = windows.get(id)?;
                let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else { return None };
                app.windows()
                    .iter()
                    .find(|w| w.contentView().is_some_and(|view| std::ptr::eq(Retained::as_ptr(&view).cast(), handle.ns_view.as_ptr())))
            };
            let Some(panel) = native(ctx.viewport_id()) else { return };
            let parent = native(owner);
            if let Some(parent) = &parent
                && panel.parentWindow().as_ref() != Some(parent)
            {
                if let Some(old) = panel.parentWindow() {
                    old.removeChildWindow(&panel);
                }
                panel.setHidesOnDeactivate(true);
                panel.setExcludedFromWindowsMenu(true);
                add_child(parent, &panel);
            }
            let shown = app.isActive() && parent.is_some_and(|p| p.isMainWindow());
            if (panel.alphaValue() > 0.0) != shown {
                panel.setAlphaValue(if shown { 1.0 } else { 0.0 });
                panel.setIgnoresMouseEvents(!shown);
            }
        }),
    );
}

fn panel_owner(ctx: &Context) -> Option<ViewportId> {
    ctx.viewport(|v| v.builder.panel == Some(true)).then(|| ctx.parent_viewport_id())
}

#[allow(unsafe_code)]
fn add_child(parent: &NSWindow, child: &NSWindow) {
    // SAFETY: both are live windows of this app on the main thread (`MainThreadMarker`), and the
    // child is not already in a window hierarchy (`parentWindow` is nil): the documented
    // preconditions. AppKit keeps the child alive while it is attached.
    unsafe { parent.addChildWindow_ordered(child, NSWindowOrderingMode::Above) };
}

#[test]
fn a_panel_opened_for_a_background_document_keeps_that_parent() {
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    Context::set_immediate_viewport_renderer(|ctx, viewport| {
        let mut input = egui::RawInput { viewport_id: viewport.ids.this, focused: false, ..Default::default() };
        input.viewports.insert(viewport.ids.this, Default::default());
        ctx.run_ui(input, viewport.viewport_ui_cb).textures_delta.clear();
    });
    let parent = ViewportId::from_hash_of("background");
    ctx.run_ui(Default::default(), |ui| {
        ui.ctx().show_viewport_immediate(parent, Default::default(), |ui, _| {
            assert_eq!(panel_owner(ui.ctx()), None);
            ui.ctx().show_viewport_immediate(ViewportId::from_hash_of("panel"), egui::ViewportBuilder::default().with_panel(true), |ui, _| {
                assert_eq!(panel_owner(ui.ctx()), Some(parent));
            });
        });
    })
    .textures_delta
    .clear();
}
