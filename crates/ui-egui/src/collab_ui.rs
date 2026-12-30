//! Live sessions (co-editing, plugin protocol 2) in the interface: the engine's pump each frame,
//! the title bar's Share button and the people in the session (circles with their initials in
//! their colours), the session popover (room, people, Copy Invitation, Leave), the Share dialog
//! (start or join through a transport add-in), the session's state in the status bar, and
//! others' carets and selections drawn in their colours with name tags, their edits briefly
//! highlighted.
//!
//! The engine does the work (`wordcraft_engine::collab`); this only shows it. Everything is drawn
//! in code with theme tokens.

use egui::{Align2, Color32, Painter, Rect, Response, RichText, Sense, Stroke, Ui, pos2, vec2};
use serde_json::{Value, json};
use wordcraft_engine::collab::{self, Peer, RoomState};
use wordcraft_engine::doc::{Path, Pos, StoryRef};
use wordcraft_engine::layout::DocLayout;

use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::pickers::ComboBox;

use crate::WordApp;
use crate::theme::{Tokens, medium, regular, semibold};

/// How long others' edits stay highlighted (milliseconds).
const HIGHLIGHT_MS: f64 = 2_000.0;
/// How often the room's state is written for recovery.
const RECOVERY_MS: f64 = 30_000.0;
/// People shown as circles before "+N".
const MAX_CIRCLES: usize = 4;

