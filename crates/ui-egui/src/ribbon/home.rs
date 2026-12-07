use craft::behavior::{EditEvent, IconId, keyed};
use craft::menu::{CommandRef, RibbonGroup, RibbonRow};
use craft::theme::variant::Tone;
use craft::theme::{Emphasis, Variant};
use craft::ui::buttons::{Arrangement, Button, IconButton, SplitButton, SplitMenu, ToggleButton};
use craft::ui::contract::{
    ActivateOn, Bind, BodyCx, CollectionEvent, Entry, Gap, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _,
};
use craft::ui::display::Divider;
use craft::ui::layout_components::Stack;
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::{HAlign, TextRun};
use craft::ui::tile_grid::{CaptionPlace, Tile, TileGrid};
use wordcraft_doc::props::Align;

use super::common::{centred_two_rows, icon_only, menu_button, painted_ibeam_over, two_rows};
use super::underline::underline_menu;
use egui::vec2;
use serde_json::Value;

use super::{Ui, WordApp, json};
use crate::colors::{Remember, Target};

/// A wheel run in a ribbon combo box, kept between passes until the picker commits or cancels it.
#[derive(Clone)]
struct WheelRun {
    /// The selection's current value while the run goes on; another value ends what is kept.
    from: String,
    /// The value the run proposes, which the box must go on showing or the picker cancels the run.
    to: String,
    /// The pass that kept it, so a box that was not drawn since does not take it up again.
    pass: u64,
}

/// Whether `edit` is a step in the box rather than an Enter commit or a list pick: the commit that ends a wheel run
/// (`wheel_commit`), or a `Set` by Up, Down, or a hovered wheel on the box.
fn stepped_in_box(ctx: &egui::Context, edit: &craft::ui::contract::EditResponse<String>, wheel_commit: bool) -> bool {
    let is_set =
        matches!(edit.events.iter().rev().find(|e| matches!(e, EditEvent::Set { .. } | EditEvent::Commit { .. })), Some(EditEvent::Set { .. }));
    let wheel_set = is_set && edit.response.hovered() && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. })));
    let arrow_set = is_set
        && craft::ui::runtime::focus::has(ctx, edit.response.id)
        && ctx
            .input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::ArrowUp | egui::Key::ArrowDown, pressed: true, .. })));
    wheel_commit || wheel_set || arrow_set
}

fn wheel_run_box<R>(
    ui: &mut Ui,
    key: egui::Id,
    current: &str,
    show: impl FnOnce(&mut Ui, &mut String) -> (craft::ui::contract::EditResponse<String>, R),
    applied: fn(&R) -> Option<String>,
) -> (craft::ui::contract::EditResponse<String>, R, bool) {
    let pass = ui.ctx().cumulative_pass_nr();
    let run = ui.data(|d| d.get_temp::<WheelRun>(key)).filter(|run| run.from == current && pass <= run.pass.saturating_add(1));
    let mut value = run.as_ref().map_or(current, |run| run.to.as_str()).to_string();
    let (edit, extra) = show(ui, &mut value);
    painted_ibeam_over(ui, &edit.response);
    // The wheel proposes with a gesture, which commits in a later pass, usually one with no wheel input.
    let (wheeled, enter) = ui.input(|i| {
        let mut wheeled = false;
        let mut enter = false;
        for e in &i.events {
            match e {
                egui::Event::MouseWheel { .. } => wheeled = true,
                egui::Event::Key { key: egui::Key::Enter, pressed: true, .. } => enter = true,
                _ => {}
            }
        }
        (wheeled, enter)
    });
    let wheeled = wheeled && edit.response.hovered();
    let mut running = run.is_some();
    let mut wheel_commit = false;
    for event in edit.events.iter() {
        match event {
            EditEvent::Begin { .. } => running |= wheeled && !enter,
            EditEvent::Update { value: v, .. } => {
                value = v.clone();
                running |= wheeled && !enter;
            }
            EditEvent::Commit { .. } => {
                wheel_commit |= running && !enter;
                running = false;
            }
            _ => running = false,
        }
    }
    if running {
        // A commit that ended an earlier gesture in this pass is applied by the host, so the selection holds it
        // next pass, and that is the value the run goes on from.
        let from = applied(&extra).unwrap_or_else(|| current.to_string());
        ui.data_mut(|d| d.insert_temp(key, WheelRun { from, to: value, pass }));
    } else {
        ui.data_mut(|d| d.remove::<WheelRun>(key));
    }
    (edit, extra, wheel_commit)
}

/// The Home tab's Font box over `current`, the selection's font.
fn font_family_box(ui: &mut Ui, app: &mut WordApp, current: &str) {
    let key = egui::Id::unique("home.font.wheelRun");
    let (edit, picked, wheel_commit) = wheel_run_box(
        ui,
        key,
        current,
        |ui, family| {
            let out = crate::widgets::font_box(ui, app, tl!("Font").to_string(), family);
            (out.edit, out.picked)
        },
        |picked: &Option<String>| picked.clone(),
    );
    if let Some(f) = &picked {
        let _ = app.run("format.font", json!({"name": f}));
        // Enter or a pick from the list hands the keyboard back to the document, as Word does (#9233).
        // Up, Down and the wheel step the font while keeping focus in the box (#9247).
        let held = ui.ctx().memory(|m| m.focused());
        if !stepped_in_box(ui.ctx(), &edit, wheel_commit) && (held.is_none() || craft::ui::runtime::focus::has(ui.ctx(), edit.response.id)) {
            app.canvas.focus_page(ui.ctx());
        }
    }
}

/// The Home tab's Font Size box over `current`, the selection's formatted font size.
fn font_size_box(ui: &mut Ui, app: &mut WordApp, current: &str) {
    let key = egui::Id::unique("home.fontSize.wheelRun");
    let (edit, _, wheel_commit) = wheel_run_box(
        ui,
        key,
        current,
        |ui, size| {
            let out = craft::ui::pickers::ComboBox::new(tl!("Font Size").to_string(), Bind::given(size.clone()), font_size_entries())
                .tooltip(tl!("Font Size").to_string())
                .show(ui);
            (out.edit, ())
        },
        |_: &()| None,
    );
    if let Some(v) = edit.events.committed()
        && let Ok(x) = v.trim().parse::<f64>()
    {
        let _ = app.run("format.size", json!({"size": x}));
    }
    // Enter or a pick from the list hands the keyboard back to the document, as Word does (#9233).
    // Up, Down and the wheel step the size while keeping focus in the box (#9351).
    let held = ui.ctx().memory(|m| m.focused());
    if edit.events.committed().is_some()
        && !stepped_in_box(ui.ctx(), &edit, wheel_commit)
        && (held.is_none() || craft::ui::runtime::focus::has(ui.ctx(), edit.response.id))
    {
        app.canvas.focus_page(ui.ctx());
    }
}

