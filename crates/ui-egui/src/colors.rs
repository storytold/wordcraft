//! Colour drop-downs and the Colors dialog (More Colors…, #606).
//!
//! Every colour drop-down (Font Color, Shading, Page Color, Shape Fill/Outline, pen colours, and
//! the colour fields inside dialogs) shows the theme colours, a Recent Colors row and a More
//! Colors… row. More Colors… opens the framework's tabbed [`ColorPickerDialog`]: a Standard tab
//! (a honeycomb of colours and a row of greys) and a Custom tab (the compact picker).
//!
//! What a pick does is a [`Target`]: run a command with the colour put into its params, or only
//! report it. The colour a command takes is any `RRGGBB`, so a custom colour needs nothing new
//! below the UI.

use craft::color_ui::ui::{ColorPickerDialog, ColorPickerDialogLayout, ColorPickerResult, ColorPickerTab};
use craft::keymap::CommandRef;
use craft::theme::Srgba;
use craft::ui::buttons::{SplitButton, SplitMenu};
use craft::ui::choice::{CellMarks, SwatchTable};
use craft::ui::contract::{BodyCx, Hover, NoValue, Props as _, Show as _, clicked};
use craft::ui::dialog::{DialogId, DialogResult};
use craft::ui::menu::{MenuItem, MenuItemOutput};
use craft::ui::primitives::{Glyph, IconMark, IconSpec, StrokeWidth};
use craft::ui::runtime::env::Label;
use craft::ui::style::{DataColor, UiTokens};
use egui::{Color32, Painter, Rect, Stroke, StrokeKind, Ui, vec2};
use serde_json::{Value, json};
use wordcraft_doc::Rgb;

use crate::WordApp;
use crate::dialogs::host::{DialogHooks, Settle};

/// How many colours Recent Colors keeps.
pub const RECENT_MAX: usize = 10;

/// The dialog key More Colors… opens its dialog under, and the key of its entry in
/// `WordApp::more_colors`. One More Colors dialog is open at a time, so one key serves every
/// drop-down.
const MORE_KEY: &str = "wordcraft.moreColors";

/// Cells to a row of the theme colours.
const THEME_PER_ROW: usize = 10;

/// Word's Standard Colors row: the ten preset colours, in Word's order (#9231).
pub const STANDARD_COLORS: [Rgb; 10] = [
    Rgb(0xC0, 0x00, 0x00), // Dark Red
    Rgb(0xFF, 0x00, 0x00), // Red
    Rgb(0xFF, 0xC0, 0x00), // Orange
    Rgb(0xFF, 0xFF, 0x00), // Yellow
    Rgb(0x92, 0xD0, 0x50), // Light Green
    Rgb(0x00, 0xB0, 0x50), // Green
    Rgb(0x00, 0xB0, 0xF0), // Light Blue
    Rgb(0x00, 0x70, 0xC0), // Blue
    Rgb(0x00, 0x20, 0x60), // Dark Blue
    Rgb(0x70, 0x30, 0xA0), // Purple
];

/// Rings of the Standard tab's honeycomb around its white centre.
const HONEYCOMB_RINGS: i32 = 6;

// ---------------------------------------------------------------------------------------------
// Pure helpers

/// A colour typed by a person: `RRGGBB`, `#RRGGBB`, `#RGB`, `0xRRGGBB`, `rgb(r, g, b)` or three
/// numbers 0–255 separated by commas or spaces. Anything else is `None`.
pub fn parse(s: &str) -> Option<Rgb> {
    let s = s.trim();
    let hex = s.trim_start_matches('#');
    let hex = hex.strip_prefix("0x").or_else(|| hex.strip_prefix("0X")).unwrap_or(hex);
    if hex.len() == 6 {
        if let Some(c) = Rgb::parse(hex) {
            return Some(c);
        }
    } else if hex.len() == 3 && hex.is_ascii() {
        let d = |i: usize| hex.get(i..i + 1).and_then(|h| u8::from_str_radix(h, 16).ok()).map(|v| v * 17);
        if let (Some(r), Some(g), Some(b)) = (d(0), d(1), d(2)) {
            return Some(Rgb(r, g, b));
        }
    }
    let lower = s.to_ascii_lowercase();
    let inner = lower.strip_prefix("rgb").map(|r| r.trim().trim_start_matches('(').trim_end_matches(')')).unwrap_or(&lower);
    let parts: Vec<&str> = inner.split(|c: char| c == ',' || c.is_whitespace()).filter(|p| !p.is_empty()).collect();
    if parts.len() != 3 {
        return None;
    }
    let n = |i: usize| parts.get(i).and_then(|p| p.parse::<u8>().ok());
    Some(Rgb(n(0)?, n(1)?, n(2)?))
}

/// Puts `hex` first in a Recent Colors list (no repeats, at most [`RECENT_MAX`]). Junk is ignored.
pub fn push_recent(list: &mut Vec<String>, hex: &str) {
    let Some(c) = parse(hex) else { return };
    let hex = c.hex();
    list.retain(|h| parse(h).map(Rgb::hex).as_deref() != Some(hex.as_str()));
    list.insert(0, hex);
    list.truncate(RECENT_MAX);
}

/// The Recent Colors to show from a saved list: valid colours only, no repeats, at most
/// [`RECENT_MAX`].
pub fn recent(list: &[String]) -> Vec<Rgb> {
    let mut out: Vec<Rgb> = Vec::new();
    for c in list.iter().filter_map(|h| parse(h)) {
        if !out.contains(&c) {
            out.push(c);
        }
        if out.len() >= RECENT_MAX {
            break;
        }
    }
    out
}

/// The framework colour of a document colour.
fn srgba(c: Rgb) -> Srgba {
    Srgba::rgb(f32::from(c.0) / 255.0, f32::from(c.1) / 255.0, f32::from(c.2) / 255.0)
}

/// The document colour nearest a framework colour.
fn rgb_of(c: Srgba) -> Rgb {
    let q = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    let [r, g, b] = c.to_rgb_array();
    Rgb(q(r), q(g), q(b))
}

fn color32(c: Rgb) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