/// `#RRGGBB` as a colour (grey when it isn't one).
pub fn color(hex: &str) -> Color32 {
    let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0x80_80_80);
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Runs the engine's co-editing between frames.
pub fn pump(app: &mut WordApp, ctx: &egui::Context) {
    crate::chat_ui::track(app);
    if app.session.collab.room.is_none() && !wordcraft_plugin::push::pending() {
        return;
    }
    let now = crate::now_ms();
    if app.session.collab_poll(now.max(0.0) as u64) {
        ctx.request_repaint();
    }
    for (story, path) in app.session.collab.take_remote_edits() {
        app.collab.highlights.push((story, path, now));
    }
    app.collab.highlights.retain(|h| now - h.2 < HIGHLIGHT_MS);
    if app.collab.highlights.len() > 500 {
        let extra = app.collab.highlights.len() - 500;
        app.collab.highlights.drain(..extra);
    }
    for n in app.session.collab_take_notices() {
        app.status(n);
    }
    if now - app.collab.recovery_at > RECOVERY_MS {
        app.collab.recovery_at = now;
        app.session.save_collab_recovery();
    }
    if app.session.collab.room.is_some() {
        // Remote messages arrive between frames: keep looking.
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
}

/// The interface's co-editing state.
#[derive(Default)]
pub struct CollabUi {
    /// Paragraphs others changed, highlighted briefly: (story, path, when).
    pub highlights: Vec<(StoryRef, Path, f64)>,
    /// When the room's state was last kept for recovery.
    pub recovery_at: f64,
    /// The document chat's panel and button.
    pub chat: crate::chat_ui::ChatUi,
    /// A Join approved for discarding this document's changes, through an add-in dialog:
    /// (document id, revision approved) (#8297).
    pub join_discard: Option<(u64, u64)>,
}

/// The session's state in words.
fn state_text(app: &WordApp) -> Option<String> {
    let room = app.session.active_room()?;
    if let Some(why) = collab::read_only(&app.session).filter(|_| room.joining) {
        return Some(tl!(why.as_str()).to_string());
    }
    Some(
        match room.state {
            RoomState::Online => tl!("Live"),
            RoomState::Connecting => tl!("Connecting…"),
            RoomState::Offline => tl!("Offline"),
            RoomState::Ended => tl!("Session ended"),
        }
        .to_string(),
    )
}

/// Whether any co-editing transport add-in is loaded and on.
fn has_transport() -> bool {
    !wordcraft_plugin::transports().is_empty()
}

/// The title bar's chat button (with its unread count) and the people in a live session, in the
/// title bar's right-to-left layout.
pub fn title_bar(app: &mut WordApp, ui: &mut Ui, control_h: f32) {
    // Inside craft-live the page has no close button of its own (Nextcloud shows none): Close
    // hands the document back to Nextcloud. Rightmost, as a window's close is.
    if app.services.host.is_some() && app.services.host_document == Some(app.session.document_id()) {
        close_button(app, ui, control_h);
        ui.add_space(6.0);
    }
    if crate::chat_ui::has_button(app) {
        crate::chat_ui::button(app, ui, control_h);
        ui.add_space(4.0);
    }
    if app.session.active_room().is_some() {
        people(app, ui, control_h);
    }
}

/// The title bar's Close button inside craft-live ([`crate::Services::host`]): `file.close`.
fn close_button(app: &mut WordApp, ui: &mut Ui, control_h: f32) {
    let t = Tokens::get(ui.ctx());
    let label = tl!("Close").to_string();
    let font = medium(11.5);
    let text_w = ui.painter().layout_no_wrap(label.clone(), font.clone(), t.text).size().x;
    let (r, resp) = ui.allocate_exact_size(vec2(text_w + 34.0, control_h.min(24.0)), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, 5.0, t.hover);
    }
    ui.painter().rect_stroke(r, 5.0, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    crate::icons::paint(ui.painter(), Rect::from_center_size(pos2(r.min.x + 14.0, r.center().y), vec2(12.0, 12.0)), "close", t.text, t.text);
    ui.painter().text(pos2(r.min.x + 25.0, r.center().y), Align2::LEFT_CENTER, &label, font, t.text);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Close")));
    if resp.on_hover_text(tl!("Close the document and go back to Nextcloud")).clicked() {
        let _ = app.run("file.close", json!({}));
    }
}

/// The tab strip's Share button (`r`, `resp`) in a live session's terms: a dot for the session's
/// state, the session popover in one, and starting one when a co-editing transport is loaded.
/// Gives `resp` back when sharing means what it does without live sessions (Export).
pub fn share_button(app: &mut WordApp, ui: &Ui, r: Rect, resp: Response) -> Option<Response> {
    let t = Tokens::get(ui.ctx());
    let in_room = app.session.active_room().is_some();
    if in_room {
        // The session's state: a dot in the button's corner.
        let dot = match app.session.active_room().map(|r| (r.state, r.joining)) {
            Some((_, true)) | Some((RoomState::Connecting, _)) => t.orange,
            Some((RoomState::Online, _)) => t.green,
            _ => t.red,
        };
        let c = pos2(if crate::rtl::on() { r.min.x + 7.0 } else { r.max.x - 7.0 }, r.min.y + 6.0);
        ui.painter().circle_filled(c, 4.0, dot);
        ui.painter().circle_stroke(c, 4.0, Stroke::new(1.0, t.on_accent));
        let tip = match state_text(app) {
            Some(s) => format!("{} — {s}", tl!("Live session")),
            None => tl!("Live session").to_string(),
        };
        let resp = resp.on_hover_text(tip);
        egui::Popup::menu(&resp).show(|ui| session_popover(ui, app));
        return None;
    }
    if !has_transport() {
        return Some(resp);
    }
    if resp.on_hover_text(tl!("Share this document in a live session")).clicked() {
        let _ = app.run("collab.share", json!({}));
    }
    None
}

/// Circles for the people in the session, overlapping slightly: at most four, then "+N". Hovering
/// one names them; clicking one goes to their caret or selection.
/// Text colour with readable contrast on `bg` (black on light colours, white on dark ones).
fn readable_on(bg: Color32) -> Color32 {
    let l = 0.2126 * bg.r() as f32 + 0.7152 * bg.g() as f32 + 0.0722 * bg.b() as f32;
    if l > 140.0 { Color32::BLACK } else { Color32::WHITE }
}

fn people(app: &mut WordApp, ui: &mut Ui, control_h: f32) {
    let t = Tokens::get(ui.ctx());
    let Some(room) = app.session.active_room() else { return };
    let me = room.user.clone();
    let peers = room.peers();
    // Ourselves last (rightmost of the people, next to the button), as a person among the others.
    let mut list: Vec<(Option<Peer>, wordcraft_engine::collab::User)> = peers.iter().map(|p| (Some(p.clone()), p.user.clone())).collect();
    list.push((None, me));
    let shown = list.len().min(MAX_CIRCLES);
    let more = list.len() - shown;
    let d = (control_h - 2.0).min(22.0);
    let step = d - 5.0;
    if more > 0 {
        let txt = format!("+{more}");
        let (r, resp) = ui.allocate_exact_size(vec2(26.0, d), Sense::hover());
        ui.painter().text(r.center(), Align2::CENTER_CENTER, txt, medium(11.0), t.text_dim);
        let names: Vec<String> = list.iter().skip(shown).map(|(_, u)| u.name.clone()).collect();
        resp.on_hover_text(names.join("\n"));
    }
    let width = d + step * (shown.saturating_sub(1)) as f32;
    let (area, _) = ui.allocate_exact_size(vec2(width, d), Sense::hover());
    let mut jump: Option<Peer> = None;
    // Drawn left to right, each over the one before.
    let visible: Vec<&(Option<Peer>, wordcraft_engine::collab::User)> = list.iter().take(shown).collect();
    for (i, (peer, user)) in visible.iter().enumerate() {
        let c = pos2(area.min.x + d / 2.0 + step * i as f32, area.center().y);
        let rect = Rect::from_center_size(c, vec2(d, d));
        let resp = ui.interact(rect, ui.scope_id().with(("collab_person", i)), Sense::click());
        ui.painter().circle_filled(c, d / 2.0, t.title_bar);
        ui.painter().circle_filled(c, d / 2.0 - 1.5, color(&user.color));
        let initials = user.initials();
        ui.painter().text(
            c,
            Align2::CENTER_CENTER,
            initials,
            semibold(if user.initials().chars().count() > 1 { 9.0 } else { 10.5 }),
            readable_on(color(&user.color)),
        );
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &user.name));
        let tip = if peer.is_some() { user.name.clone() } else { crate::i18n::fmt(tl!("{name} (you)"), &[("name", &user.name)]) };
        if resp.on_hover_text(tip).clicked()
            && let Some(p) = peer
        {
            jump = Some(p.clone());
        }
    }
    if let Some(p) = jump {
        go_to(app, &p);
    }
}