/// A ribbon group titled `title`, with the Dialog Launcher `launcher` when it has one.
fn ribbon_group(key: &'static str, title: &str, icon: &'static str, launcher: Option<&str>) -> RibbonGroup<'static> {
    let group = RibbonGroup::new(key, tl!(title).to_string(), crate::icons::spec(icon));
    match launcher {
        Some(id) => group.launcher(CommandRef::new(id)),
        None => group,
    }
}

/// The Format Painter button. A click arms it for one use (outlined); a double-click keeps
/// it on across several uses (selected look), like Word. Esc or another click turns it off.
fn format_painter_button(ui: &mut Ui, app: &mut WordApp) {
    let sticky = matches!(app.session.painter, Some((_, _, true)));
    let armed = app.session.painter.is_some();
    let mut button = Button::command(CommandRef::with_params("edit.formatPainter", json!({})))
        .icon(IconId::new("painter"))
        .label(tl!("Format").to_string())
        .tooltip(tl!("Format Painter").to_string())
        .selected(sticky);
    if armed && !sticky {
        button = button.variant(Variant::look(Emphasis::Outline, Tone::Accent));
    }
    if button.show(ui).clicks == 2 {
        painter_double_click(app);
    }
}

/// A double-click fires `clicked()` twice, so by now the painter has been armed and disarmed again.
/// Arm it once more, this time sticky.
pub(super) fn painter_double_click(app: &mut WordApp) {
    if app.session.painter.is_some() {
        let _ = app.run("edit.formatPainter", json!({}));
    }
    let _ = app.run("edit.formatPainter", json!({"sticky": true}));
}

/// The bullets of the Bullet Library, in tile order.
const BULLETS: [&str; 7] = ["•", "○", "▪", "◆", "➢", "✓", "–"];

/// Change List Level › and Define New Bullet… at the foot of the Bullets drop-down (#2786).
/// Change List Level is for a paragraph in a list of its own numbering, the one `para.listLevel`
/// changes (a style's numbering it leaves alone).
fn bullet_list_items(ui: &mut Ui, app: &mut WordApp) {
    Divider::horizontal().show(ui);
    let in_list = app.session.doc.para_at(&app.session.sel.focus).and_then(|p| p.props.numbering).is_some_and(|n| n.num != 0);
    Menu::submenu_row_enabled(ui, tl!("Change List Level").to_string(), in_list, |ui, _| {
        for level in 0..9u8 {
            let label = format!("{} {}", tl!("Level"), level + 1);
            MenuItem::command(CommandRef::with_params("para.listLevel", json!({"level": level}))).label(label).show(ui);
        }
    });
    MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "defineBullet"}))).label(tl!("Define New Bullet…").to_string()).show(ui);
}

/// The Bullets drop-down: the Bullet Library as tiles, None, and the list-level rows.
fn bullets_menu(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp) {
    MenuItem::heading(tl!("Bullet Library").to_string()).show(ui);
    let source = keyed(&BULLETS, |c| *c);
    let out = TileGrid::new(tl!("Bullet Library").to_string())
        .caption(CaptionPlace::None)
        .select(SelectMode::None)
        .activate(ActivateOn::Click)
        .card_columns(BULLETS.len())
        .thumb_size(ThumbSize::Small)
        // One row, all shown; the menu's body is the one scroll.
        .natural_height(true)
        .show_items(ui, &source, &mut |c, _| {
            let c: &'static str = c;
            Tile::new(c).thumb(ThumbAspect::SQUARE, move |cx, r| paint_bullet(cx, r, c))
        });
    for event in &out.response.events {
        if let CollectionEvent::Activate(c) = event {
            let _ = app.run("para.bullets", json!({"kind": c}));
            cx.request_close();
        }
    }
    MenuItem::command(CommandRef::with_params("para.bullets", json!({"off": true}))).label(tl!("None").to_string()).show(ui);
    bullet_list_items(ui, app);
}

/// One Bullet Library tile. The interface fonts have no ➢, so its tile draws the arrowhead, scaled from the tile.
fn paint_bullet(cx: &craft::ui::primitives::ContentPainterCx<'_>, r: egui::Rect, c: &str) {
    let ink = cx.ink();
    if c == "➢" {
        let m = r.center();
        let s = r.height() * 0.2;
        let pts = [(-0.8, -1.0), (1.0, 0.0), (-0.8, 1.0), (-0.3, 0.0)].map(|(x, y)| m + vec2(x * s, y * s));
        cx.painter.add(egui::Shape::convex_polygon(vec![pts[0], pts[1], pts[3]], ink, egui::Stroke::NONE));
        cx.painter.add(egui::Shape::convex_polygon(vec![pts[3], pts[1], pts[2]], ink, egui::Stroke::NONE));
    } else {
        cx.with_draw(|d| {
            d.text(r, &TextRun::new(c).role(craft::theme::TypeRole::Body).align(HAlign::Center));
        });
    }
}

/// The Text Effects and Typography menu.
fn text_effects_menu(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp) {
    super::galleries::wordart(ui, cx, app, "format.textEffects");
    Divider::horizontal().show(ui);
    let theme = app.session.doc.settings.theme_colors.clone();
    Menu::submenu_row(ui, tl!("Text Fill").to_string(), |ui, cx| crate::wordart_menus::fill_menu(ui, cx, app, &theme));
    let outline = crate::wordart_menus::current_outline(app);
    Menu::submenu_row(ui, tl!("Text Outline").to_string(), |ui, _| crate::wordart_menus::outline_menu(ui, app, outline));
    crate::wordart_menus::effects_menu(ui, app, false);
    Divider::horizontal().show(ui);
    for (label, id) in [
        ("Outline", "format.outline"),
        ("Shadow", "format.shadow"),
        ("Small Caps", "format.smallCaps"),
        ("All Caps", "format.allCaps"),
        ("Double Strikethrough", "format.doubleStrikethrough"),
    ] {
        MenuItem::command(CommandRef::new(id)).label(tl!(label).to_string()).show(ui);
    }
}

