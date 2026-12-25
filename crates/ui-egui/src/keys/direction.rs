//! Paragraph direction from the keyboard (#4553): Ctrl with the right Shift key, pressed and let go
//! with nothing in between, makes the selected paragraphs right to left; Ctrl with the left Shift
//! key makes them left to right.
//!
//! The pair acts when it is let go, and only when no other key, typed text, pointer button or wheel
//! came while it was held, so every shortcut that starts with Ctrl+Shift keeps its own meaning. The
//! keymap has no binding for two modifiers alone, nor for one side of a modifier, so the pair is
//! read here from the physical key events; it runs the registered `para.rtl` and `para.ltr`.

use egui::{Event, Key};
use serde_json::json;

use crate::WordApp;

/// The Ctrl and Shift keys held, and whether the hold can still set a direction.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DirectionChord {
    shift_left: bool,
    shift_right: bool,
    ctrl_left: bool,
    ctrl_right: bool,
    /// A Ctrl or Shift key went down since the pair last acted: one press sets one direction.
    armed: bool,
    /// Something else happened during this hold: it sets no direction until every key is up.
    spoiled: bool,
    /// The frame whose events were read last: a frame drawn in several passes is read once.
    frame: Option<u64>,
}

impl DirectionChord {
    fn slot(&mut self, key: Key) -> Option<&mut bool> {
        match key {
            Key::ShiftLeft => Some(&mut self.shift_left),
            Key::ShiftRight => Some(&mut self.shift_right),
            Key::ControlLeft => Some(&mut self.ctrl_left),
            Key::ControlRight => Some(&mut self.ctrl_right),
            _ => None,
        }
    }

    fn any_held(&self) -> bool {
        self.shift_left || self.shift_right || self.ctrl_left || self.ctrl_right
    }

    /// The direction the held keys ask for (`true` is right to left): Ctrl with one Shift key.
    fn wanted(&self) -> Option<bool> {
        let pair = (self.ctrl_left || self.ctrl_right) && self.shift_left != self.shift_right;
        (pair && self.armed && !self.spoiled).then_some(self.shift_right)
    }

    fn spoil(&mut self) {
        if self.any_held() {
            self.spoiled = true;
        }
    }

    fn release_all(&mut self) {
        *self = Self { frame: self.frame, ..Self::default() };
    }

    /// Reads one event; the direction to set when it completes the pair.
    fn read(&mut self, event: &Event) -> Option<bool> {
        match event {
            Event::Key { key, physical_key, pressed, repeat, modifiers } => {
                let sided = physical_key.filter(|k| is_modifier_key(*k)).or(Some(*key)).filter(|k| is_modifier_key(*k));
                let Some(sided) = sided else {
                    // Any other key, Alt and the platform key among them, makes this a shortcut of its own.
                    if *pressed {
                        self.spoil();
                    }
                    return None;
                };
                if modifiers.alt || modifiers.mac_cmd {
                    self.spoil();
                }
                if *pressed {
                    if !*repeat && let Some(slot) = self.slot(sided) {
                        *slot = true;
                        self.armed = true;
                    }
                    return None;
                }
                let wanted = self.wanted();
                if let Some(slot) = self.slot(sided) {
                    *slot = false;
                }
                self.armed = false;
                if !self.any_held() {
                    self.spoiled = false;
                }
                wanted
            }
            Event::ModifiersChanged(modifiers) => {
                if modifiers.alt || modifiers.mac_cmd {
                    self.spoil();
                }
                None
            }
            Event::WindowFocused(false) => {
                self.release_all();
                None
            }
            Event::Text(_)
            | Event::Copy
            | Event::Cut
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::MiddleClickPaste { .. }
            | Event::PointerButton { .. }
            | Event::MouseWheel { .. }
            | Event::Zoom(_)
            | Event::Rotate(_)
            | Event::Touch { .. }
            | Event::Ime(_) => {
                self.spoil();
                None
            }
            _ => None,
        }
    }
}

/// Whether `key` is a Ctrl or Shift key of one side.
fn is_modifier_key(key: Key) -> bool {
    matches!(key, Key::ShiftLeft | Key::ShiftRight | Key::ControlLeft | Key::ControlRight)
}

/// Reads this frame's keys for Ctrl+Shift on its own and sets the direction it asks for. Runs as
/// the page is drawn; the page must have the keyboard for the pair to act.
pub(crate) fn direction_chord(app: &mut WordApp, ctx: &egui::Context) {
    let frame = ctx.cumulative_frame_nr();
    if app.canvas.direction_chord.frame == Some(frame) {
        return;
    }
    let mut chord = app.canvas.direction_chord;
    chord.frame = Some(frame);
    let wanted = ctx.input(|i| {
        let mut wanted = None;
        for event in &i.events {
            if let Some(rtl) = chord.read(event) {
                wanted = Some(rtl);
            }
        }
        // A release that never arrived (the window lost the keyboard mid-hold) must not leave a key held.
        if !i.modifiers.ctrl && !i.modifiers.shift {
            chord.release_all();
        }
        // A letter held from before the pair makes it that letter's business.
        wanted.filter(|_| i.keys_down.iter().all(|k| is_modifier_key(*k)))
    });
    app.canvas.direction_chord = chord;
    let Some(rtl) = wanted else { return };
    if app.keytips_active || app.modal_open() || !app.canvas.focused(ctx) {
        return;
    }
    let id = if rtl { "para.rtl" } else { "para.ltr" };
    // A pair let go in paragraphs that already read that way changes nothing: no Undo step, no unsaved change.
    if reads(app, rtl) || !crate::app::command_board::command_enabled(app, id) {
        return;
    }
    if app.run(id, json!({})).is_ok() {
        let name = if rtl { tl!("Right-to-Left Text Direction") } else { tl!("Left-to-Right Text Direction") };
        crate::announce::say(app, name.to_string());
    }
}

/// Whether every paragraph the direction commands would format already reads `rtl`.
fn reads(app: &WordApp, rtl: bool) -> bool {
    let s = &app.session;
    let paths = wordcraft_engine::cmd::selected_paths(s);
    !paths.is_empty()
        && paths.into_iter().all(|path| {
            let at = wordcraft_doc::Pos { path, off: 0, ..s.sel.focus.clone() };
            s.doc.para_at(&at).is_some_and(|p| s.doc.styles.resolve_para(&p.props).bidi == rtl)
        })
}