/// Moves the selection to a person's caret or selection.
fn go_to(app: &mut WordApp, p: &Peer) {
    if app.session.active_room().is_none_or(|r| r.document != app.session.document_id()) {
        app.status(tl!("That live session belongs to another document").to_string());
        return;
    }
    let Some(focus) = p.focus.clone() else {
        app.status(crate::i18n::fmt(tl!("{name}'s caret isn't in a shared paragraph"), &[("name", &p.user.name)]));
        return;
    };
    let anchor = p.anchor.clone().filter(|a| a.story == focus.story).unwrap_or_else(|| focus.clone());
    let pos = |x: &Pos| serde_json::to_value(x).unwrap_or(Value::Null);
    if app.run("select.range", json!({"anchor": pos(&anchor), "focus": pos(&focus)})).is_ok() {
        app.canvas.scroll_to_caret = true;
        app.canvas.focus_pending = true;
    }
}

/// The session popover: the room, its state, the people, Copy Invitation, Leave.
fn session_popover(ui: &mut Ui, app: &mut WordApp) {
    let t = Tokens::get(ui.ctx());
    ui.set_min_width(260.0);
    ui.set_max_width(340.0);
    let Some(room) = app.session.active_room() else { return };
    let state = state_text(app).unwrap_or_default();
    let (name, plugin, invitation, encrypted, message) =
        (room.room.clone(), room.plugin.clone(), room.invitation.clone(), room.encrypted(), room.refused.clone().or_else(|| room.message.clone()));
    let me = room.user.clone();
    let peers = room.peers();
    ui.label(RichText::new(tl!("Live session")).font(semibold(13.0)).color(t.text));
    ui.label(RichText::new(format!("{state} · {name}")).font(regular(11.5)).color(t.text_dim)).on_hover_text(plugin);
    if encrypted {
        ui.label(RichText::new(tl!("Encrypted end to end")).font(regular(11.5)).color(t.text_dim));
    }
    if let Some(m) = message {
        ui.label(RichText::new(m).font(regular(11.5)).color(t.red));
    }
    ui.separator();
    ui.label(RichText::new(tl!("People here")).font(medium(11.5)).color(t.text_dim));
    let mut jump = None;
    for (peer, user) in peers.iter().map(|p| (Some(p), &p.user)).chain(std::iter::once((None, &me))) {
        let row = ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 8.5, color(&user.color));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, user.initials(), semibold(8.5), readable_on(color(&user.color)));
            let name = if peer.is_some() { user.name.clone() } else { crate::i18n::fmt(tl!("{name} (you)"), &[("name", &user.name)]) };
            ui.label(RichText::new(name).font(regular(12.0)).color(t.text));
        });
        if let Some(p) = peer
            && row.response.interact(Sense::click()).on_hover_text(tl!("Go to their caret")).clicked()
        {
            jump = Some(p.clone());
        }
    }
    ui.separator();
    if let Some(link) = invitation
        && ui.button(tl!("Copy Invitation")).clicked()
    {
        ui.ctx().copy_text(link);
        app.status(tl!("Invitation copied").to_string());
        ui.close();
    }
    // Inside craft-live the document is the Nextcloud file: it can be closed, not left.
    if app.services.host.is_some() && app.services.host_document == Some(app.session.document_id()) {
        if ui.button(tl!("Close")).clicked() {
            let _ = app.run("file.close", json!({}));
            ui.close();
        }
    } else if ui.button(tl!("Leave Live Session")).clicked() {
        if let Err(e) = app.run("collab.leave", json!({})) {
            app.status(e);
        }
        ui.close();
    }
    if let Some(p) = jump {
        go_to(app, &p);
        ui.close();
    }
}

