//! Draft/Outline Notes pane (`References › Show Notes`, #10360): lists footnotes/endnotes
//! and lets the user select and reposition the footnote/endnote separator (left, center, right)
//! using the dropdown, toolbar buttons, or `Ctrl+Shift+Left` / `Ctrl+Shift+Right`.

use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _};
use craft::ui::pickers::Select;
use egui::{Align2, Color32, CornerRadius, Key, Modifiers, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use wordcraft_doc::props::Align;
use wordcraft_engine::cmd::references::note_separator_state;
use wordcraft_engine::doc::StoryRef;
use wordcraft_engine::{NoteSeparatorSlot, NotesPaneView};
use wordcraft_layout::ViewMode;

use crate::WordApp;

/// Whether editing and layout rendering are supported for `(endnote, slot)`.
fn is_editable_separator(endnote: bool, slot: NoteSeparatorSlot) -> bool {
    !(endnote && matches!(slot, NoteSeparatorSlot::ContinuationSeparator | NoteSeparatorSlot::ContinuationNotice))
}

/// Whether the Draft/Outline Notes pane should be shown in the current view.
pub(crate) fn is_open(app: &WordApp) -> bool {
    app.session.view.notes_pane && !app.session.view.read_mode && matches!(app.session.view.mode, ViewMode::Draft | ViewMode::Outline)
}

/// The separator preview's widget id: it holds the keyboard for the separator shortcuts.
pub(crate) fn preview_id() -> egui::Id {
    egui::Id::unique("notes_pane_separator_preview")
}

/// Draw the Notes pane at the bottom of the document area when open in Draft/Outline view.
pub(crate) fn show(app: &mut WordApp, ui: &mut Ui) {
    if !is_open(app) {
        return;
    }

    egui::Panel::bottom("notes_pane").resizable(true).default_size(150.0).min_size(96.0).show(ui, |ui| {
        let mut view = app.session.view.notes_pane_view;
        ui.horizontal(|ui| {
            ui.label(tl!("Notes:"));
            let entries = [
                Entry::new(NotesPaneView::AllFootnotes, tl!("All Footnotes").to_string()),
                Entry::new(NotesPaneView::FootnoteSeparator, tl!("Footnote Separator").to_string()),
                Entry::new(NotesPaneView::FootnoteContinuationSeparator, tl!("Footnote Continuation Separator").to_string()),
                Entry::new(NotesPaneView::FootnoteContinuationNotice, tl!("Footnote Continuation Notice").to_string()),
                Entry::new(NotesPaneView::AllEndnotes, tl!("All Endnotes").to_string()),
                Entry::new(NotesPaneView::EndnoteSeparator, tl!("Endnote Separator").to_string()),
                Entry::new(NotesPaneView::EndnoteContinuationSeparator, tl!("Endnote Continuation Separator").to_string()),
                Entry::new(NotesPaneView::EndnoteContinuationNotice, tl!("Endnote Continuation Notice").to_string()),
            ];
            if let Some(&picked) = Select::new(tl!("Notes").to_string(), Bind::bound(&mut view), &entries).show(ui).value()
                && picked != app.session.view.notes_pane_view
            {
                let _ = app.run("references.notes", json!({"view": picked.name()}));
            }

            if let Some((endnote, slot)) = app.session.view.notes_pane_view.separator_slot()
                && is_editable_separator(endnote, slot)
            {
                ui.separator();
                let kind = if endnote { "endnote" } else { "footnote" };
                let (custom, align, rtl) = note_separator_state(&app.session.doc, endnote, slot);
                let visual = align.unwrap_or(Align::Left).visual(rtl);

                if Button::new(tl!("Left")).selected(visual == Align::Left).show(ui).clicked() {
                    let _ = app.run("references.noteSeparator", json!({"kind": kind, "slot": slot.name(), "align": "left", "rtl": false}));
                }
                if Button::new(tl!("Center")).selected(visual == Align::Center).show(ui).clicked() {
                    let _ = app.run("references.noteSeparator", json!({"kind": kind, "slot": slot.name(), "align": "center"}));
                }
                if Button::new(tl!("Right")).selected(visual == Align::Right).show(ui).clicked() {
                    // Logical `Left` mirrors to visual `Right` when `rtl` is true.
                    let _ = app.run("references.noteSeparator", json!({"kind": kind, "slot": slot.name(), "align": "left", "rtl": true}));
                }
                if Button::new(tl!("Reset")).enabled(custom).show(ui).clicked() {
                    let _ = app.run("references.noteSeparator", json!({"kind": kind, "slot": slot.name(), "reset": true}));
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if Button::new(tl!("Close")).show(ui).clicked() {
                    let _ = app.run("references.notes", json!({"open": false}));
                }
            });
        });

        ui.separator();

        match app.session.view.notes_pane_view.separator_slot() {
            Some((endnote, slot)) => show_separator_preview(app, ui, endnote, slot),
            None => show_notes_list(app, ui, app.session.view.notes_pane_view == NotesPaneView::AllEndnotes),
        }
    });
}

/// Moves the separator on Ctrl/Cmd+Shift+Left/Right. Called only while the preview has the keyboard,
/// and it consumes the keys so the page (or any other widget) never sees them.
fn handle_separator_keys(app: &mut WordApp, ui: &mut Ui, endnote: bool, slot: NoteSeparatorSlot) {
    let kind = if endnote { "endnote" } else { "footnote" };
    let move_left = ui.input_mut(|i| {
        i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::ArrowLeft) || i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::ArrowLeft)
    });
    if move_left {
        move_separator(app, kind, slot, false);
        return;
    }
    let move_right = ui.input_mut(|i| {
        i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::ArrowRight) || i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::ArrowRight)
    });
    if move_right {
        // Logical `Left` mirrors to visual `Right` when `rtl` is true.
        move_separator(app, kind, slot, true);
    }
}