fn format_font_size(s: f64) -> String {
    if s.fract() == 0.0 { format!("{s:.0}") } else { format!("{s}") }
}

fn font_size_entries() -> &'static [Entry<String>] {
    static ENTRIES: std::sync::OnceLock<Vec<Entry<String>>> = std::sync::OnceLock::new();
    ENTRIES.get_or_init(|| {
        wordcraft_engine::cmd::format::SIZES
            .iter()
            .map(|s| {
                let label = format_font_size(f64::from(*s));
                Entry::new(label.clone(), label)
            })
            .collect()
    })
}

/// Whether right-to-left is in use, so Home › Paragraph shows its Left-to-Right and Right-to-Left Text Direction
/// buttons, much as Word shows them only while a right-to-left language is enabled: right-to-left content in the
/// document (text, a paragraph, or a table whose style makes its paragraphs right to left), kept until the document
/// closes once the group has been drawn with it, so editing never takes the buttons away; a right-to-left interface;
/// the caret in a paragraph that reads right to left (`caret_rtl`, whatever the document fact has seen); or a
/// right-to-left default language (Options › Language). The document fact is asked first, whatever else holds, so it
/// sees what the document holds each time the group is drawn, the caret's paragraph included. Without the buttons each
/// of the group's two rows holds seven controls. The commands stay in the Paragraph dialog, Search and the customize
/// dialogs.
fn rtl_in_use(ui: &Ui, app: &WordApp, caret_rtl: bool) -> bool {
    let language = app.session.prefs.default_language.as_deref().or(app.session.editing_lang.as_deref());
    wordcraft_engine::cmd::para::uses_rtl(&app.session)
        || craft::ui::runtime::env::Env::of(ui).direction.is_rtl()
        || caret_rtl
        || language.is_some_and(|tag| craft::i18n::direction(tag).is_rtl())
}