/// The session's state in the status bar, and the room's message (a wrong key, another app's
/// room) when there is one.
pub fn status(app: &WordApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let Some(room) = app.session.active_room() else { return };
    let state = state_text(app).unwrap_or_default();
    let n = room.peers().len();
    let text = if n > 0 {
        format!("{} · {}", tl!("Live session"), crate::i18n::fmt(tl!("{count} others"), &[("count", &n.to_string())]))
    } else {
        tl!("Live session").to_string()
    };
    ui.label(RichText::new(format!("{text} · {state}")).font(regular(12.0)).color(t.text_dim)).on_hover_text(room.room.clone());
    if let Some(m) = room.refused.clone().or_else(|| room.message.clone()) {
        ui.label(RichText::new(m).font(regular(12.0)).color(t.red));
    }
}

/// Others' selections (shaded in their colours), carets (a bar with their name) and recent
/// edits (a fading mark). `placements` pairs each visible page's document index with its
/// screen rectangle; `scale(page, page rect)` is the page's screen scale.
pub fn paint_remote(app: &WordApp, painter: &Painter, layout: &DocLayout, placements: &[(usize, Rect)], scale: &dyn Fn(usize, Rect) -> f32) {
    if app.session.active_room().is_none_or(|r| r.document != app.session.document_id()) {
        return;
    }
    let to_screen = |pi: usize, x: f32, y: f32, w: f32, h: f32| -> Option<Rect> {
        let (_, pr) = placements.iter().find(|(page, _)| *page == pi)?;
        let s = scale(pi, *pr);
        Some(Rect::from_min_size(pos2(pr.min.x + x * s, pr.min.y + y * s), vec2(w * s, h * s)))
    };
    let now = crate::now_ms();
    let doc = &app.session.doc;
    let hint = app.session.page_hint;
    for (story, path, at) in &app.collab.highlights {
        let Some(p) = doc.para(*story, path) else { continue };
        let fade = (1.0 - (now - at) / HIGHLIGHT_MS).clamp(0.0, 1.0) as f32;
        let (a, b) = (Pos { story: *story, path: path.clone(), off: 0 }, Pos { story: *story, path: path.clone(), off: p.text.len() });
        for sr in layout.selection_rects(doc, &a, &b, hint).into_iter().filter_map(|(pi, r)| to_screen(pi, r.x - 4.0, r.y, 2.5, r.h)).take(200) {
            painter.rect_filled(sr, 1.0, Color32::from_rgba_unmultiplied(255, 176, 0, (200.0 * fade) as u8));
        }
    }
    let Some(room) = app.session.active_room() else { return };
    for peer in room.peers() {
        let c = color(&peer.user.color);
        let Some(focus) = peer.focus.clone().map(|f| doc.clamp(&f)) else { continue };
        if let Some(anchor) = peer.anchor.clone().map(|a| doc.clamp(&a))
            && anchor != focus
            && anchor.story == focus.story
        {
            let (a, b) = if anchor <= focus { (&anchor, &focus) } else { (&focus, &anchor) };
            for sr in layout.selection_rects(doc, a, b, hint).into_iter().filter_map(|(pi, r)| to_screen(pi, r.x, r.y, r.w, r.h)).take(2_000) {
                painter.rect_filled(sr, 0.0, c.gamma_multiply(0.18));
            }
        }
        let Some(caret) = layout.caret_on(&focus, hint) else { continue };
        let Some(bar) = to_screen(caret.page, caret.x, caret.top, 0.0, caret.height) else { continue };
        painter.line_segment([bar.left_top(), bar.left_bottom()], Stroke::new(2.0, c));
        let galley = painter.layout_no_wrap(peer.user.name.clone(), medium(10.0), Color32::WHITE);
        let tag = Rect::from_min_size(pos2(bar.min.x - 1.0, bar.min.y - galley.size().y - 3.0), galley.size() + vec2(8.0, 3.0));
        painter.rect_filled(tag, egui::CornerRadius { nw: 3, ne: 3, se: 3, sw: 0 }, c);
        painter.galley(tag.min + vec2(4.0, 1.5), galley, Color32::WHITE);
    }
}

