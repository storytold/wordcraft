//! Paragraph direction from the keyboard (#4553): Ctrl with the right Shift key, pressed and let go
//! with nothing in between, makes the selected paragraphs right to left; Ctrl with the left Shift
//! key makes them left to right.
//!
//! The pair acts when it is let go, and only when no other key, typed text, pointer button or wheel
//! came while it was held, so every shortcut that starts with Ctrl+Shift keeps its own meaning. The
//! keymap has no binding for two modifiers alone, nor for one side of a modifier, so the pair is
//! read here from the physical key events; it runs the registered `para.rtl` and `para.ltr`.
//!
//! A press the key stage takes out of egui's input (Redo's Ctrl+Shift+Z off macOS) is no event here, so
//! the key stage is asked too (`keys::keyed`, `keys::held`). The keys are read in every frame the
//! window draws; the pair acts only as the page is drawn.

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
    /// The last frame read knew nothing of a Ctrl or Shift key held here: neither its modifier nor an event of it.
    ctrl_unseen: bool,
    shift_unseen: bool,
    /// The direction a pair let go in that frame asks for, until the page takes it; the next frame's reading drops it.
    pending: Option<bool>,
    /// The last frame read ended with another key down. A hold that begins in the frame that key is let go began
    /// over it, though this frame's end no longer shows the key.
    other_down: bool,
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

    /// Lets go of the Ctrl or Shift keys whose release was never read. `ctrl` and `shift` say whether the frame's
    /// input still knows of the key: its modifier is reported down, or an event of the key came. A key is let go
    /// after two frames in a row that know nothing of it, as a key's event and the change of the modifiers it makes
    /// may arrive a frame apart, in either order.
    fn keep(&mut self, ctrl: bool, shift: bool) {
        let held = *self;
        if !ctrl && std::mem::replace(&mut self.ctrl_unseen, true) {
            self.ctrl_left = false;
            self.ctrl_right = false;
        }
        if !shift && std::mem::replace(&mut self.shift_unseen, true) {
            self.shift_left = false;
            self.shift_right = false;
        }
        self.ctrl_unseen &= !ctrl && (self.ctrl_left || self.ctrl_right);
        self.shift_unseen &= !shift && (self.shift_left || self.shift_right);
        if !self.any_held() {
            self.release_all();
        } else if (self.ctrl_left, self.ctrl_right, self.shift_left, self.shift_right)
            != (held.ctrl_left, held.ctrl_right, held.shift_left, held.shift_right)
        {
            // What is left of a hold that lost a key this way is no pair of its own.
            self.armed = false;
        }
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

/// Reads this frame's keys for Ctrl+Shift on its own; a pair let go alone waits in `pending` for the page. Runs once
/// a frame, in every frame the window draws, whatever it shows: a key let go while the page is not drawn (Reading
/// Mode, a frame without metrics) is let go here too.
pub(crate) fn read_direction_chord(app: &mut WordApp, ctx: &egui::Context) {
    let frame = ctx.cumulative_frame_nr();
    if app.canvas.direction_chord.frame == Some(frame) {
        return;
    }
    let mut chord = app.canvas.direction_chord;
    chord.frame = Some(frame);
    // The key stage takes some presses out of egui's input before anything here reads them: a chord bound to an edit
    // command the page lists (Redo's Ctrl+Shift+Z off macOS), a claimed chord, Tab, Escape. It still counts them:
    // `keyed` is a key press, typed text or a clipboard event in this pass, and `held` the keys down, the ones it
    // took included. Neither counts Ctrl or Shift.
    let keyed = craft::ui::runtime::keys::keyed(ctx);
    let key_down = !craft::ui::runtime::keys::held(ctx).is_empty();
    // A key the last frame already knew nothing of is let go in this one unless this frame knows of it (`keep`):
    // until then it is half of no pair, whatever is pressed and let go in this frame.
    let (stale_ctrl, stale_shift) = (chord.ctrl_unseen, chord.shift_unseen);
    // Read before the events: letting go of every key forgets the rest of what is kept here.
    let was_down = chord.other_down;
    chord.pending = ctx.input(|i| {
        let mut wanted = None;
        let (mut ctrl, mut shift) = (i.modifiers.ctrl, i.modifiers.shift);
        for event in &i.events {
            if let Event::Key { key, physical_key, .. } = event {
                let sided = physical_key.unwrap_or(*key);
                ctrl |= matches!(sided, Key::ControlLeft | Key::ControlRight);
                shift |= matches!(sided, Key::ShiftLeft | Key::ShiftRight);
            }
            if let Some(rtl) = chord.read(event) {
                wanted = Some(rtl);
            }
        }
        // A release that never arrived (the window lost the keyboard mid-hold) must not leave a key held.
        chord.keep(ctrl, shift);
        // Another key in this frame, or one still down (held from before the pair too), makes the hold that key's
        // business, also when the pair was let go earlier in the same frame. So does a key that was down when the
        // last frame ended and is let go in this one: the order of its release and the pair's presses inside one
        // frame is not something to rely on (the key stage may have taken the release), so both orders count.
        let down = key_down || i.keys_down.iter().any(|k| !is_modifier_key(*k));
        let other = keyed || down || was_down;
        if other {
            chord.spoil();
        }
        chord.other_down = down;
        wanted.filter(|_| !other && (ctrl || !stale_ctrl) && (shift || !stale_shift))
    });
    app.canvas.direction_chord = chord;
}

/// Sets the direction the pair let go in this frame asks for. Runs as the page is drawn; the page must have the
/// keyboard for the pair to act.
pub(crate) fn direction_chord(app: &mut WordApp, ctx: &egui::Context) {
    read_direction_chord(app, ctx);
    let Some(rtl) = app.canvas.direction_chord.pending.take() else { return };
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

/// Whether every paragraph the direction commands would format already reads `rtl`, as layout reads it: with the
/// paragraph formatting of the style of the table it is in, which may set the direction where neither the
/// paragraph nor its own style does.
fn reads(app: &WordApp, rtl: bool) -> bool {
    let s = &app.session;
    let story = s.sel.focus.story;
    let paths = wordcraft_engine::cmd::selected_paths(s);
    !paths.is_empty()
        && paths.into_iter().all(|path| {
            // [.., table, row, cell, block]: the innermost table is the path less its last three steps.
            let table = path.0.len().checked_sub(3).filter(|&n| n > 0).and_then(|n| path.0.get(..n));
            let table = table.and_then(|t| s.doc.table(story, &wordcraft_doc::Path(t.to_vec())));
            let styled = table.and_then(|t| s.doc.styles.table_style(t.props.style.as_deref()?)).map(|t| t.para);
            let at = wordcraft_doc::Pos { path, off: 0, ..s.sel.focus.clone() };
            s.doc.para_at(&at).is_some_and(|p| s.doc.styles.resolve_para_in(&p.props, styled.as_ref()).bidi == rtl)
        })
}