/// The Standard tab's honeycomb: axial cell coordinates `(q, r)` and their colours, rows top first
/// and each row from its start (`r` outer, `q` inner), so a row has 7, 8, … 13, … 8, 7 cells. The
/// centre is white; going out, colours get more saturated and then darker; the hue follows the angle.
fn honeycomb() -> Vec<(i32, i32, Rgb)> {
    let n = HONEYCOMB_RINGS;
    let mut cells = Vec::new();
    for r in -n..=n {
        for q in -n..=n {
            let d = q.abs().max(r.abs()).max((q + r).abs());
            if d > n {
                continue;
            }
            let (x, y) = cell_xy(q, r);
            let hue = (-y).atan2(x).to_degrees().rem_euclid(360.0) / 360.0;
            let t = d as f32 / n as f32;
            let [cr, cg, cb] = craft::color::hsl_to_rgb(hue, 1.0, 1.0 - 0.75 * t);
            cells.push((q, r, rgb_of(Srgba::rgb(cr, cg, cb))));
        }
    }
    cells
}

/// The greys under the honeycomb, white to black.
fn greys() -> Vec<Rgb> {
    (0..=14u32)
        .map(|i| {
            let v = (255 - (i * 255 / 14).min(255)) as u8;
            Rgb(v, v, v)
        })
        .collect()
}

/// A cell's centre in units of the cell radius (pointy-top hexagons); the hue angle comes from it.
fn cell_xy(q: i32, r: i32) -> (f32, f32) {
    (3f32.sqrt() * (q as f32 + r as f32 / 2.0), 1.5 * r as f32)
}

/// The Standard tab's cells and greys, each named by its `#RRGGBB` text.
fn standard_cells() -> (Vec<(Label, Srgba)>, Vec<(Label, Srgba)>) {
    let named = |c: Rgb| (Label::from(format!("#{}", c.hex())), srgba(c));
    (honeycomb().into_iter().map(|(_, _, c)| named(c)).collect(), greys().into_iter().map(named).collect())
}

// ---------------------------------------------------------------------------------------------
// Targets

/// What a menu remembers as the split button's colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remember {
    /// Nothing.
    Nothing,
    /// The font colour.
    FontColor,
    /// The shading colour.
    Shading,
}

/// Where a picked colour goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Run `cmd` with the colour (`RRGGBB`) put into `params` at the JSON pointer `at`.
    Run {
        /// The command id.
        cmd: String,
        /// The command's params, with a slot for the colour.
        params: Value,
        /// The JSON pointer of the colour's slot in `params`.
        at: String,
        /// What the pick is remembered as.
        remember: Remember,
    },
    /// Run nothing: the pick is only reported in [`ColorPick::picked`].
    Pick,
}

impl Target {
    /// `cmd` with params `{"color": RRGGBB}`.
    pub fn cmd(cmd: &str) -> Target {
        Target::Run { cmd: cmd.into(), params: json!({"color": null}), at: "/color".into(), remember: Remember::Nothing }
    }

    /// `cmd` with the colour at the JSON pointer `at` inside `params`.
    pub fn at(cmd: &str, params: Value, at: &str) -> Target {
        Target::Run { cmd: cmd.into(), params, at: at.into(), remember: Remember::Nothing }
    }

    /// The same target remembering its picks as `r`.
    pub fn remember(self, r: Remember) -> Target {
        match self {
            Target::Run { cmd, params, at, .. } => Target::Run { cmd, params, at, remember: r },
            t => t,
        }
    }

    /// The command and params a pick of `hex` runs (`None` for a target that runs nothing).
    pub fn command(&self, hex: &str) -> Option<(String, Value)> {
        let Target::Run { cmd, params, at, .. } = self else { return None };
        let mut p = params.clone();
        match p.pointer_mut(at) {
            Some(slot) => *slot = json!(hex),
            None => p["color"] = json!(hex),
        }
        Some((cmd.clone(), p))
    }

    /// The command id the target runs.
    fn cmd_id(&self) -> Option<&str> {
        match self {
            Target::Run { cmd, .. } => Some(cmd),
            Target::Pick => None,
        }
    }
}

/// Apply a picked colour to its target.
pub fn apply(app: &mut WordApp, target: &Target, hex: &str) {
    match target {
        Target::Run { remember, .. } => {
            match remember {
                Remember::FontColor => app.canvas.last_font_color = hex.to_string(),
                Remember::Shading => app.canvas.last_shading = hex.to_string(),
                Remember::Nothing => {}
            }
            if let Some((cmd, p)) = target.command(hex) {
                let _ = app.run(&cmd, p);
            }
        }
        Target::Pick => {}
    }
}

/// The colour every item has, `None` for no items, no colour, or items that differ.
fn agree(mut colors: impl Iterator<Item = Option<Rgb>>) -> Option<Rgb> {
    let first = colors.next()??;
    colors.all(|c| c == Some(first)).then_some(first)
}

/// The shading the given cells share; cells a ragged table lacks are skipped, not read as unshaded.
fn cell_shading(table: &wordcraft_doc::Table, cells: impl IntoIterator<Item = (usize, usize)>) -> Option<Rgb> {
    agree(cells.into_iter().filter_map(|(r, c)| table.rows.get(r)?.cells.get(c).map(|cell| cell.props.shading)))
}