// ---------------------------------------------------------------- the Share dialog

/// The Share dialog: start a live session from this document, or join one, through a transport
/// add-in (its `share` and `join` commands answer with the room to join).
#[derive(Clone, Debug, serde::Serialize)]
pub struct ShareDialog {
    pub join: bool,
    /// Transport add-ins: (id, label).
    pub transports: Vec<(String, String)>,
    pub transport: usize,
    pub name: String,
    pub color: String,
    pub encrypt: bool,
    pub link: String,
    /// Joining replaces the document: the user agreed to lose its unsaved changes.
    pub discard: bool,
    /// The document and revision the consent was ticked at: an edit made afterwards (in another
    /// window sharing the session) is not covered by it and asks for the box again.
    #[serde(skip)]
    pub discard_rev: Option<(u64, u64)>,
    /// The document the consent was given for; a window switch must not carry it to another.
    pub document: u64,
    pub error: String,
}

impl ShareDialog {
    pub fn new(app: &mut WordApp, join: bool) -> ShareDialog {
        let st = app.session.run("collab.status", &json!({})).unwrap_or_default();
        let transports = st["transports"]
            .as_array()
            .map(|a| a.iter().map(|t| (t["id"].as_str().unwrap_or("").to_string(), t["label"].as_str().unwrap_or("").to_string())).collect())
            .unwrap_or_default();
        let user = &st["user"];
        ShareDialog {
            join,
            document: app.session.document_id(),
            transports,
            transport: 0,
            name: user["name"].as_str().unwrap_or("").to_string(),
            color: user["color"].as_str().unwrap_or("#3B7DD8").to_string(),
            encrypt: true,
            link: String::new(),
            discard: false,
            discard_rev: None,
            error: String::new(),
        }
    }
}