/// Runs the move and, only if it succeeded, announces it through the polite live region (focus stays put).
fn move_separator(app: &mut WordApp, kind: &str, slot: NoteSeparatorSlot, right: bool) {
    if app.run("references.noteSeparator", json!({"kind": kind, "slot": slot.name(), "align": "left", "rtl": right})).is_ok() {
        crate::announce::say(app, if right { tl!("Separator moved right") } else { tl!("Separator moved left") }.to_string());
    }
}

fn show_separator_preview(app: &mut WordApp, ui: &mut Ui, endnote: bool, slot: NoteSeparatorSlot) {
    if !is_editable_separator(endnote, slot) {
        ui.weak(tl!("Endnote continuation separator and notice rendering is not yet supported."));
        return;
    }

    let seps = if endnote { &app.session.doc.endnote_separators } else { &app.session.doc.footnote_separators };
    let (_, align, rtl) = note_separator_state(&app.session.doc, endnote, slot);
    let visual = align.unwrap_or(Align::Left).visual(rtl);

    let has_focus = ui.vertical(|ui| {
        let avail = ui.available_width().max(120.0);
        // Focusable (Tab or a click), so the shortcut keys only work while the preview has the keyboard.
        let (rect, _) = ui.allocate_exact_size(vec2(avail, 44.0), Sense::hover());
        let response = ui.interact(rect, preview_id(), Sense::click());
        // Name starts with the visible label; the state and the shortcut-driven editing follow it.
        let state = match visual {
            Align::Center => tl!("aligned center"),
            Align::Right => tl!("aligned right"),
            Align::Left | Align::Justify | Align::Distribute => tl!("aligned left"),
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Group,
                true,
                format!("{}, {state}, {}", tl!("Note separator preview"), tl!("editable with Ctrl+Shift+Left and Ctrl+Shift+Right")),
            )
        });
        if response.clicked() {
            response.request_focus();
        }
        let has_focus = response.has_focus();
        let bg = ui.visuals().extreme_bg_color;
        let border = if has_focus { ui.visuals().selection.stroke } else { ui.visuals().widgets.noninteractive.bg_stroke };
        ui.painter().rect(rect, CornerRadius::same(4), bg, border, egui::StrokeKind::Inside);

        let pad = 16.0;
        let inner_w = (rect.width() - pad * 2.0).max(24.0);
        let y = rect.center().y;
        let line_color = ui.visuals().text_color();

        match slot {
            NoteSeparatorSlot::Separator | NoteSeparatorSlot::ContinuationSeparator => {
                let slot_blocks =
                    if slot == NoteSeparatorSlot::ContinuationSeparator { seps.continuation_separator.as_ref() } else { seps.separator.as_ref() };
                let draw_line = match slot_blocks {
                    None => true,
                    Some(blocks) => blocks.iter().filter_map(|b| b.as_para()).any(|p| p.objects.iter().any(|o| o.as_note_separator().is_some())),
                };
                if draw_line {
                    let line_w = if slot == NoteSeparatorSlot::ContinuationSeparator { inner_w } else { (inner_w * 0.32).clamp(48.0, 180.0) };
                    let x0 = match visual {
                        Align::Center => rect.center().x - line_w * 0.5,
                        Align::Right => rect.right() - pad - line_w,
                        Align::Left | Align::Justify | Align::Distribute => rect.left() + pad,
                    };
                    ui.painter().line_segment([pos2(x0, y), pos2(x0 + line_w, y)], Stroke::new(1.5, line_color));
                }
            }
            NoteSeparatorSlot::ContinuationNotice => {
                let text = seps
                    .continuation_notice
                    .as_ref()
                    .and_then(|b| b.first())
                    .and_then(|b| b.as_para())
                    .map(|p| p.plain_text())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| tl!("(empty continuation notice)").to_string());
                let (anchor, pos) = match visual {
                    Align::Center => (Align2::CENTER_CENTER, rect.center()),
                    Align::Right => (Align2::RIGHT_CENTER, pos2(rect.right() - pad, y)),
                    Align::Left | Align::Justify | Align::Distribute => (Align2::LEFT_CENTER, pos2(rect.left() + pad, y)),
                };
                ui.painter().text(pos, anchor, text, egui::FontId::default(), Color32::from_gray(140));
            }
        }

        ui.add_space(4.0);
        ui.weak(tl!("Press Ctrl+Shift+Left to move left, Ctrl+Shift+Right to move right."));
        has_focus
    });
    if has_focus.inner {
        handle_separator_keys(app, ui, endnote, slot);
    }
}