pub(super) fn home(row: &mut RibbonRow<'_>, app: &mut WordApp) {
    // Read directly, not as a command: every command consumes the engine's pending undo joins, and
    // the ribbon draws between an input method's deletion and the commit that replaces it.
    let st = wordcraft_engine::cmd::format::cached_state(&app.session);
    let flag = |k: &str| st.get(k).and_then(Value::as_bool).unwrap_or(false);
    row.group(ribbon_group("clipboard", "Clipboard", "paste", Some("edit.clipboardPane")), |ui| {
        // The face opens the menu and runs no command, so its tooltip adds Paste's key itself, as this
        // platform writes it ("Paste (Ctrl+V)", "Paste (⌘V)" on macOS). The name screen readers read is "Paste".
        let paste_tip = match craft::ui::runtime::commands::resolve(ui.ctx(), CommandRef::new("edit.paste")).chord {
            Some(chord) => craft::ui::contract::tooltip::with_chord(tl!("Paste"), &chord, craft::ui::runtime::windows::os_of(ui.ctx())),
            None => tl!("Paste").to_string(),
        };
        let face = Button::new(tl!("Paste").to_string()).icon(IconId::new("paste")).tooltip(paste_tip).arrangement(Arrangement::Stacked);
        menu_button(ui, face, tl!("Paste").to_string(), Some("edit.paste"), |ui, _| {
            crate::canvas::context_menu::paste_menu_item(app, ui);
            for (label, id) in [
                ("Keep Text Only", "edit.pasteText"),
                ("Merge Formatting", "edit.pasteMerge"),
                ("Paste as Nested Table", "edit.pasteNestedTable"),
                ("Paste Special…", "edit.pasteSpecial"),
            ] {
                MenuItem::command(CommandRef::new(id)).label(tl!(label).to_string()).show(ui);
            }
        });
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            for (icon, label, id) in [("cut", "Cut", "edit.cut"), ("copy", "Copy", "edit.copy")] {
                Button::command(CommandRef::new(id))
                    .icon(crate::icons::spec(icon))
                    .label(tl!(label).to_string())
                    .tooltip(tl!(label).to_string())
                    .show(ui);
            }
            format_painter_button(ui, app);
        });
    });
    row.group(ribbon_group("font", "Font", "font", Some("format.fontDialog")), |ui| {
        // The Font and Paragraph groups' small buttons sit side by side with no gap, as the old ribbon's (1 pt apart),
        // and show their icons alone so they never expand with text labels (#7308). Their two rows spread over the
        // height of the three rows beside them (`two_rows`).
        icon_only(ui, |ui| {
            two_rows(ui, |ui, at| {
                if at == 0 {
                    font_family_box(ui, app, st.get("font").and_then(Value::as_str).unwrap_or(""));
                    // Given, not bound: a bound local rebuilt from the engine each frame cancels the typed draft (#8921).
                    let size = st.get("size").and_then(Value::as_f64).map(format_font_size).unwrap_or_default();
                    font_size_box(ui, app, &size);
                    for (icon, tip, id) in [("grow", "Increase Font Size", "format.growFont"), ("shrink", "Decrease Font Size", "format.shrinkFont")]
                    {
                        IconButton::command(crate::icons::spec(icon), CommandRef::new(id))
                            .label(tl!(tip).to_string())
                            .tooltip(tl!(tip).to_string())
                            .show(ui);
                    }
                    let face = Button::new(tl!("Change Case").to_string()).icon(crate::icons::spec("case")).tooltip(tl!("Change Case").to_string());
                    menu_button(ui, face, tl!("Change Case").to_string(), Some("format.changeCase"), |ui, _| {
                        for (label, mode) in [
                            ("Sentence case.", "sentence"),
                            ("lowercase", "lower"),
                            ("UPPERCASE", "upper"),
                            ("Capitalize Each Word", "title"),
                            ("tOGGLE cASE", "toggle"),
                        ] {
                            MenuItem::command(CommandRef::with_params("format.changeCase", json!({"mode": mode})))
                                .label(tl!(label).to_string())
                                .show(ui);
                        }
                    });
                    for (icon, tip, id) in [("clear", "Clear All Formatting", "format.clear"), ("phonetic", "Phonetic Guide", "format.phonetic")] {
                        IconButton::command(crate::icons::spec(icon), CommandRef::new(id))
                            .label(tl!(tip).to_string())
                            .tooltip(tl!(tip).to_string())
                            .show(ui);
                    }
                } else {
                    for (icon, tip, id, on) in [("bold", "Bold", "format.bold", flag("bold")), ("italic", "Italic", "format.italic", flag("italic"))]
                    {
                        ToggleButton::command(CommandRef::new(id))
                            .icon(crate::icons::spec(icon))
                            .icon_only()
                            .selected(on)
                            .tooltip(tl!(tip).to_string())
                            .show(ui);
                    }
                    SplitButton::<String>::command(
                        CommandRef::with_params("format.underline", json!({})),
                        SplitMenu::Body(Box::new(|ui, _| underline_menu(ui, app))),
                    )
                    .icon(crate::icons::spec("underline"))
                    .selected(flag("underline"))
                    .tooltip(tl!("Underline").to_string())
                    .show(ui);
                    for (icon, tip, id, on) in [
                        ("strike", "Strikethrough", "format.strikethrough", flag("strike")),
                        ("subscript", "Subscript", "format.subscript", flag("subscript")),
                        ("superscript", "Superscript", "format.superscript", flag("superscript")),
                        ("charborder", "Character Border", "format.border", flag("border")),
                    ] {
                        ToggleButton::command(CommandRef::new(id))
                            .icon(crate::icons::spec(icon))
                            .icon_only()
                            .selected(on)
                            .tooltip(tl!(tip).to_string())
                            .show(ui);
                    }
                    IconButton::command(crate::icons::spec("enclose"), CommandRef::new("format.enclose"))
                        .label(tl!("Enclose Characters").to_string())
                        .tooltip(tl!("Enclose Characters").to_string())
                        .show(ui);
                    let face = Button::new(tl!("Text Effects and Typography").to_string())
                        .icon(crate::icons::spec("effects"))
                        .tooltip(tl!("Text Effects and Typography").to_string());
                    menu_button(ui, face, tl!("Text Effects and Typography").to_string(), None, |ui, cx| text_effects_menu(ui, cx, app));
                    crate::colors::highlight_split(ui, app, tl!("Text Highlight Color"));
                    crate::colors::font_color_split(ui, app, tl!("Font Color"), Target::cmd("format.color").remember(Remember::FontColor));
                }
            });
        });
    });
    row.group(ribbon_group("paragraph", "Paragraph", "paragraph", Some("para.dialog")), |ui| {
        let rp = app.session.doc.para_at(&app.session.sel.focus).map(|_| wordcraft_engine::cmd::para::selection_para(&app.session));
        let lists = wordcraft_engine::cmd::para::list_buttons(&app.session.doc, rp.as_ref().and_then(|r| r.numbering));
        // Alignment is shown as it reads on the page, so Left and Right swap in a right-to-left paragraph.
        let (align, rtl) = rp.as_ref().map_or((Align::Left, false), |r| (r.align.visual(r.bidi), r.bidi));
        let rtl_in_use = rtl_in_use(ui, app, rtl);
        let marks = app.session.view.marks;
        icon_only(ui, |ui| {
            centred_two_rows(ui, |ui, at| {
                if at == 0 {
                    SplitButton::<String>::command(
                        CommandRef::with_params("para.bullets", json!({})),
                        SplitMenu::Body(Box::new(|ui, cx| bullets_menu(ui, cx, app))),
                    )
                    .icon(IconId::new("bullets"))
                    .selected(lists.bullets)
                    .tooltip(tl!("Bullets").to_string())
                    .show(ui);
                    SplitButton::<String>::command(
                        CommandRef::with_params("para.numbering", json!({})),
                        SplitMenu::Body(Box::new(|ui, _| {
                            for (l, k) in [
                                ("1. 2. 3.", "numbered"),
                                ("1) 2) 3)", "numberedParen"),
                                ("I. II. III.", "outline"),
                                ("A. B. C.", "upperLetter"),
                                ("a) b) c)", "lowerLetter"),
                                ("a. b. c.", "lowerLetterDot"),
                                ("i. ii. iii.", "lowerRoman"),
                            ] {
                                MenuItem::command(CommandRef::with_params("para.numbering", json!({"kind": k}))).label(tl!(l).to_string()).show(ui);
                            }
                            Divider::horizontal().show(ui);
                            MenuItem::command(CommandRef::new("para.restartNumbering")).label(tl!("Restart at 1").to_string()).show(ui);
                            MenuItem::command(CommandRef::with_params("para.numbering", json!({"off": true})))
                                .label(tl!("None").to_string())
                                .show(ui);
                        })),
                    )
                    .icon(crate::icons::spec("numbering"))
                    .selected(lists.numbering)
                    .tooltip(tl!("Numbering").to_string())
                    .show(ui);
                    SplitButton::<String>::command(
                        CommandRef::with_params("para.multilevel", json!({})),
                        SplitMenu::Body(Box::new(|ui, _| {
                            for (l, k) in [("1. 1.1. 1.1.1.", "legal"), ("I. A. 1. a.", "outline")] {
                                MenuItem::command(CommandRef::with_params("para.multilevel", json!({"kind": k}))).label(tl!(l).to_string()).show(ui);
                            }
                            Divider::horizontal().show(ui);
                            // Lists linked to the heading styles: the headings carry the numbers. Each item
                            // reads as its first three levels, number then (translated) style name.
                            for (numbers, k) in [
                                (["1", "1.1", "1.1.1"], "headings"),
                                (["Article I.", "Section 1.01", "(a)"], "article"),
                                (["I.", "A.", "1."], "outlineHeadings"),
                                (["Chapter 1", "", ""], "chapter"),
                            ] {
                                let text = numbers
                                    .iter()
                                    .zip(["Heading 1", "Heading 2", "Heading 3"])
                                    .map(|(n, h)| if n.is_empty() { tl!(h).to_string() } else { format!("{} {}", tl!(n), tl!(h)) })
                                    .collect::<Vec<_>>()
                                    .join(" / ");
                                MenuItem::command(CommandRef::with_params("list.multilevelPreset", json!({"preset": k}))).label(text).show(ui);
                            }
                            Divider::horizontal().show(ui);
                            MenuItem::command(CommandRef::new("list.define")).label(tl!("Define New Multilevel List…").to_string()).show(ui);
                            Divider::horizontal().show(ui);
                            for lv in 0..9u64 {
                                MenuItem::command(CommandRef::with_params("para.listLevel", json!({"level": lv})))
                                    .label(crate::i18n::fmt(tl!("Change to Level {n}"), &[("n", &(lv + 1).to_string())]))
                                    .show(ui);
                            }
                        })),
                    )
                    .icon(crate::icons::spec("multilevel"))
                    .selected(lists.multilevel)
                    .tooltip(tl!("Multilevel List").to_string())
                    .show(ui);
                    for (icon, tip, id) in
                        [("outdent", "Decrease Indent", "para.outdent"), ("indent", "Increase Indent", "para.indent"), ("sort", "Sort", "para.sort")]
                    {
                        IconButton::command(crate::icons::spec(icon), CommandRef::new(id))
                            .label(tl!(tip).to_string())
                            .tooltip(tl!(tip).to_string())
                            .show(ui);
                    }
                    ToggleButton::command(CommandRef::new("view.marks"))
                        .icon(crate::icons::spec("pilcrow"))
                        .icon_only()
                        .selected(marks)
                        .tooltip(tl!("Show/Hide ¶").to_string())
                        .show(ui);
                } else {
                    let alignments = [
                        ("alignLeft", "Align Left", "para.alignLeft", align == Align::Left),
                        ("alignCenter", "Center", "para.alignCenter", align == Align::Center),
                        ("alignRight", "Align Right", "para.alignRight", align == Align::Right),
                        ("justify", "Justify", "para.justify", align == Align::Justify),
                    ];
                    let directions =
                        [("textLtr", "Left-to-Right Text Direction", "para.ltr", !rtl), ("textRtl", "Right-to-Left Text Direction", "para.rtl", rtl)];
                    let directions = if rtl_in_use { &directions[..] } else { &[] };
                    for &(icon, tip, id, on) in alignments.iter().chain(directions) {
                        ToggleButton::command(CommandRef::new(id))
                            .icon(crate::icons::spec(icon))
                            .icon_only()
                            .selected(on)
                            .tooltip(tl!(tip).to_string())
                            .show(ui);
                    }
                    let face = Button::new(tl!("Line and Paragraph Spacing").to_string())
                        .icon(IconId::new("lineSpacing"))
                        .tooltip(tl!("Line and Paragraph Spacing").to_string());
                    menu_button(ui, face, tl!("Line and Paragraph Spacing").to_string(), Some("para.lineSpacing"), |ui, _| {
                        for v in [1.0, 1.15, 1.5, 2.0, 2.5, 3.0] {
                            MenuItem::command(CommandRef::with_params("para.lineSpacing", json!({"value": v}))).label(format!("{v}")).show(ui);
                        }
                        Divider::horizontal().show(ui);
                        for (label, id) in [
                            ("Add Space Before Paragraph", "para.addSpaceBefore"),
                            ("Remove Space After Paragraph", "para.removeSpaceAfter"),
                            ("Line Spacing Options…", "para.dialog"),
                        ] {
                            MenuItem::command(CommandRef::new(id)).label(tl!(label).to_string()).show(ui);
                        }
                    });
                    crate::colors::shading_split(ui, app, tl!("Shading"), Target::cmd("para.shading").remember(Remember::Shading));
                    SplitButton::<String>::command(
                        CommandRef::with_params("para.borders", json!({"kind": "bottom"})),
                        SplitMenu::Body(Box::new(|ui, _| {
                            for (l, k) in [
                                ("Bottom Border", "bottom"),
                                ("Top Border", "top"),
                                ("Left Border", "left"),
                                ("Right Border", "right"),
                                ("No Border", "none"),
                                ("All Borders", "all"),
                                ("Outside Borders", "outside"),
                                ("Inside Borders", "inside"),
                            ] {
                                MenuItem::command(CommandRef::with_params("para.borders", json!({"kind": k}))).label(tl!(l).to_string()).show(ui);
                            }
                            Divider::horizontal().show(ui);
                            MenuItem::command(CommandRef::new("insert.horizontalLine")).label(tl!("Horizontal Line").to_string()).show(ui);
                            MenuItem::command(CommandRef::new("para.borders")).label(tl!("Borders and Shading…").to_string()).show(ui);
                        })),
                    )
                    .icon(IconId::new("borders"))
                    .tooltip(tl!("Borders").to_string())
                    .show(ui);
                }
            });
        });
    });
    // Advanced paragraph tools (#5043): conversions and cleanup over the selection, or the
    // whole document with Ctrl+A first (the commands take `scope: "all"` for that as well).
    row.group(ribbon_group("paragraphTools", "Paragraph Tools", "pilcrow", None), |ui| {
        let face = Button::new(tl!("Paragraph\nTools").to_string())
            .icon(crate::icons::spec("pilcrow"))
            .tooltip(tl!("Paragraph Tools").to_string())
            .arrangement(Arrangement::Stacked);
        menu_button(ui, face, tl!("Paragraph Tools").to_string(), None, |ui, _| {
            let run = |ui: &mut Ui, label: &str, id: &str, params: Value| {
                MenuItem::command(CommandRef::with_params(id, params)).label(tl!(label).to_string()).show(ui);
            };
            run(ui, "Split Lines into Paragraphs", "para.convertBreaks", json!({}));
            run(ui, "Add Blank Paragraphs Between", "para.blankBetween", json!({}));
            run(ui, "Separate Paragraphs", "para.separateParagraphs", json!({}));
            Divider::horizontal().show(ui);
            run(ui, "Delete Blank Paragraphs", "para.removeBlank", json!({}));
            run(ui, "Remove Leading Spaces", "para.trimLeadingSpaces", json!({}));
            run(ui, "Remove Extra Spaces", "para.removeExtraSpaces", json!({}));
            Divider::horizontal().show(ui);
            run(ui, "Indent Leading Spaces", "para.spacesToIndent", json!({}));
            run(ui, "Indents to Leading Spaces", "para.indentToSpaces", json!({}));
            run(ui, "Join Lines", "para.removeLineBreaks", json!({}));
            Divider::horizontal().show(ui);
            // The whole document, not just the selection.
            for (l, id) in [
                ("Delete Blank Paragraphs in the Whole Document", "para.removeBlank"),
                ("Remove Leading Spaces in the Whole Document", "para.trimLeadingSpaces"),
                ("Remove Extra Spaces in the Whole Document", "para.removeExtraSpaces"),
            ] {
                run(ui, l, id, json!({"scope": "all"}));
            }
        });
    });
    row.group(ribbon_group("styles", "Styles", "styles", Some("styles.pane")), |ui| {
        super::galleries::styles(ui, app, st.get("style").and_then(Value::as_str));
    });
    row.group(ribbon_group("editing", "Editing", "find", None), |ui| {
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            let face = Button::new(tl!("Find").to_string()).icon(IconId::new("find")).tooltip(tl!("Find").to_string());
            menu_button(ui, face, tl!("Find").to_string(), Some("edit.find"), |ui, _| {
                // As in Word: Find searches in the Navigation pane; Advanced Find is the dialog (#712).
                for (label, id, params) in [
                    ("Find", "edit.find", json!({})),
                    ("Advanced Find…", "edit.advancedFind", json!({})),
                    ("Go To…", "ui.dialog", json!({"name": "goto"})),
                ] {
                    MenuItem::command(CommandRef::with_params(id, params)).label(tl!(label).to_string()).show(ui);
                }
            });
            Button::command(CommandRef::with_params("ui.dialog", json!({"name": "replace"})))
                .icon(crate::icons::spec("replace"))
                .label(tl!("Replace").to_string())
                .tooltip(tl!("Replace").to_string())
                .show(ui);
            let face = Button::new(tl!("Select").to_string()).icon(IconId::new("select")).tooltip(tl!("Select").to_string());
            menu_button(ui, face, tl!("Select").to_string(), Some("select.all"), |ui, _| {
                for (label, id) in [("Select All", "select.all"), ("Select Paragraph", "select.paragraph"), ("Select Sentence", "select.sentence")] {
                    MenuItem::command(CommandRef::new(id)).label(tl!(label).to_string()).show(ui);
                }
            });
        });
    });
    row.group(ribbon_group("voice", "Voice", "dictate", None), |ui| {
        Button::command(CommandRef::new("tools.dictate"))
            .icon(IconId::new("dictate"))
            .label(tl!("Dictate").to_string())
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });
    row.group(ribbon_group("editor", "Editor", "editor", None), |ui| {
        Button::command(CommandRef::new("review.spelling"))
            .icon(crate::icons::spec("editor"))
            .label(tl!("Editor").to_string())
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });
}