enum Action {
    None,
    Close,
    Go,
}

pub fn show_dialog(app: &mut WordApp, ctx: &egui::Context) {
    let Some(crate::office_dialog::OfficeDialog::Share(mut d)) = app.dialog.take() else { return };
    let mut open = true;
    let mut action = Action::None;
    let dirty = app.session.dirty || app.document_unsaved_by_id(app.session.document_id()) || crate::panes::has_comment_drafts(app);
    let in_room = app.session.active_room().is_some();
    let id = egui::Id::unique("collab-share-dialog");
    let popup_was_open = egui::Popup::is_any_open(ctx);
    let window = egui::Window::new(tl!("Live Session")).id(id).collapsible(false).resizable(false);
    let shown = crate::office_dialog::place_dialog(ctx, id, window).open(&mut open).show(ctx, |ui| {
        ui.set_min_width(380.0);
        ui.set_max_width(460.0);
        if in_room {
            session_popover(ui, app);
        } else {
            let doc_rev = (app.session.document_id(), app.session.rev());
            action = body(ui, &mut d, dirty, doc_rev);
        }
    });
    if let Some(shown) = &shown {
        crate::office_dialog::count_dialog_frame(ctx, id);
        // Modal, as the other standalone dialogs are: the window behind it keeps no pointer or
        // keyboard input while Share is open (#8297).
        ctx.move_to_top(shown.response.layer_id);
        ctx.memory_mut(|m| m.set_modal_layer(shown.response.layer_id));
    }
    // Escape closes Share like the generic dialogs, unless it is closing a popup (a combo box's
    // list, a colour picker) or hosted dialogs are open above it.
    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !popup_was_open && !egui::Popup::is_any_open(ctx) && app.dialog_host.is_empty();
    if !open || escape || (in_room && app.session.active_room().is_none()) {
        action = Action::Close;
    }
    match action {
        Action::None => app.dialog = Some(crate::office_dialog::OfficeDialog::Share(d)),
        Action::Close => {
            app.collab.join_discard = None;
            app.canvas.focus_pending = true;
        }
        Action::Go => {
            if let Err(e) = go(app, &d) {
                d.error = e;
                app.dialog = Some(crate::office_dialog::OfficeDialog::Share(d));
            } else {
                app.canvas.focus_pending = true;
            }
        }
    }
}