/// The colour a target has now (the dialog's Current swatch).
///
/// Returns the colour already stored in `params` at the JSON pointer `at` first (used for targets
/// such as gradient stops, so a non-null colour at `at` overrides reading the document). Otherwise
/// reads from what its command changes: `para.shading` reads the selected text's shading when the
/// selection is text within one paragraph, else in a table the selected cells', else the paragraphs';
/// `shape.effects` reads shapes only.
/// `None` when it has none, is Automatic, differs across the selection, or cannot be read (a
/// picture's icon colour is not stored).
fn current_of(app: &mut WordApp, target: &Target) -> Option<Rgb> {
    use wordcraft_doc::InlineObject;
    let Target::Run { cmd, params, at, .. } = target else { return None };
    if let Some(c) = params.pointer(at).and_then(Value::as_str).and_then(parse) {
        return Some(c);
    }
    let s = &app.session;
    let shapes = |o: &InlineObject| matches!(o, InlineObject::Shape { .. }) || o.is_canvas();
    let objects = || wordcraft_engine::cmd::objects::target_objects(s, shapes).into_iter().map(|(_, o)| o);
    match cmd.as_str() {
        "format.color" | "format.underlineColor" => {
            let st = wordcraft_engine::cmd::format::cached_state(s);
            let key = if cmd == "format.color" { "color" } else { "underlineColor" };
            st.get(key).and_then(Value::as_str).and_then(parse)
        }
        // The command shades the selected text, not its paragraph, when the selection is text within one.
        "para.shading" if wordcraft_engine::cmd::para::shades_text(s) => {
            wordcraft_engine::cmd::format::cached_state(s).get("shading").and_then(Value::as_str).and_then(parse)
        }
        // In a table the command shades the selected cells (#7873), unless told to shade the paragraphs.
        "para.shading" if params.get("paragraph").and_then(Value::as_bool) != Some(true) && wordcraft_engine::cmd::para::shades_cells(s) => {
            let (tp, _, _) = s.sel.focus.path.cell()?;
            let table = s.doc.table(s.sel.focus.story, &tp)?;
            cell_shading(table, wordcraft_engine::cmd::table::selected_cells(s))
        }
        "para.shading" => agree(
            wordcraft_engine::cmd::selected_paths(s)
                .iter()
                .map(|path| s.doc.para(s.sel.focus.story, path).and_then(|p| s.doc.styles.resolve_para(&p.props).shading)),
        ),
        "table.shading" => {
            let (tp, _, _) = s.sel.focus.path.cell()?;
            let table = s.doc.table(s.sel.focus.story, &tp)?;
            cell_shading(table, wordcraft_engine::cmd::table::selected_cells(s))
        }
        "design.pageColor" => s.doc.settings.page_color,
        "shape.fill" => agree(objects().map(|o| {
            let fill = match &o {
                InlineObject::Shape { fill, .. } => fill.as_ref(),
                o => o.canvas_style().and_then(|c| c.fill.as_ref()),
            };
            match fill {
                Some(wordcraft_doc::fill::Fill::Solid { color, .. }) => Some(*color),
                _ => None,
            }
        })),
        "shape.outline" => agree(objects().map(|o| match &o {
            InlineObject::Shape { stroke, .. } => *stroke,
            o => o.canvas_style().and_then(|c| c.stroke),
        })),
        // A picture's border lives in the session's picture look, not in the document (#9231).
        "picture.border" => wordcraft_engine::cmd::objects::selected_border_color(s),
        // Glow is applied to shapes only, so a canvas in the selection is not read.
        "shape.effects" => agree(objects().filter(|o| matches!(o, InlineObject::Shape { .. })).map(|o| match &o {
            InlineObject::Shape { effects, .. } => effects.glow.as_ref().map(|g| g.color),
            _ => None,
        })),
        _ => None,
    }
}

/// Whether the selection's font colour is uniformly Automatic.
fn current_is_auto(app: &WordApp) -> bool {
    wordcraft_engine::cmd::format::state(&app.session).get("color").and_then(Value::as_str) == Some("auto")
}

/// The colour a split button's main part applies: what its target remembers, else what is in effect.
fn remembered(app: &mut WordApp, target: &Target) -> Option<Rgb> {
    match target {
        Target::Run { remember: Remember::FontColor, .. } => parse(&app.canvas.last_font_color),
        Target::Run { remember: Remember::Shading, .. } => parse(&app.canvas.last_shading),
        _ => current_of(app, target),
    }
}

// ---------------------------------------------------------------------------------------------
// The palette

/// The colours a palette offers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Palette {
    /// The theme colours, in the document's order.
    pub theme: Vec<Rgb>,
    /// Recent Colors, newest first.
    pub recent: Vec<Rgb>,
}

impl Palette {
    /// The document's theme colours and the app's Recent Colors.
    pub fn of(app: &WordApp) -> Palette {
        Palette { theme: app.session.doc.settings.theme_colors.clone(), recent: recent(&app.ui.recent_colors) }
    }
}

/// What a drop-down reports for the pass.
pub struct ColorPick {
    /// The drop-down's response.
    pub response: egui::Response,
    /// The colour picked in this pass.
    pub picked: Option<Rgb>,
    /// What the pointer over a swatch or menu choice did to the live preview: `Some(c)` for a
    /// palette colour, `None` for Automatic / No Color, and `Ended` when the pointer leaves.
    pub preview: craft::behavior::Preview<Option<Rgb>>,
    /// The main part's stay of a split button; `Hover::default()` for a body without one.
    pub hover: Hover,
}

/// One swatch table's picks: a click's colour and the pass's preview.
fn swatch_table(
    ui: &mut Ui,
    name: &str,
    colors: &[Rgb],
    per_row: usize,
    current: Option<Rgb>,
) -> (Option<Rgb>, craft::behavior::Preview<Rgb>, egui::Response) {
    use craft::behavior::Preview;
    let swatches: Vec<(Label, Srgba)> = colors.iter().map(|c| (Label::from(format!("#{}", c.hex())), srgba(*c))).collect();
    let out = SwatchTable::new(name.to_string(), &swatches)
        .per_row(per_row)
        .tips(true)
        .marks(|i: &usize| CellMarks::default().edge(colors.get(*i).copied() == current && current.is_some()))
        .show_all(ui);
    let picked = out.selected.and_then(|i| colors.get(i).copied());
    let preview = match out.preview {
        Preview::Shows(i) => colors.get(i).map_or(Preview::Unchanged, |c| Preview::Shows(*c)),
        Preview::Ended => Preview::Ended,
        _ => Preview::Unchanged,
    };
    (picked, preview, out.response)
}

/// Two previews of one pass: a start wins over an end, as the pointer moving from one control to
/// the next ends one and starts the other.
fn merge_preview<T>(a: craft::behavior::Preview<T>, b: craft::behavior::Preview<T>) -> craft::behavior::Preview<T> {
    use craft::behavior::Preview;
    match (a, b) {
        (Preview::Shows(c), _) | (_, Preview::Shows(c)) => Preview::Shows(c),
        (Preview::Ended, _) | (_, Preview::Ended) => Preview::Ended,
        _ => Preview::Unchanged,
    }
}