#[cfg(test)]
mod tests {
    use crate::WordApp;
    use crate::test_harness::AppFrames as _;
    use egui::accesskit::Role;
    use egui::vec2;
    use egui_kittest::kittest::{By, NodeT as _, Queryable};
    use serde_json::json;
    use wordcraft_engine::Session;

    /// Unequal rows share the Paragraph body's horizontal centre, also in an RTL layout and in
    /// the collapsed group's popover. Centring must not stretch, shrink, overlap or drop controls.
    #[test]
    fn paragraph_rows_share_a_centre_without_changing_their_controls() {
        // A right-to-left interface brings in the text-direction buttons, after Justify (`rtl_in_use`).
        let row_names = |rtl: bool| {
            let mut lower = vec!["Align Left", "Center", "Align Right", "Justify"];
            if rtl {
                lower.extend(DIRECTIONS);
            }
            lower.extend(["Line and Paragraph Spacing", "Shading", "Borders"]);
            [vec!["Bullets", "Numbering", "Multilevel List", "Decrease Indent", "Increase Indent", "Sort", "Show/Hide ¶"], lower]
        };
        let mut original_sizes = std::collections::HashMap::new();
        for (width, rtl, collapsed) in [(1440.0, false, false), (700.0, false, true), (1440.0, true, false), (700.0, true, true)] {
            let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
            app.ui.language = "en".into();
            let mut h = crate::test_harness::builder().with_size(vec2(width, 900.0)).build_ui_state(
                move |ui, app: &mut WordApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    // Keep names in English: this fixture tests the layout direction, not translations.
                    ctx.global_style_mut(|style| style.right_to_left = rtl);
                    let direction = if rtl { craft::i18n::Direction::Rtl } else { craft::i18n::Direction::Ltr };
                    craft::ui::runtime::env::with_env(ui, |overrides| overrides.direction = Some(direction), |ui| app.ui(ui));
                    ctx.global_style_mut(|style| style.right_to_left = false);
                },
                app,
            );
            crate::test_harness::cjk_stand_in(&h.ctx);
            crate::test_harness::frames(&mut h, 6);
            if collapsed {
                assert!(h.query_all(By::new().role(Role::Button).label("Bullets")).next().is_none(), "narrow Paragraph starts collapsed");
                h.get_by_role_and_label(Role::Button, "Paragraph").click();
                crate::test_harness::frames(&mut h, 4);
            }
            let names = row_names(rtl);
            let bounds =
                names.each_ref().map(|names| names.iter().map(|name| h.get_by_role_and_label(Role::Button, name).rect()).collect::<Vec<_>>());
            let rows = bounds.each_ref().map(|rects| rects.iter().fold(egui::Rect::NOTHING, |all, rect| all.union(*rect)));
            assert!(
                (rows[0].center().x - rows[1].center().x).abs() <= 0.5,
                "width={width}, rtl={rtl}, collapsed={collapsed}: Paragraph row contents should share a centre: {rows:?}"
            );
            for (name, rect) in names.iter().flatten().zip(bounds.iter().flatten()) {
                let before = *original_sizes.entry(*name).or_insert(rect.size());
                assert!((rect.size() - before).length() <= 0.5, "a direction or group-level change resized {name}: {before:?} -> {:?}", rect.size());
            }
            for (names, rects) in names.iter().zip(&bounds) {
                for (name, rect) in names.iter().zip(rects) {
                    assert!(rect.width() >= 23.5 && rect.height() >= 23.5, "{name}: the 24-point command target shrank: {rect:?}");
                }
                for pair in rects.windows(2) {
                    assert!((pair[0].center().y - pair[1].center().y).abs() <= 0.5, "controls left their row: {pair:?}");
                    let (left, right) = if rtl { (pair[1], pair[0]) } else { (pair[0], pair[1]) };
                    assert!((left.right() - right.left()).abs() <= 0.5, "controls should remain adjacent, without overlaps or new gaps: {pair:?}");
                }
            }
            for name in ["Bullets", "Numbering", "Multilevel List", "Shading", "Borders"] {
                let whole = h.get_by_role_and_label(Role::Button, name).rect();
                let arrow = h.get_by_role_and_label(Role::Button, &format!("{name} options")).rect();
                assert!(whole.expand(0.5).contains_rect(arrow), "{name}'s menu target left the split button: {arrow:?}, {whole:?}");
            }
        }
    }

    /// The Paragraph group's text-direction buttons, in the order they show.
    const DIRECTIONS: [&str; 2] = ["Left-to-Right Text Direction", "Right-to-Left Text Direction"];

    /// An English window `width` points wide on `app`, with a right-to-left interface direction when `rtl`, settled.
    /// In a narrow window the collapsed Paragraph group is opened.
    fn paragraph_window(app: WordApp, width: f32, rtl: bool) -> egui_kittest::Harness<'static, WordApp> {
        paragraph_window_switching(app, width, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(rtl)))
    }

    /// [`paragraph_window`] with a right-to-left interface direction while `rtl` holds, which a test can switch.
    fn paragraph_window_switching(
        mut app: WordApp,
        width: f32,
        rtl: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> egui_kittest::Harness<'static, WordApp> {
        app.ui.language = "en".into();
        let mut h = crate::test_harness::builder().with_size(vec2(width, 900.0)).build_ui_state(
            move |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                let rtl = rtl.load(std::sync::atomic::Ordering::Relaxed);
                ctx.global_style_mut(|style| style.right_to_left = rtl);
                let direction = if rtl { craft::i18n::Direction::Rtl } else { craft::i18n::Direction::Ltr };
                craft::ui::runtime::env::with_env(ui, |overrides| overrides.direction = Some(direction), |ui| app.ui(ui));
                ctx.global_style_mut(|style| style.right_to_left = false);
            },
            app,
        );
        crate::test_harness::cjk_stand_in(&h.ctx);
        crate::test_harness::frames(&mut h, 6);
        if h.query_all(By::new().role(Role::Button).label("Bullets")).next().is_none() {
            h.get_by_role_and_label(Role::Button, "Paragraph").click();
            crate::test_harness::frames(&mut h, 4);
        }
        h
    }

    /// Which of the text-direction buttons show.
    fn directions_shown(h: &egui_kittest::Harness<'static, WordApp>) -> [bool; 2] {
        DIRECTIONS.map(|name| h.query_all(By::new().role(Role::Button).label(name)).next().is_some())
    }

    /// Without right-to-left in use, Home › Paragraph shows no text-direction buttons (Word shows them only with a
    /// right-to-left language enabled), so its two rows hold matching controls, in the ribbon and in the collapsed
    /// group's popover: they differ only by the lower row's Line and Paragraph Spacing, a menu button, against the upper
    /// row's third split button, and share a centre.
    #[test]
    fn a_left_to_right_session_shows_no_direction_buttons_and_matching_paragraph_rows() {
        const ROWS: [&[&str]; 2] = [
            &["Bullets", "Numbering", "Multilevel List", "Decrease Indent", "Increase Indent", "Sort", "Show/Hide ¶"],
            &["Align Left", "Center", "Align Right", "Justify", "Line and Paragraph Spacing", "Shading", "Borders"],
        ];
        for width in [1440.0, 700.0] {
            let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
            let h = paragraph_window(app, width, false);
            assert_eq!(directions_shown(&h), [false, false], "width={width}: a left-to-right session shows no text-direction buttons");
            let rect = |name: &str| h.get_by_role_and_label(Role::Button, name).rect();
            let rows = ROWS.map(|names| names.iter().fold(egui::Rect::NOTHING, |all, name| all.union(rect(name))));
            let menu_over_split = rect("Line and Paragraph Spacing").width() - rect("Bullets").width();
            assert!(
                (rows[1].width() - rows[0].width() - menu_over_split).abs() <= 0.5 && (rows[0].center().x - rows[1].center().x).abs() <= 0.5,
                "width={width}: the Paragraph rows should differ only by a menu button against a split button ({menu_over_split} pt): {rows:?}"
            );
        }
    }

    /// Each sign of right-to-left use brings both buttons, after Justify and named as before, with the caret
    /// paragraph's direction selected: a right-to-left interface, the caret in a right-to-left paragraph (even one the
    /// document fact hasn't seen), right-to-left text elsewhere in the document, and a right-to-left default language.
    #[test]
    fn each_sign_of_right_to_left_use_shows_both_direction_buttons() {
        let with_text = |text: &str| {
            let mut session = Session::new(wordcraft_doc::Document::new());
            session.run("document.setText", &json!({"text": text})).unwrap();
            session.run("caret.docStart", &json!({})).unwrap();
            session
        };
        // The document fact has looked and found nothing. The caret paragraph then turns right to left without a
        // command, so neither the revision nor its change counter moves and the fact still says no.
        let caret_only = {
            let mut session = with_text("Text");
            assert!(!wordcraft_engine::cmd::para::uses_rtl(&session));
            let at = session.sel.focus.clone();
            session.doc.para_mut(at.story, &at.path).unwrap().props.bidi = Some(true);
            assert!(!wordcraft_engine::cmd::para::uses_rtl(&session), "the document fact hasn't seen the change");
            session
        };
        let hebrew = {
            let mut session = with_text("Text");
            session.prefs.default_language = Some("he-IL".into());
            session
        };
        let signs = [
            ("a right-to-left interface", with_text("Text"), true, false),
            ("the caret in a right-to-left paragraph", caret_only, false, true),
            ("right-to-left text elsewhere", with_text("Hello\nسلام دنیا"), false, false),
            ("a right-to-left default language", hebrew, false, false),
        ];
        for (sign, session, interface_rtl, caret_rtl) in signs {
            let h = paragraph_window(WordApp::new(session, crate::Services::default()), 1440.0, interface_rtl);
            assert_eq!(directions_shown(&h), [true, true], "{sign}: both text-direction buttons show");
            if caret_rtl {
                assert!(!wordcraft_engine::cmd::para::uses_rtl(&h.state().session), "{sign}: the window's frames left the document fact saying no");
            }
            for (name, selected) in DIRECTIONS.into_iter().zip([!caret_rtl, caret_rtl]) {
                let on = h.get_by_role_and_label(Role::Button, name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
                assert_eq!(on, selected, "{sign}: {name} should be selected only for a paragraph in its direction");
            }
            let (justify, first) =
                (h.get_by_role_and_label(Role::Button, "Justify").rect(), h.get_by_role_and_label(Role::Button, DIRECTIONS[0]).rect());
            let gap = if interface_rtl { justify.left() - first.right() } else { first.left() - justify.right() };
            assert!(gap.abs() <= 0.5, "{sign}: the buttons follow Justify: {justify:?}, {first:?}");
        }
    }

    /// The direction commands still run while their buttons are hidden (the Paragraph dialog, Search and the customize
    /// dialogs reach them too). Turning a paragraph right to left brings the buttons, and they stay.
    #[test]
    fn direction_commands_run_while_their_buttons_are_hidden_and_bring_them() {
        let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
        let mut h = paragraph_window(app, 1440.0, false);
        let direction = |h: &egui_kittest::Harness<'static, WordApp>| {
            let session = &h.state().session;
            session.doc.para_at(&session.sel.focus).and_then(|p| p.props.bidi)
        };
        for (command, rtl, shown) in [("para.ltr", false, [false, false]), ("para.rtl", true, [true, true]), ("para.ltr", false, [true, true])] {
            h.state_mut().run(command, json!({})).unwrap();
            crate::test_harness::frames(&mut h, 2);
            assert_eq!(direction(&h), Some(rtl), "{command} ran");
            assert_eq!(directions_shown(&h), shown, "after {command}");
        }
    }

    /// The document fact is asked under every interface: right-to-left text typed and taken away again under a
    /// right-to-left interface keeps the buttons once the interface turns left to right.
    #[test]
    fn content_seen_under_a_right_to_left_interface_keeps_the_buttons_in_a_left_to_right_one() {
        let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
        let rtl = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut h = paragraph_window_switching(app, 1440.0, rtl.clone());
        for (command, args) in [("caret.docEnd", json!({})), ("text.insert", json!({"text": " سلام"})), ("edit.undo", json!({}))] {
            h.state_mut().run(command, args).unwrap();
            crate::test_harness::frames(&mut h, 2);
            assert_eq!(directions_shown(&h), [true, true], "a right-to-left interface shows the buttons, after {command}");
        }
        let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert!(!wordcraft_doc::bidi::has_rtl(&text), "the undo took the text away: {text:?}");
        rtl.store(false, std::sync::atomic::Ordering::Relaxed);
        crate::test_harness::frames(&mut h, 4);
        assert_eq!(directions_shown(&h), [true, true], "the buttons stay for the text the group saw");
    }

    /// #7317: focusing a real ribbon control (`Bold` -> `Tab`) via keyboard shows its hint only
    /// after `tooltip::DELAY`, and hides it while a ribbon menu is open.
    #[test]
    fn keyboard_focus_shows_the_hint_after_a_delay_but_not_over_a_menu() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), crate::Services::default());
        app.ui.language = "en".into();
        app.run("ui.tab", json!({"tab": "Home"})).unwrap();
        let mut h = crate::test_harness::builder().with_size(vec2(2560.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        crate::test_harness::cjk_stand_in(&h.ctx);
        crate::test_harness::frames(&mut h, 4);

        let tooltip_visible = |h: &egui_kittest::Harness<'static, WordApp>| h.query_all_by_label_contains("Home › Font").count() > 0;

        let bold = h.query_all(By::new().role(Role::Button).label("Bold")).next().expect("ribbon Bold button");
        bold.focus();
        h.app_frame();
        h.event(egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
        h.app_frame();
        assert!(!tooltip_visible(&h), "just focused: hint should not show before tooltip delay");

        let step_dt = f64::from(h.ctx.input(|i| i.predicted_dt));
        assert!(step_dt > 0.0, "harness step_dt must be positive, got {step_dt}");
        let delay_frames = (craft::ui::contract::tooltip::DELAY / step_dt).ceil() as usize + 3;
        for _ in 0..delay_frames {
            h.step();
        }
        assert!(tooltip_visible(&h), "focused ribbon control should show its hint after tooltip delay");

        let case_btn = h.query_all(By::new().role(Role::Button).label("Change Case")).next().expect("ribbon Change Case button");
        case_btn.click();
        crate::test_harness::frames(&mut h, 3);
        assert!(!tooltip_visible(&h), "hint must not remain visible over an open ribbon menu");
    }

    /// #9732: a MouseWheel event while the pointer is not over the box must not start a wheel run.
    #[test]
    fn wheel_outside_box_does_not_start_wheel_run() {
        use craft::ui::contract::{Bind, Show as _};

        #[derive(Default)]
        struct State {
            size: String,
            wheel_commits: Vec<bool>,
        }

        let entries: Vec<craft::ui::contract::Entry<String>> = Vec::new();
        let mut h = crate::test_harness::builder().with_size(vec2(320.0, 120.0)).build_ui_state(
            move |ui, state: &mut State| {
                let key = egui::Id::unique("test.wheelRun");
                let (edit, _, wc) = super::wheel_run_box(
                    ui,
                    key,
                    &state.size,
                    |ui, size| {
                        let out = craft::ui::pickers::ComboBox::new("Size".to_owned(), Bind::given(size.clone()), &entries).show(ui);
                        (out.edit, ())
                    },
                    |_| None,
                );
                if let Some(v) = edit.events.committed() {
                    state.size = v.clone();
                    state.wheel_commits.push(wc);
                }
            },
            State { size: "14".into(), wheel_commits: Vec::new() },
        );
        h.step();
        h.step();

        let node = h.get_by_role(Role::TextInput);
        let box_rect = node.rect();
        node.focus();
        h.step();
        h.step();

        // Type "1" first so the draft gesture is already active, then wheel outside the box in the
        // same pass as typing "7", then commit by clicking outside (no Enter).
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.step();
        h.step();
        h.event(egui::Event::Text("1".into()));
        h.step();
        let outside = egui::pos2(box_rect.max.x + 80.0, box_rect.max.y + 40.0);
        h.event(egui::Event::PointerMoved(outside));
        h.step();
        h.input_mut().events.extend([
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, -1.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
                source: egui::MouseWheelSource::Wheel,
            },
            egui::Event::Text("7".into()),
        ]);
        h.step();
        h.event(egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();
        h.step();
        assert_eq!(h.state().size, "17");
        assert_eq!(h.state().wheel_commits, vec![false], "wheel outside box must not start a wheel run");
    }
}