fn show_notes_list(app: &WordApp, ui: &mut Ui, endnotes: bool) {
    let notes: Vec<(String, String)> = wordcraft_layout::note_labels(&app.session.doc, endnotes)
        .into_iter()
        .map(|(id, label)| (label, app.session.doc.plain_text(StoryRef::Part(id))))
        .collect();

    if notes.is_empty() {
        let msg = if endnotes { tl!("No endnotes in this document.") } else { tl!("No footnotes in this document.") };
        ui.weak(msg);
        return;
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
        for (label, text) in notes {
            ui.horizontal(|ui| {
                ui.strong(format!("{label}."));
                ui.label(text);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::Services;
    use wordcraft_engine::Session;

    /// One frame of the pane alone, with `raw` as its input.
    fn frame(ctx: &egui::Context, app: &mut WordApp, raw: egui::RawInput) {
        let mut out = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(app, ui));
        });
        out.textures_delta.clear();
    }

    /// Gives the separator preview the keyboard, as a click or Tab would.
    fn focus_preview(ctx: &egui::Context, app: &mut WordApp) {
        frame(ctx, app, egui::RawInput::default());
        ctx.memory_mut(|m| m.request_focus(preview_id()));
        frame(ctx, app, egui::RawInput::default());
        assert!(ctx.memory(|m| m.has_focus(preview_id())), "the preview takes the keyboard");
    }

    #[test]
    fn notes_pane_opens_in_draft_and_ctrl_shift_arrows_move_separator() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        app.run("references.footnote", json!({"text": "Note"})).unwrap();
        assert!(!is_open(&app));

        app.run("view.draft", json!({})).unwrap();
        app.run("references.notes", json!({})).unwrap();
        assert!(is_open(&app));

        app.run("references.notes", json!({"view": "footnoteSeparator"})).unwrap();
        assert_eq!(app.session.view.notes_pane_view, NotesPaneView::FootnoteSeparator);

        let ctx = egui::Context::default();
        focus_preview(&ctx, &mut app);
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
        });
        let mut out = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(&mut app, ui));
        });
        out.textures_delta.clear();
        let (custom, align, rtl) = note_separator_state(&app.session.doc, false, NoteSeparatorSlot::Separator);
        assert!(custom && rtl, "Ctrl+Shift+Right moves the footnote separator to the right");
        assert_eq!(align, Some(Align::Left), "RTL visual Right dispatches logical Left");
        assert_eq!(align.unwrap_or(Align::Left).visual(rtl), Align::Right);

        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: Key::ArrowLeft,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
        });
        let mut out = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(&mut app, ui));
        });
        out.textures_delta.clear();
        let (custom, _, rtl) = note_separator_state(&app.session.doc, false, NoteSeparatorSlot::Separator);
        assert!(custom && !rtl, "Ctrl+Shift+Left moves the footnote separator back to the left");

        app.run("view.printLayout", json!({})).unwrap();
        assert!(!is_open(&app), "leaving Draft closes the Notes pane");
    }

    #[test]
    fn center_then_arrow_shortcuts_replace_center_and_note_labels_follow_reading_order() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("First. Second.")), Services::default());
        app.run("view.draft", json!({})).unwrap();
        app.run("references.notes", json!({"view": "footnoteSeparator"})).unwrap();
        app.run("references.noteSeparator", json!({"kind": "footnote", "slot": "separator", "align": "center"})).unwrap();

        let ctx = egui::Context::default();
        focus_preview(&ctx, &mut app);
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: Key::ArrowLeft,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
        });
        let mut out = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(&mut app, ui));
        });
        out.textures_delta.clear();
        let (_, align, rtl) = note_separator_state(&app.session.doc, false, NoteSeparatorSlot::Separator);
        assert_eq!(align, Some(Align::Left));
        assert!(!rtl);

        // Insert endnote at end first, then at start: reading order must put the start note first as "i", then "ii".
        app.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 14));
        app.run("references.endnote", json!({"text": "Later in doc"})).unwrap();
        app.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
        app.run("references.endnote", json!({"text": "Earlier in doc"})).unwrap();
        let labels = wordcraft_layout::note_labels(&app.session.doc, true);
        assert_eq!(labels.len(), 2);
        assert_eq!(labels[0].1, "i");
        assert_eq!(labels[1].1, "ii");
        assert!(app.session.doc.plain_text(StoryRef::Part(labels[0].0)).contains("Earlier in doc"));
        assert!(app.session.doc.plain_text(StoryRef::Part(labels[1].0)).contains("Later in doc"));
    }

    #[test]
    fn blank_separator_draws_no_line_and_endnote_continuation_is_not_editable() {
        let mut doc = wordcraft_doc::Document::from_text("Body.");
        doc.footnote_separators.separator = Some(vec![std::sync::Arc::new(wordcraft_doc::Block::Para(wordcraft_doc::Paragraph::new()))]);
        let mut app = WordApp::new(Session::new(doc), Services::default());
        app.run("view.draft", json!({})).unwrap();
        app.run("references.notes", json!({"view": "footnoteSeparator"})).unwrap();

        let count_line_segments =
            |out: &egui::FullOutput| -> usize { out.shapes.iter().filter(|cs| matches!(&cs.shape, egui::epaint::Shape::LineSegment { .. })).count() };

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(&mut app, ui));
        });
        let blank_lines = count_line_segments(&out);
        out.textures_delta.clear();

        // Absent continuation separator should draw one extra line segment (the default line).
        app.run("references.notes", json!({"view": "footnoteContinuationSeparator"})).unwrap();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(&mut app, ui));
        });
        let default_lines = count_line_segments(&out);
        assert_eq!(default_lines, blank_lines + 1, "absent separator slot should draw the default line while blank draws none");
        out.textures_delta.clear();

        // Endnote continuation views should not mutate on Ctrl+Shift+Right.
        app.run("references.notes", json!({"view": "endnoteContinuationSeparator"})).unwrap();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
        });
        let mut out = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(&mut app, ui));
        });
        out.textures_delta.clear();
        let (custom, _, _) = note_separator_state(&app.session.doc, true, NoteSeparatorSlot::ContinuationSeparator);
        assert!(!custom, "unsupported endnote continuation separator should not be modified");
    }

    fn ctrl_shift(key: Key) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL | Modifiers::SHIFT }
    }

    /// The platform's shortcut key with Shift, set as egui sets it from a real keypress: Ctrl on
    /// Linux/Windows, Cmd on macOS. The page extends its selection on it (by a word, or to the line end on macOS).
    fn command_shift(key: Key) -> egui::Event {
        let modifiers = if cfg!(target_os = "macos") {
            Modifiers { mac_cmd: true, command: true, shift: true, ..Default::default() }
        } else {
            Modifiers { ctrl: true, command: true, shift: true, ..Default::default() }
        };
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    #[test]
    fn separator_shortcuts_need_the_preview_to_have_the_keyboard() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Some text here.")), Services::default());
        app.run("view.draft", json!({})).unwrap();
        app.run("references.notes", json!({"view": "footnoteSeparator"})).unwrap();
        let ctx = egui::Context::default();
        let key = |k| egui::RawInput { events: vec![ctrl_shift(k)], ..Default::default() };

        // Nothing has the keyboard, or a text field elsewhere has it: the pane leaves the keys alone.
        frame(&ctx, &mut app, key(Key::ArrowRight));
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique("find_box")));
        frame(&ctx, &mut app, egui::RawInput::default());
        frame(&ctx, &mut app, key(Key::ArrowRight));
        assert!(!note_separator_state(&app.session.doc, false, NoteSeparatorSlot::Separator).0, "the separator is untouched");
        assert!(app.announcement.is_none(), "nothing moved, so nothing is announced");

        focus_preview(&ctx, &mut app);
        frame(&ctx, &mut app, key(Key::ArrowRight));
        assert!(note_separator_state(&app.session.doc, false, NoteSeparatorSlot::Separator).0, "the focused preview takes the keys");
        assert!(app.announcement.is_some(), "the move is announced");
    }

    /// In the whole window: with the page focused the shortcut extends the selection and leaves the separator; with
    /// the preview focused it moves the separator and leaves the page's selection alone.
    #[test]
    fn separator_shortcut_does_not_reach_the_page_and_the_page_does_not_move_the_separator() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Some text here.")), Services::default());
        app.run("view.draft", json!({})).unwrap();
        app.run("references.notes", json!({"view": "footnoteSeparator"})).unwrap();
        app.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 0));
        let mut h = crate::test_harness::builder().allow_missing_glyphs().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        crate::test_harness::frames(&mut h, 6);
        let custom =
            |h: &egui_kittest::Harness<'static, WordApp>| note_separator_state(&h.state().session.doc, false, NoteSeparatorSlot::Separator).0;

        assert!(h.state().canvas.focused(&h.ctx.clone()), "the page starts with the keyboard");
        h.event(command_shift(Key::ArrowRight));
        crate::test_harness::frames(&mut h, 2);
        assert!(!custom(&h), "the page keeps the shortcut to itself");
        assert!(!h.state().session.sel.is_collapsed(), "the page extends its selection");

        h.state_mut().session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 0));
        h.ctx.memory_mut(|m| m.request_focus(preview_id()));
        crate::test_harness::frames(&mut h, 2);
        assert!(h.ctx.memory(|m| m.has_focus(preview_id())), "the preview takes the keyboard");
        h.event(command_shift(Key::ArrowRight));
        crate::test_harness::frames(&mut h, 2);
        assert!(custom(&h), "the preview moves the separator");
        assert!(h.state().session.sel.is_collapsed(), "the page's selection is not extended");
    }
}