/// Tracks hover preview transitions for a single `MenuItem` inside a colour drop-down so hovering
/// it previews `None` and leaving or closing the drop-down ends the preview.
fn item_preview(ctx: &egui::Context, key: egui::Id, hovered: bool, open: bool) -> craft::behavior::Preview<Option<Rgb>> {
    use craft::behavior::Preview;
    let was = ctx.data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    if !open {
        if was {
            ctx.data_mut(|d| d.remove::<bool>(key));
            return Preview::Ended;
        }
        return Preview::Unchanged;
    }
    if hovered != was {
        ctx.data_mut(|d| d.insert_temp(key, hovered));
        if hovered { Preview::Shows(None) } else { Preview::Ended }
    } else {
        Preview::Unchanged
    }
}

/// The theme, standard and recent swatches of `palette`; the colour in effect carries the
/// selection mark. `standard` adds Word's Standard Colors row (#9231).
fn swatches(ui: &mut Ui, palette: &Palette, current: Option<Rgb>, standard: bool) -> (Option<Rgb>, craft::behavior::Preview<Rgb>) {
    let (mut picked, mut preview, _) = swatch_table(ui, "Theme Colors", &palette.theme, THEME_PER_ROW, current);
    if standard {
        // The row's name is what a screen reader announces, so it is translated like the rows
        // around it (#9231).
        let (p, v, _) = swatch_table(ui, crate::tl!("Standard Colors"), &STANDARD_COLORS, THEME_PER_ROW, current);
        picked = picked.or(p);
        preview = merge_preview(preview, v);
    }
    if !palette.recent.is_empty() {
        let (p, v, _) = swatch_table(ui, "Recent Colors", &palette.recent, RECENT_MAX, current);
        picked = picked.or(p);
        preview = merge_preview(preview, v);
    }
    (picked, preview)
}

/// The More Colors… row.
fn more_row(ui: &mut Ui) -> MenuItemOutput {
    MenuItem::new(tl!("More Colors…").to_string()).show(ui)
}

/// The drop-down's body: theme colours, Recent Colors and More Colors…. A pick runs `target` and
/// is remembered in Recent Colors; More Colors… opens the Colors dialog for `target`. The
/// returned `response` is the More Colors… row's. The body's owner closes the drop-down when
/// `picked` is set or the response is clicked (`BodyCx::request_close`).
pub fn palette(ui: &mut Ui, app: &mut WordApp, target: Target) -> ColorPick {
    palette_body(ui, app, target, false)
}

/// The palette with Word's Standard Colors row between the theme colours and Recent Colors
/// (#9231).
pub fn palette_with_standard(ui: &mut Ui, app: &mut WordApp, target: Target) -> ColorPick {
    palette_body(ui, app, target, true)
}

/// The drop-down's body, with Word's Standard Colors row when `standard` is set.
fn palette_body(ui: &mut Ui, app: &mut WordApp, target: Target, standard: bool) -> ColorPick {
    let current = current_of(app, &target);
    let theme = Palette::of(app);
    let (picked, preview) = swatches(ui, &theme, current, standard);
    let more = more_row(ui);
    if let Some(c) = picked {
        apply(app, &target, &c.hex());
    }
    if more.ran {
        open_for(app, &target, current, ColorPickerTab::Standard);
    }
    ColorPick { response: more.response, picked, preview: preview.map(Some), hover: Hover::default() }
}

/// A command colour drop-down's body: [`palette`]; the caller closes the drop-down.
pub fn menu(ui: &mut Ui, app: &mut WordApp, target: Target) -> ColorPick {
    palette(ui, app, target)
}

/// Closes the drop-down through its body after a pick or More Colors….
pub(crate) fn close_after(pick: &ColorPick, cx: &mut BodyCx<'_>) {
    if pick.picked.is_some() || clicked(&pick.response) {
        cx.request_close();
    }
}

// ---------------------------------------------------------------------------------------------
// Split buttons

/// What a split button's menu holds above the palette.
enum Above {
    /// The palette alone.
    Nothing,
    /// An Automatic row that runs `format.color {color: "auto"}`.
    Automatic,
    /// A No Color row that runs the target's own command with `{"color": null}`; it leaves the
    /// remembered colour alone.
    NoColor,
}

/// A split button whose main part runs `main` and whose arrow opens `body`.
/// `body` returns its `ColorPick` and whether its `Automatic` / `No Color` item is hovered.
fn split_with(
    ui: &mut Ui,
    app: &mut WordApp,
    label: Label,
    icon: IconSpec<'static>,
    main: CommandRef,
    selected: bool,
    mut body: impl FnMut(&mut Ui, &mut WordApp, &mut BodyCx<'_>) -> (ColorPick, bool),
) -> ColorPick {
    let mut inner: Option<(Option<Rgb>, craft::behavior::Preview<Option<Rgb>>, bool)> = None;
    // The arrow is its own button, named "<label> options" so it is told from the main part (#3172).
    let arrow_name = crate::i18n::fmt(tl!("{name} options"), &[("name", label.as_str())]);
    let out = SplitButton::<NoValue>::command(
        main,
        SplitMenu::Body(Box::new(|ui: &mut Ui, cx: &mut BodyCx<'_>| {
            let (pick, empty_hovered) = body(ui, app, cx);
            inner = Some((pick.picked, pick.preview, empty_hovered));
        })),
    )
    .label(label)
    .arrow_label(arrow_name)
    .icon(icon)
    .selected(selected)
    .show(ui);
    let open = inner.is_some();
    let (picked, swatch_preview, empty_hovered) = inner.unwrap_or((None, craft::behavior::Preview::Unchanged, false));
    let empty_preview = item_preview(ui.ctx(), out.response.id.with("empty_hover"), empty_hovered, open);
    ColorPick { response: out.response, picked, preview: merge_preview(swatch_preview, empty_preview), hover: out.hover }
}