fn body(ui: &mut Ui, d: &mut ShareDialog, dirty: bool, doc_rev: (u64, u64)) -> Action {
    let t = Tokens::get(ui.ctx());
    ui.horizontal(|ui| {
        ui.radio_value(&mut d.join, false, tl!("Start a live session"));
        ui.radio_value(&mut d.join, true, tl!("Join a live session"));
    });
    ui.add_space(6.0);
    if d.transports.is_empty() {
        ui.label(RichText::new(tl!("Live sessions need a co-editing add-in (a transport). Add one in File › Options › Add-ins.")).color(t.text_dim));
    }
    egui::Grid::new("share_grid").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let connection_label = ui.label(tl!("Connection:"));
        // The id, not the label, is the value: two add-ins may share a label, and the picked one
        // must be the one whose row was chosen. The closed field shows the label.
        let current = d.transports.get(d.transport).map(|(id, _)| id.clone()).unwrap_or_default();
        let options: Vec<Entry<String>> =
            d.transports.iter().map(|(id, label)| Entry::new(id.clone(), label.clone()).closed_label(label.clone())).collect();
        let mut picked = current.clone();
        let combo = ComboBox::new("", Bind::bound(&mut picked), &options).show(ui);
        let _ = combo.edit.response.labelled_by(connection_label.id);
        if picked != current
            && let Some(i) = d.transports.iter().position(|(id, _)| *id == picked)
        {
            d.transport = i;
        }
        ui.end_row();
        let name_label = ui.label(tl!("Your name:"));
        ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(240.0)).labelled_by(name_label.id);
        ui.end_row();
        ui.label(tl!("Your colour:"));
        let mut c = color(&d.color);
        if ui.color_edit_button_srgba(&mut c).changed() {
            d.color = format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b());
        }
        ui.end_row();
        if d.join {
            let invitation_label = ui.label(tl!("Invitation:"));
            ui.add(egui::TextEdit::singleline(&mut d.link).desired_width(240.0).hint_text(tl!("Paste the invitation link")))
                .labelled_by(invitation_label.id);
            ui.end_row();
        }
    });
    if d.join {
        expire_stale_consent(d, dirty, doc_rev);
        if dirty {
            ui.add_space(4.0);
            ui.label(RichText::new(tl!("Joining replaces this document, which has unsaved changes.")).color(t.orange));
            let before = d.discard;
            ui.checkbox(&mut d.discard, tl!("Discard my unsaved changes"));
            if d.discard && !before {
                d.discard_rev = Some(doc_rev);
            } else if !d.discard {
                d.discard_rev = None;
            }
        }
    } else {
        ui.checkbox(&mut d.encrypt, tl!("Encrypt end to end"));
    }
    if !d.error.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new(&d.error).color(t.red));
    }
    ui.add_space(8.0);
    let ready = !d.transports.is_empty() && !d.name.trim().is_empty() && (!d.join || (!d.link.trim().is_empty() && (!dirty || d.discard)));
    let mut action = Action::None;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.button(tl!("Cancel")).clicked() {
            action = Action::Close;
        }
        let go = if d.join { tl!("Join") } else { tl!("Start") };
        if ui.add_enabled(ready, egui::Button::new(go)).clicked() {
            action = Action::Go;
        }
    });
    action
}

/// Drops a consent that no longer covers the document's revision. The consent was given for one
/// revision: a later edit (from another window on the same document) is not covered by it. A dirty
/// document asks for the box again; a clean one needs no consent at all, so the stale one is
/// dropped silently and the join goes on (#8297).
fn expire_stale_consent(d: &mut ShareDialog, dirty: bool, doc_rev: (u64, u64)) {
    if d.discard && d.discard_rev != Some(doc_rev) {
        d.discard = false;
        d.discard_rev = None;
        if dirty {
            d.error = tl!("This document changed since you agreed to discard changes; review Join again.").to_string();
        }
    }
}

/// Runs the transport's `share` or `join` command; its answer's `collab.join` starts the session
/// (see `plugin_ui::after_run`).
fn go(app: &mut WordApp, d: &ShareDialog) -> Result<(), String> {
    let doc_rev = (app.session.document_id(), app.session.rev());
    if d.join && d.discard && d.discard_rev != Some(doc_rev) {
        return Err(tl!("This document changed since you agreed to discard changes; review Join again.").to_string());
    }
    let (plugin, _) = d.transports.get(d.transport).cloned().ok_or_else(|| tl!("Choose a connection").to_string())?;
    let command = if d.join { "join" } else { "share" };
    if wordcraft_plugin::get(&plugin).is_some_and(|p| p.manifest.command(command).is_none()) {
        return Err(crate::i18n::fmt(tl!("This add-in has no {command} command"), &[("command", command)]));
    }
    app.run("collab.setUser", json!({"name": d.name.trim(), "color": d.color}))?;
    let was_dirty = app.session.dirty;
    let document_before = app.session.document_id();
    let params = if d.join {
        if d.discard {
            // The user chose to lose the unsaved changes: joining may replace the document. Keep
            // the consent the box was ticked for (its document and revision) for a dialog
            // continuation, which runs collab.join later.
            app.collab.join_discard = Some(doc_rev);
            app.session.dirty = false;
        }
        json!({"link": d.link.trim(), "name": d.name.trim(), "color": d.color})
    } else {
        json!({"name": d.name.trim(), "color": d.color, "encrypt": d.encrypt})
    };
    let started = app.run("plugins.run", json!({"plugin": plugin, "command": command, "params": params}));
    // Consent belongs to this attempt only: a failure, or no continuation, drops it. While an
    // add-in dialog is pending, the approved continuation may still use it.
    if started.is_err() || (app.session.active_room().is_none() && app.dialog.is_none()) {
        app.collab.join_discard = None;
    }
    // Until a session replaces the document, its unsaved changes are still there to save: a
    // failed join, or one still waiting on the add-in's dialog, doesn't lose them.
    if app.session.document_id() == document_before || started.is_err() {
        app.session.dirty |= was_dirty;
    }
    started?;
    if app.session.active_room().is_none() && app.dialog.is_none() {
        return Err(tl!("The add-in didn't start a live session").to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_engine::Session;

    /// Consent to discard covers the document revision the box was ticked at: an edit made after
    /// it (from another window sharing the session) is not covered and Join refuses it.
    #[test]
    fn a_discard_consent_does_not_cover_an_edit_made_after_it() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Draft")), crate::Services::default());
        app.session.dirty = true;
        let mut d = ShareDialog::new(&mut app, true);
        d.transports = vec![("fake".into(), "Fake".into())];
        d.link = "wordcraft://live/room".into();
        d.discard = true;
        d.discard_rev = Some((app.session.document_id(), app.session.rev()));
        // Another window sharing the session edits the document after the box was ticked.
        app.session.run("text.insert", &json!({"text": " later"})).unwrap();
        let err = go(&mut app, &d).expect_err("the stale consent does not allow the join");
        assert!(err.contains("changed since you agreed"), "{err}");
        assert!(app.session.dirty, "the document stays dirty and unsaved");
        assert!(app.collab.join_discard.is_none(), "no discard consent was recorded");
    }

    /// A consent that no longer covers the document's revision is dropped. A dirty document asks
    /// for the box again (#8297).
    #[test]
    fn a_stale_discard_consent_asks_again_for_a_dirty_document() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Draft")), crate::Services::default());
        app.session.dirty = true;
        let mut d = ShareDialog::new(&mut app, true);
        d.discard = true;
        d.discard_rev = Some((app.session.document_id(), app.session.rev()));
        // Another window sharing the session edits the document after the box was ticked.
        app.session.run("text.insert", &json!({"text": " later"})).unwrap();
        let doc_rev = (app.session.document_id(), app.session.rev());
        expire_stale_consent(&mut d, true, doc_rev);
        assert!(!d.discard, "the stale consent is dropped");
        assert!(d.discard_rev.is_none(), "the stale revision is dropped with it");
        assert!(d.error.contains("changed since you agreed"), "{}", d.error);
    }

    /// A clean document needs no consent: a stale one is dropped silently, so the join goes on
    /// instead of refusing for a revision the document no longer has (#8297).
    #[test]
    fn a_stale_discard_consent_does_not_refuse_a_clean_document() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Saved")), crate::Services::default());
        let mut d = ShareDialog::new(&mut app, true);
        d.discard = true;
        d.discard_rev = Some((app.session.document_id(), app.session.rev()));
        // Another window sharing the session edits the document after the box was ticked, and the
        // document is saved: it is clean now, so there is nothing to discard.
        app.session.run("text.insert", &json!({"text": " later"})).unwrap();
        app.session.dirty = false;
        let doc_rev = (app.session.document_id(), app.session.rev());
        expire_stale_consent(&mut d, false, doc_rev);
        assert!(!d.discard, "the stale consent is dropped");
        assert!(d.discard_rev.is_none(), "the stale revision is dropped with it");
        assert!(d.error.is_empty(), "a clean document needs no consent, so nothing is refused");
    }
}