/// The split button of a colour `target`: the icon of its command with a bar of the remembered
/// colour, and the palette under the arrow.
fn color_split(ui: &mut Ui, app: &mut WordApp, label: Label, target: Target, above: Above) -> ColorPick {
    let cmd = target.cmd_id().unwrap_or_default().to_string();
    let colour = remembered(app, &target);
    let mut icon = crate::icons::for_command(&cmd);
    if let Some(c) = colour {
        icon = icon.with_mark(IconMark::bar(DataColor::new(color32(c))));
    }
    let main = match (&target, colour) {
        (Target::Run { .. }, Some(c)) => {
            let (id, params) = target.command(&c.hex()).unwrap_or_else(|| (cmd.clone(), json!({})));
            CommandRef::with_params(id, params)
        }
        _ => CommandRef::new(cmd.clone()),
    };
    split_with(ui, app, label, icon, main, false, |ui, app, cx| {
        let mut empty_hovered = false;
        match above {
            Above::Nothing => {}
            Above::Automatic => {
                let auto = CommandRef::with_params("format.color", json!({"color": "auto"}));
                let item = MenuItem::new(tl!("Automatic").to_string()).command(auto).check(current_is_auto(app)).show(ui);
                if item.ran {
                    cx.request_close();
                }
                empty_hovered = item.response.hovered() && !item.ran;
            }
            Above::NoColor => {
                let none = CommandRef::with_params(cmd.clone(), json!({"color": null}));
                let item = MenuItem::new(tl!("No Color").to_string()).command(none).show(ui);
                if item.ran {
                    cx.request_close();
                }
                empty_hovered = item.response.hovered() && !item.ran;
            }
        }
        let pick = menu(ui, app, target.clone());
        close_after(&pick, cx);
        (pick, empty_hovered)
    })
}

/// Font Color: Automatic, the palette and More Colors…; picks are remembered as the button's colour.
pub fn font_color_split(ui: &mut Ui, app: &mut WordApp, label: impl Into<Label>, target: Target) -> ColorPick {
    color_split(ui, app, label.into(), target, Above::Automatic)
}

/// Shading: its own No Color row, then the palette.
pub fn shading_split(ui: &mut Ui, app: &mut WordApp, label: impl Into<Label>, target: Target) -> ColorPick {
    color_split(ui, app, label.into(), target, Above::NoColor)
}

/// A fill or outline colour split button: the palette alone.
pub fn fill_split(ui: &mut Ui, app: &mut WordApp, label: impl Into<Label>, target: Target) -> ColorPick {
    color_split(ui, app, label.into(), target, Above::Nothing)
}

/// The split-button icon and colour bar for the remembered highlight choice. A remembered name
/// that is not a highlight shows as No Color.
pub(crate) fn highlight_button_appearance(name: &str) -> (&'static str, Option<Color32>, &'static str) {
    let highlight = wordcraft_doc::props::Highlight::from_ooxml(name);
    let icon = if highlight == wordcraft_doc::props::Highlight::None { "highlightNoColor" } else { "highlight" };
    (icon, highlight.rgb().map(color32), highlight.ooxml())
}

/// The highlight drop-down: the highlight colours five to a row, then No Color. A pick, No Color
/// too, becomes the split button's colour, as in Word: after No Color a click on the button
/// removes highlighting (#2105).
fn highlight_body(ui: &mut Ui, app: &mut WordApp, cx: &mut BodyCx<'_>) -> (ColorPick, bool) {
    use wordcraft_doc::props::Highlight;
    let in_effect = wordcraft_engine::cmd::format::uniform_highlight(&app.session);
    let shown: Vec<(&Highlight, Rgb)> = Highlight::ALL.iter().skip(1).filter_map(|h| h.rgb().map(|c| (h, c))).collect();
    let swatches: Vec<(Label, Srgba)> = shown.iter().map(|(h, c)| (Label::from(tl!(h.name()).to_string()), srgba(*c))).collect();
    let out = SwatchTable::new("Highlight Colors".to_string(), &swatches)
        .per_row(5)
        .tips(true)
        .marks(|i: &usize| CellMarks::default().edge(shown.get(*i).is_some_and(|(_, c)| in_effect == Some(Some(*c)))))
        .show_all(ui);
    let mut picked = None;
    // In highlighter mode the pen takes the colour picked (#6461); at a caret that is all a pick
    // does, so nothing is left to colour what is typed after the mode is off.
    let pen_only = app.canvas.highlighter.is_some() && app.session.sel.is_collapsed();
    if let Some((h, c)) = out.selected.and_then(|i| shown.get(i)) {
        app.canvas.last_highlight = h.ooxml().to_string();
        if app.canvas.highlighter.is_some() {
            app.canvas.highlighter = Some(h.ooxml().to_string());
        }
        if !pen_only {
            let _ = app.run("format.highlight", json!({"color": h.ooxml()}));
        }
        picked = Some(*c);
        cx.request_close();
    }
    let preview = match out.preview {
        craft::behavior::Preview::Shows(i) => {
            shown.get(i).map_or(craft::behavior::Preview::Unchanged, |(_, c)| craft::behavior::Preview::Shows(Some(*c)))
        }
        craft::behavior::Preview::Ended => craft::behavior::Preview::Ended,
        _ => craft::behavior::Preview::Unchanged,
    };
    let none = if pen_only {
        CommandRef::with_params("ui.highlighter", json!({"color": "none", "value": true}))
    } else {
        CommandRef::with_params("format.highlight", json!({"color": "none"}))
    };
    let no_color = MenuItem::new(tl!("No Color").to_string()).command(none).check(in_effect == Some(None)).show(ui);
    if no_color.ran {
        app.canvas.last_highlight = "none".into();
        if app.canvas.highlighter.is_some() {
            app.canvas.highlighter = Some("none".into());
        }
        cx.request_close();
    }
    let empty_hovered = no_color.response.hovered() && !no_color.ran;
    (ColorPick { response: out.response, picked, preview, hover: Hover::default() }, empty_hovered)
}

/// The highlight colour a name means, by the names `format.highlight` takes: OOXML (`cyan`), the
/// display name (`Turquoise`) or the variant (`BrightGreen`).
pub(crate) fn highlight_named(name: &str) -> Option<wordcraft_doc::props::Highlight> {
    let bare = |s: &str| s.replace(['-', ' ', '%'], "");
    wordcraft_doc::props::Highlight::ALL.iter().copied().find(|h| {
        h.ooxml().eq_ignore_ascii_case(name) || bare(h.name()).eq_ignore_ascii_case(&bare(name)) || format!("{h:?}").eq_ignore_ascii_case(name)
    })
}

fn highlight_split_with(ui: &mut Ui, app: &mut WordApp, label: Label, cmd: &str, selected: bool) -> ColorPick {
    let (icon_name, bar, ooxml) = highlight_button_appearance(&app.canvas.last_highlight);
    // PLAN: assumed `for_command("format.highlightNoColor")` names the No Color icon (ribbon-w13 icons).
    let mut icon = crate::icons::for_command(if icon_name == "highlightNoColor" { "format.highlightNoColor" } else { "format.highlight" });
    if let Some(c) = bar {
        icon = icon.with_mark(IconMark::bar(DataColor::new(c)));
    }
    let main = CommandRef::with_params(cmd, json!({"color": ooxml}));
    split_with(ui, app, label, icon, main, selected, highlight_body)
}

/// Text Highlight Color: the highlight grid under the arrow; the main part applies the remembered
/// highlight.
pub fn highlight_split(ui: &mut Ui, app: &mut WordApp, label: impl Into<Label>) -> ColorPick {
    highlight_split_with(ui, app, label.into(), "format.highlight", false)
}

/// Home › Text Highlight Color: with text selected the main part highlights it; with a caret it
/// turns highlighter mode on (`ui.highlighter`, #6461).
pub fn highlighter_split(ui: &mut Ui, app: &mut WordApp, label: impl Into<Label>) -> ColorPick {
    let on = app.canvas.highlighter.is_some();
    highlight_split_with(ui, app, label.into(), "ui.highlighter", on)
}

// ---------------------------------------------------------------------------------------------
// More Colors…

/// The Colors dialog: Standard honeycomb and greys, Custom compact picker. `current` is the colour
/// the target has now, `None` when it has none: Current then shows no colour (as in v0.19.1) and
/// Restore does nothing, while New starts on black. `key` comes back in the result.
pub fn more_colors(current: Option<Rgb>, key: String, tab: ColorPickerTab) -> ColorPickerDialog {
    let (cells, greys) = standard_cells();
    let dialog = ColorPickerDialog::new(key, tl!("Colors").to_string(), current.map_or(Srgba::rgb(0.0, 0.0, 0.0), srgba))
        .layout(ColorPickerDialogLayout::Tabbed)
        .standard(cells, greys)
        .tab(tab);
    if current.is_some() { dialog } else { dialog.no_current() }
}

/// Opens the Colors dialog for `target`, remembering where its answer goes.
pub(crate) fn open_for(app: &mut WordApp, target: &Target, current: Option<Rgb>, tab: ColorPickerTab) -> DialogId {
    app.more_colors.insert(MORE_KEY.to_string(), target.clone());
    crate::dialogs::host::open_with(app, None, more_colors(current, MORE_KEY.to_string(), tab), DialogHooks { prepare: None, settle: settle_more })
}

/// The `ui.dialog colors` route: the font colour's More Colors…; `params.tab` is `standard` or
/// `custom`. `None` for any other dialog name.
pub fn open(app: &mut WordApp, name: &str, params: &Value) -> Option<DialogId> {
    if name != "colors" {
        return None;
    }
    let target = Target::cmd("format.color").remember(Remember::FontColor);
    let current = current_of(app, &target);
    let tab = if params.get("tab").and_then(Value::as_str) == Some("custom") { ColorPickerTab::Custom } else { ColorPickerTab::Standard };
    Some(open_for(app, &target, current, tab))
}

/// The settle hook of a More Colors dialog: `Done` once it took the finished result.
fn settle_more(app: &mut WordApp, ctx: &egui::Context, id: DialogId) -> Settle {
    match app.dialog_host.take_by_id::<ColorPickerDialog>(id) {
        Some(DialogResult::Ok(result)) => {
            picked(app, ctx, result);
            Settle::Done
        }
        Some(DialogResult::Cancel) => {
            app.more_colors.remove(MORE_KEY);
            Settle::Done
        }
        Some(_) | None => Settle::Keep,
    }
}

/// OK: the colour joins Recent Colors and goes to the target the dialog was opened for. A key
/// with no entry in `WordApp::more_colors` is not ours (a dialog field answers through its form)
/// and does nothing.
pub fn picked(app: &mut WordApp, ctx: &egui::Context, result: ColorPickerResult) {
    let Some(target) = app.more_colors.remove(&result.key) else { return };
    let hex = rgb_of(result.picked.color).hex();
    push_recent(&mut app.ui.recent_colors, &hex);
    apply(app, &target, &hex);
    if matches!(target, Target::Run { .. }) && app.dialog_host.is_empty() {
        app.canvas.focus_page(ctx);
    }
}

// ---------------------------------------------------------------------------------------------
// Dialog colour fields

/// What a colour field's empty choice is.
#[derive(Clone, Debug)]
pub enum ColorFieldEmpty {
    /// "No Color": the field holds the empty string.
    NoColor,
    /// An automatic choice: `value` is what the field holds, `face` what its swatch shows.
    Automatic {
        /// The row's label.
        label: Label,
        /// What the field holds for it.
        value: &'static str,
        /// What its swatch shows.
        face: AutoFace,
    },
}

/// The face of an Automatic choice's swatch.
#[derive(Clone, Debug)]
pub enum AutoFace {
    /// One colour.
    One(Srgba),
    /// Several colours, side by side (By author).
    Several(Vec<Srgba>),
}

/// The swatch of a choice of several colours (By author): the colours side by side in equal shares, framed as a one-colour
/// swatch is.
#[derive(craft::ui::contract::MemoProps)]
struct SwatchShares(Vec<Srgba>);

impl Glyph for SwatchShares {
    fn paint(&self, painter: &Painter, tokens: &UiTokens, rect: Rect, color: Color32, _mirrored: bool) {
        let width = rect.width() / self.0.len().max(1) as f32;
        for (at, share) in self.0.iter().enumerate() {
            let part = Rect::from_min_size(rect.min + vec2(width * at as f32, 0.0), vec2(width, rect.height()));
            painter.rect_filled(part, 0.0, color32(rgb_of(*share)));
        }
        let stroke = Stroke::new(StrokeWidth::Thin.points(tokens, painter.pixels_per_point()), color);
        painter.rect_stroke(rect, 0.0, stroke, StrokeKind::Inside);
    }
}

/// What a colour field did in a pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorFieldResponse {
    /// The value changed.
    pub changed: bool,
    /// More Colors… was chosen: the owner opens [`more_colors`] and puts the answer in the value.
    pub more_colors: bool,
}

/// The one colour field of dialogs and panes: a swatch and drop-down holding the empty choice, the
/// palette and More Colors…. `value` is hex, or the empty choice's value.
pub fn color_field(ui: &mut Ui, label: &Label, value: &mut String, empty: &ColorFieldEmpty, palette: &Palette) -> ColorFieldResponse {
    let mut resp = ColorFieldResponse::default();
    let current = parse(value);
    let (shown, text) = match (current, empty) {
        (Some(c), _) => (Some(srgba(c)), Label::from(c.hex())),
        (None, ColorFieldEmpty::NoColor) => (None, Label::from(tl!("No Color").to_string())),
        // Two or more `AutoFace::Several` colours paint as `SwatchShares` (below); a single one paints as itself.
        (None, ColorFieldEmpty::Automatic { label, face, .. }) => (
            match face {
                AutoFace::One(c) => Some(*c),
                AutoFace::Several(v) => v.first().copied(),
            },
            label.clone(),
        ),
    };
    let shares = match (current, empty) {
        (None, ColorFieldEmpty::Automatic { face: AutoFace::Several(colors), .. }) if colors.len() > 1 => Some(SwatchShares(colors.clone())),
        _ => None,
    };
    let icon = match &shares {
        Some(shares) => IconSpec::glyph(shares),
        None => shown.map_or_else(IconSpec::empty_swatch, IconSpec::swatch),
    };
    let spoken_value = current.map_or_else(|| text.as_str().to_string(), |c| format!("#{}", c.hex()));
    let spoken = format!("{} {spoken_value}", label.as_str());
    let field = SplitButton::<NoValue>::body(text, |ui: &mut Ui, cx: &mut BodyCx<'_>| {
        let empty_label = match empty {
            ColorFieldEmpty::NoColor => Label::from(tl!("No Color").to_string()),
            ColorFieldEmpty::Automatic { label, .. } => label.clone(),
        };
        if MenuItem::new(empty_label).show(ui).ran {
            *value = match empty {
                ColorFieldEmpty::NoColor => String::new(),
                ColorFieldEmpty::Automatic { value, .. } => (*value).to_string(),
            };
            resp.changed = true;
            cx.request_close();
        }
        let (picked, _) = swatches(ui, palette, current, false);
        if let Some(c) = picked {
            *value = c.hex();
            resp.changed = true;
            cx.request_close();
        }
        if more_row(ui).ran {
            resp.more_colors = true;
            cx.request_close();
        }
    })
    .arrow_label(spoken.clone())
    .icon(icon)
    .show(ui);
    // The framework keeps the short visible value; both parts say the field and its value.
    ui.ctx().accesskit_node_builder(field.response.id, |node| node.set_label(spoken));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_engine::Session;

    #[test]
    fn parse_accepts_hex_short_hex_and_rgb_triples() {
        assert_eq!(parse("1A2B3C"), Some(Rgb(0x1A, 0x2B, 0x3C)));
        assert_eq!(parse("  #1a2b3c "), Some(Rgb(0x1A, 0x2B, 0x3C)));
        assert_eq!(parse("0xFF8800"), Some(Rgb(0xFF, 0x88, 0x00)));
        assert_eq!(parse("#f80"), Some(Rgb(0xFF, 0x88, 0x00)));
        assert_eq!(parse("rgb(12, 34, 56)"), Some(Rgb(12, 34, 56)));
        assert_eq!(parse("12 34 56"), Some(Rgb(12, 34, 56)));
        for junk in ["", "#", "#12345", "GGGGGG", "rgb(1,2)", "256,0,0", "-1,0,0", "ééé", "#ééé", "1,2,3,4", "\u{0}"] {
            assert_eq!(parse(junk), None, "{junk:?}");
        }
    }

    /// Assert that colour targets build the expected `format.color` or JSON-path command payload, and
    /// that a pick-only target has no command.
    #[test]
    fn targets_put_the_colour_where_the_command_wants_it() {
        assert_eq!(Target::cmd("format.color").command("1A2B3C"), Some(("format.color".into(), json!({"color": "1A2B3C"}))));
        let glow = Target::at("shape.effects", json!({"glow": {"color": null, "size": 8.0}}), "/glow/color");
        assert_eq!(glow.command("00FF00"), Some(("shape.effects".into(), json!({"glow": {"color": "00FF00", "size": 8.0}}))));
        assert_eq!(Target::Pick.command("00FF00"), None);
    }

    /// The Standard tab's cells are the generator's, in the order the framework honeycomb places
    /// them: 127 cells in rows of 7…13…7, white in the middle, every hue on the outer ring; the
    /// greys run white to black.
    #[test]
    fn honeycomb_is_white_in_the_middle_and_has_every_hue() {
        let cells = honeycomb();
        assert_eq!(cells.len(), 127);
        let rows: Vec<usize> = (-6..=6).map(|r| cells.iter().filter(|c| c.1 == r).count()).collect();
        assert_eq!(rows, [7, 8, 9, 10, 11, 12, 13, 12, 11, 10, 9, 8, 7]);
        assert!(cells.windows(2).all(|w| (w[0].1, w[0].0) < (w[1].1, w[1].0)), "rows top first, each from its start");
        let centre = cells.iter().find(|c| c.0 == 0 && c.1 == 0).map(|c| c.2);
        assert_eq!(centre, Some(Rgb(255, 255, 255)));
        let sector = |c: Rgb| {
            let (r, g, b) = (f32::from(c.0), f32::from(c.1), f32::from(c.2));
            let (max, min) = (r.max(g).max(b), r.min(g).min(b));
            let d = max - min;
            let hue = if d == 0.0 {
                0.0
            } else if max == r {
                ((g - b) / d).rem_euclid(6.0)
            } else if max == g {
                (b - r) / d + 2.0
            } else {
                (r - g) / d + 4.0
            };
            (hue.floor() as usize).min(5)
        };
        let mut seen = [false; 6];
        for (q, r, c) in &cells {
            if (*q).abs().max(r.abs()).max((q + r).abs()) == 6 {
                seen[sector(*c)] = true;
            }
        }
        assert_eq!(seen, [true; 6], "every hue sector appears on the outer ring");
        let greys = greys();
        assert_eq!(greys.len(), 15);
        assert_eq!(greys.first(), Some(&Rgb(255, 255, 255)));
        assert_eq!(greys.last(), Some(&Rgb(0, 0, 0)));
        assert!(greys.windows(2).all(|w| w[0].0 > w[1].0));
    }

    /// #606: More Colors… for the font colour opens the Colors dialog with the selection's colour
    /// as Current; OK applies the custom colour, remembers it on the split button and puts it
    /// first in Recent Colors.
    #[test]
    fn custom_font_color_applies_and_joins_recent_colors() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        let _ = app.run("document.setText", json!({"text": "Custom colour"}));
        let _ = app.run("select.all", json!({}));
        let _ = app.run("format.color", json!({"color": "112233"}));
        let id = open(&mut app, "colors", &json!({}));
        assert!(id.is_some(), "the Colors dialog opens");
        let dialog = app.dialog_host.get_mut::<ColorPickerDialog>().unwrap();
        assert_eq!(dialog.opening().map(|p| rgb_of(p.color)), Some(Rgb(0x11, 0x22, 0x33)));
        dialog.set_color(craft::color_ui::ui::PickedColor::rgb(srgba(Rgb(0x7A, 0x3E, 0xC8))));
        let ctx = egui::Context::default();
        assert!(app.dialog_host.confirm::<ColorPickerDialog>(&ctx));
        crate::dialogs::host::settle(&mut app, &ctx);
        let st = app.session.run("format.state", &json!({})).unwrap_or_default();
        assert_eq!(st.get("color"), Some(&json!("7A3EC8")));
        assert_eq!(app.canvas.last_font_color, "7A3EC8");
        assert_eq!(app.ui.recent_colors.first().map(String::as_str), Some("7A3EC8"));
        assert!(app.more_colors.is_empty(), "no entry outlives its dialog");
    }

    /// The Current swatch reads what the selection has, and says "no colour" where there is none or it
    /// differs (#7984).
    #[test]
    fn current_reads_the_selection_and_is_none_when_unset_or_mixed() {
        let c = |hex: u8| Rgb(hex, hex, hex);
        assert_eq!(agree([Some(c(1)), Some(c(1))].into_iter()), Some(c(1)), "all alike");
        assert_eq!(agree([Some(c(1)), Some(c(2))].into_iter()), None, "mixed");
        assert_eq!(agree([Some(c(1)), None].into_iter()), None, "one has none");
        assert_eq!(agree(std::iter::empty()), None, "nothing selected");

        // Set on the caret's paragraph directly: the commands lay the page out, which costs ~0.7 s.
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        let shading = Target::cmd("para.shading");
        assert_eq!(current_of(&mut app, &shading), None, "no shading yet");
        assert_eq!(current_of(&mut app, &Target::cmd("table.shading")), None, "no table, no colour");
        assert_eq!(current_of(&mut app, &Target::cmd("shape.fill")), None, "no shape selected");
        let at = app.session.sel.focus.clone();
        app.session.doc.para_mut(at.story, &at.path).unwrap().props.shading = Some(c(0xAA));
        assert_eq!(current_of(&mut app, &shading), Some(c(0xAA)), "a collapsed caret reads its paragraph");
    }

    /// Text selected inside a paragraph is what Shading changes, so Current must not report the
    /// paragraph's shading for it (#7984).
    #[test]
    fn partial_selection_reads_the_text_shading_not_the_paragraph() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("hello world")), crate::Services::default());
        let at = app.session.sel.focus.clone();
        app.session.doc.para_mut(at.story, &at.path).unwrap().props.shading = Some(Rgb(0xAA, 0xAA, 0xAA));
        let mut end = at.clone();
        end.off = 5;
        app.session.sel = wordcraft_engine::Selection { anchor: at, focus: end };
        let shading = Target::cmd("para.shading");
        assert_eq!(current_of(&mut app, &shading), None, "the text has no shading, whatever its paragraph has");
        let _ = app.session.run("format.shading", &json!({"color": "112233"}));
        assert_eq!(current_of(&mut app, &shading), Some(Rgb(0x11, 0x22, 0x33)), "the selected run's shading");
    }

    /// In a table cell Shading shades the cell, so Current reads the cell and not its paragraph (#7873).
    #[test]
    fn shading_in_a_table_cell_reads_the_cells_shading() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        app.session.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
        let shading = Target::cmd("para.shading");
        assert_eq!(current_of(&mut app, &shading), None, "no shading yet");
        app.session.run("para.shading", &json!({"color": "112233"})).unwrap();
        assert_eq!(current_of(&mut app, &shading), Some(Rgb(0x11, 0x22, 0x33)), "the caret's cell");
        assert_eq!(current_of(&mut app, &shading), current_of(&mut app, &Target::cmd("table.shading")), "as Table Design's Shading reads it");
    }

    /// A ragged table's missing cells do not blank Current when the real cells agree (#7984).
    #[test]
    fn table_shading_skips_missing_cells() {
        let mut t = wordcraft_doc::Table::new(2, 2, 100.0);
        t.rows[1].cells.pop();
        for cell in t.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
            cell.props.shading = Some(Rgb(1, 2, 3));
        }
        let all = [(0, 0), (0, 1), (1, 0), (1, 1)];
        assert_eq!(cell_shading(&t, all), Some(Rgb(1, 2, 3)), "the missing (1,1) is skipped");
        t.rows[0].cells[1].props.shading = None;
        assert_eq!(cell_shading(&t, all), None, "a real unshaded cell still blanks it");
    }

    /// A target with no colour opens with no Current colour, not black (#7984).
    #[test]
    fn no_current_colour_is_not_black() {
        assert!(more_colors(None, "k".into(), ColorPickerTab::Standard).has_no_current());
        assert!(!more_colors(Some(Rgb(0, 0, 0)), "k".into(), ColorPickerTab::Standard).has_no_current(), "a real black stays a current colour");
    }
}
