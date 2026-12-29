//! Paragraph dialogs: Tabs, Borders and Shading (#320), and Sort Paragraphs. Each ends by running commands
//! (`para.tabs`; `para.borders`, `para.shading`, `format.set`, `format.shading`, `table.borders`,
//! `table.shading`, `design.pageBorders`; `para.sort`) as one undo step, so agents get the same result without the
//! dialog.

use std::borrow::Cow;

use craft::behavior::{Mixed, SelectionChange, keyed};
use craft::color_ui::ui::ColorPickerTab;
use craft::pages::ui::table::{BorderEdges, EdgeKey, EdgeLook, EdgePicker, EdgeSize, SampleArea};
use craft::text::ui::DocUnit;
use craft::text::ui::ruler::{TabAlign as UiAlign, TabLeader as UiLeader, TabStop as UiStop};
use craft::text::ui::tabs_dialog::{MAX_STOPS, TabStopsDialog, TabStopsResult};
use craft::theme::Srgba;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{
    Bind, CollectionEvent, Entry, FieldLabelRole, FieldLayout, Props as _, Show as _, ShowCollection as _, ShowContainer as _, SideLabel,
};
use craft::ui::dialog::DialogId;
use craft::ui::display::Text;
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Label;
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use wordcraft_doc::props::{Border, BorderStyle, Borders, Rgb, TabAlign, TabLeader, TabStop};
use wordcraft_engine::Selection;
use wordcraft_engine::cmd::table::{self, BlockLines};

use super::host::{Asks, ChildAnswer, DialogHooks, Keyed, Settle, WordForm, captioned, open_form, open_with};
use crate::WordApp;
use crate::colors::{AutoFace, ColorFieldEmpty, Palette, color_field};
use crate::options::unit_kind;

/// The Tabs dialog as the dialog host holds it, under its dialog name.
pub(crate) type TabStopsHost = Keyed<TabStopsDialog>;

/// An interface string as a label.
pub(super) fn word(text: impl std::fmt::Display) -> Label {
    Label::from(text.to_string())
}

/// A colour as the framework's colour value.
pub(super) fn srgba(c: Rgb) -> Srgba {
    let unit = |v: u8| f32::from(v) / 255.0;
    Srgba { r: unit(c.0), g: unit(c.1), b: unit(c.2), a: 1.0 }
}

/// A colour row of a dialog form: the framework's colour field, and a request for the More Colors dialog when the
/// field asks for it. The answer comes back to the form's `answer` under `key`.
pub(super) fn color_row(
    ui: &mut Ui,
    key: &'static str,
    label: &Label,
    value: &mut String,
    empty: &ColorFieldEmpty,
    palette: &Palette,
    asks: &mut Vec<Asks>,
) {
    // In a Field, as the drop-downs are, so the label shows and the picker lines up with them. The label describes the
    // split button rather than naming it, so the button keeps the colour it speaks ("Color: By author").
    let more = Field::new(label.clone())
        .side(SideLabel::new().role(FieldLabelRole::Describes))
        .id_salt(key)
        .show(ui, |ui, _| color_field(ui, label, value, empty, palette).more_colors)
        .inner;
    if more == Some(true) {
        asks.push(Asks::Color { field: key, current: Rgb::parse(value), tab: ColorPickerTab::Standard });
    }
}

/// `color_row` with `label` drawn beside it as plain text. Not a `Field`: its label scope would rename the split button
/// "Color:" and drop the colour it speaks ("Color: Automatic").
fn captioned_color_row(
    ui: &mut Ui,
    key: &'static str,
    label: Label,
    value: &mut String,
    empty: &ColorFieldEmpty,
    palette: &Palette,
    asks: &mut Vec<Asks>,
) {
    Row::new().show(ui, |ui, _| {
        Text::new(label.clone()).show(ui);
        // The caption is drawn here, so the picker goes in bare, not in color_row's captioned Field.
        if color_field(ui, &label, value, empty, palette).more_colors {
            asks.push(Asks::Color { field: key, current: Rgb::parse(value), tab: ColorPickerTab::Standard });
        }
    });
}

/// A drop-down over `labels` under `label`, showing entry `current` (empty while it is `None`). The index of the entry
/// picked in this pass.
pub(super) fn pick(ui: &mut Ui, salt: &'static str, label: Label, labels: &[Label], current: Option<usize>, enabled: bool) -> Option<usize> {
    let entries: Vec<Entry<usize>> = labels.iter().enumerate().map(|(at, text)| Entry::new(at, text.clone())).collect();
    let shown = current.map_or(Mixed::Mixed, Mixed::Same);
    Field::new(label.clone())
        .id_salt(salt)
        .show(ui, |ui, _| Select::new(label.clone(), Bind::given(shown), &entries).enabled(enabled).show(ui).value().copied())
        .inner
        .flatten()
}

/// A radio group over `labels` under a caption `label`, entry `current` chosen. The index chosen in this pass, when it
/// is another one.
pub(super) fn radios(ui: &mut Ui, label: Label, labels: &[Label], current: usize) -> Option<usize> {
    captioned(ui, label.clone(), |_, ui| radio_set(ui, label.clone(), labels, current)).flatten()
}

/// `radios` with no caption: for a group inside a section that already carries its title.
pub(super) fn radios_in_section(ui: &mut Ui, label: Label, labels: &[Label], current: usize) -> Option<usize> {
    radio_set(ui, label, labels, current)
}

fn radio_set(ui: &mut Ui, label: Label, labels: &[Label], current: usize) -> Option<usize> {
    let mut at = current;
    RadioGroup::new(label, Bind::bound(&mut at)).show(ui, |ui, cx| {
        for (i, text) in labels.iter().enumerate() {
            cx.labelled(ui, i, text.clone(), SideLabel::new().layout(FieldLayout::After), Radio::new(i));
        }
    });
    (at != current).then_some(at)
}

/// Home › Sort's dialog: the order to sort the selected paragraphs in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct ParagraphSortForm {
    descending: bool,
    /// The selection that the dialog opened over; OK sorts no other.
    #[serde(skip)]
    selection: Selection,
    /// A stamp of the paragraphs selected then ([`text_stamp`]): the same positions can hold others after an edit.
    #[serde(skip)]
    text: u64,
}

/// A stamp of the text of the paragraphs that `para.sort` sorts, equal for equal text within one run: whole paragraphs,
/// also where the selection covers a part, but not a later one that it only ends at the start of.
fn text_stamp(app: &WordApp) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let (a, b) = app.session.sel.ordered();
    let end = b.path.last() + usize::from(b.off > 0 || b.path == a.path);
    let mut hasher = DefaultHasher::new();
    for block in app.session.doc.container(a.story, &a.path).into_iter().flatten().take(end).skip(a.path.last()) {
        block.as_para().map(|p| p.plain_text()).hash(&mut hasher);
    }
    hasher.finish()
}

impl WordForm for ParagraphSortForm {
    fn key(&self) -> &'static str {
        "paragraphSort"
    }

    fn title(&self) -> Label {
        word(tl!("Sort Paragraphs"))
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        let orders = [word(tl!("Ascending")), word(tl!("Descending"))];
        if let Some(at) = radios(ui, word(tl!("Order")), &orders, usize::from(self.descending)) {
            self.descending = at == 1;
        }
        true
    }

    /// The page takes no input behind the dialog, but an agent or Read Aloud can still move the selection, and an agent
    /// or another window on the document can edit the text under it.
    fn check(&self, app: &WordApp) -> Result<(), Label> {
        if self.selection == app.session.sel && self.text == text_stamp(app) {
            return Ok(());
        }
        Err(word(tl!("The selection changed while this dialog was open. Cancel, select the paragraphs and sort again.")))
    }

    fn keep_on_set(&mut self, before: &Self) {
        self.selection = before.selection.clone();
        self.text = before.text;
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("para.sort".to_string(), json!({"descending": self.descending}))]
    }
}

/// Opens the dialog `name` (`paragraphSort`, `tabs`, `borders`, `pageBorders`, `shading`) over the caret's paragraph.
/// `None` for another name, and while no paragraph holds the caret.
pub(crate) fn open(app: &mut WordApp, name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let tab = match name {
        "paragraphSort" => {
            let form = ParagraphSortForm { descending: false, selection: app.session.sel.clone(), text: text_stamp(app) };
            return Some(open_form(app, parent, form));
        }
        "tabs" => {
            let dialog = tabs_dialog(app)?;
            return Some(open_with(app, parent, dialog, DialogHooks { prepare: None, settle: settle_tabs }));
        }
        "borders" => 0,
        "pageBorders" => 1,
        "shading" => 2,
        _ => return None,
    };
    let form = BordersForm::read(app, tab)?;
    Some(open_form(app, parent, form))
}

/// The caret paragraph's stops, those a dialog can edit (finite, not the `Clear` marks, at most [`MAX_STOPS`]), and
/// the document's default interval, points.
fn caret_tabs(app: &WordApp) -> Option<(Vec<TabStop>, f32)> {
    let s = &app.session;
    let rp = s.doc.para_at(&s.sel.focus).map(|p| s.doc.styles.resolve_para(&p.props))?;
    let stops = rp.tabs.iter().copied().filter(|t| t.align != TabAlign::Clear && t.pos.is_finite()).take(MAX_STOPS).collect();
    Some((stops, s.doc.settings.default_tab))
}

/// The Tabs dialog over the caret paragraph's stops, its OK held until `para.tabs` has run. The alignment names
/// and the leader fills are the framework dialog's.
pub(crate) fn tabs_dialog(app: &WordApp) -> Option<TabStopsHost> {
    let (stops, default) = caret_tabs(app)?;
    let stops = stops.iter().map(|t| UiStop::new(t.pos, ui_align(t.align), ui_leader(t.leader))).collect();
    // Only pixel units read the resolution, and WordCraft never shows pixels.
    let unit = DocUnit::new(unit_kind(app.session.units()), 96.0);
    Some(Keyed::new("tabs", TabStopsDialog::new(stops, default).unit(unit).held_ok()))
}

fn ui_align(a: TabAlign) -> UiAlign {
    match a {
        TabAlign::Center => UiAlign::Center,
        TabAlign::Right => UiAlign::Right,
        TabAlign::Decimal => UiAlign::Decimal,
        TabAlign::Bar => UiAlign::Bar,
        TabAlign::Left | TabAlign::Clear => UiAlign::Left,
    }
}

fn ui_leader(l: TabLeader) -> UiLeader {
    match l {
        TabLeader::None => UiLeader::None,
        TabLeader::Dot => UiLeader::Dot,
        TabLeader::Hyphen => UiLeader::Hyphen,
        TabLeader::Underscore => UiLeader::Underscore,
        TabLeader::MiddleDot => UiLeader::MiddleDot,
    }
}

fn doc_align(a: UiAlign) -> TabAlign {
    match a {
        UiAlign::Center => TabAlign::Center,
        UiAlign::Right => TabAlign::Right,
        UiAlign::Decimal => TabAlign::Decimal,
        UiAlign::Bar => TabAlign::Bar,
        _ => TabAlign::Left,
    }
}

fn doc_leader(l: UiLeader) -> TabLeader {
    match l {
        UiLeader::Dot => TabLeader::Dot,
        UiLeader::Hyphen => TabLeader::Hyphen,
        UiLeader::Underscore => TabLeader::Underscore,
        UiLeader::MiddleDot => TabLeader::MiddleDot,
        _ => TabLeader::None,
    }
}

/// `para.tabs` parameters for what the Tabs dialog changed (`None` when nothing did). `basis` and `default_basis`
/// are the stops and the default interval the dialog opened with, points; the framework dialog keeps its result in
/// points whatever unit it shows.
pub(crate) fn tabs_params(basis: &[TabStop], default_basis: f32, result: &TabStopsResult) -> Option<Value> {
    let stops: Vec<TabStop> =
        result.stops.iter().map(|s| TabStop { pos: s.position, align: doc_align(s.align), leader: doc_leader(s.leader) }).collect();
    let mut v = Map::new();
    if stops.is_empty() && !basis.is_empty() {
        // Clear All removes the inherited stops too.
        v.insert("clearAll".into(), json!(true));
    } else {
        let set: Vec<&TabStop> = stops.iter().filter(|t| !basis.contains(t)).collect();
        if !set.is_empty() {
            v.insert("set".into(), json!(set));
        }
        if !result.cleared.is_empty() {
            v.insert("clear".into(), json!(result.cleared));
        }
    }
    if (result.default_interval - default_basis).abs() > 1e-4 {
        v.insert("default".into(), json!(result.default_interval));
    }
    (!v.is_empty()).then_some(Value::Object(v))
}

/// The settle hook of the Tabs dialog: runs a filed OK as `para.tabs`. The dialog closes when the command ran and
/// stays, showing the reason, when it failed. The hook always keeps itself: a refused OK files its next answer here,
/// and the host drops the hook once the dialog closed.
fn settle_tabs(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.get_mut_by_id::<TabStopsHost>(id).and_then(|host| host.inner_mut().take_ok()) else {
        return Settle::Keep;
    };
    let (basis, default_basis) = caret_tabs(app).unwrap_or_default();
    let ran = match tabs_params(&basis, default_basis, &result) {
        Some(params) => app.run("para.tabs", params).map(|_| ()),
        None => Ok(()),
    };
    if let Some(host) = app.dialog_host.get_mut_by_id::<TabStopsHost>(id) {
        host.inner_mut().answer_ok(ran.map_err(Label::from));
    }
    Settle::Keep
}

/// A border setting: the presets on the left of the Borders and Page Border tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Setting {
    #[default]
    None,
    Box,
    /// A box with heavier bottom and right lines.
    Shadow,
    /// A box with heavier top and left lines.
    ThreeD,
    /// Every line of a table or of a block of its cells, those between cells too.
    All,
    Custom,
}

/// Border lines as the dialog edits them: one style, colour and width for the chosen sides.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineForm {
    pub setting: Setting,
    pub style: BorderStyle,
    /// `RRGGBB`, empty for automatic.
    pub color: String,
    pub width: f32,
    /// Top, bottom, left, right, between (paragraphs, or a table's rows), inside vertical (a table's columns).
    pub sides: [bool; 6],
    /// The lines of [`LineForm::sides`] that only a part of the cells have, or that differ among them. OK leaves them
    /// as they are until the side or a setting is picked.
    pub partly: [bool; 6],
}

const TOP: usize = 0;
const BOTTOM: usize = 1;
const LEFT: usize = 2;
const RIGHT: usize = 3;
const BETWEEN: usize = 4;
const INSIDE_V: usize = 5;

const STYLES: [(BorderStyle, &str); 8] = [
    (BorderStyle::Single, "Single"),
    (BorderStyle::Dotted, "Dotted"),
    (BorderStyle::Dashed, "Dashed"),
    (BorderStyle::DotDash, "Dot dash"),
    (BorderStyle::Double, "Double"),
    (BorderStyle::Triple, "Triple"),
    (BorderStyle::Thick, "Thick"),
    (BorderStyle::Wave, "Wave"),
];

const WIDTHS: [f32; 9] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.25, 3.0, 4.5, 6.0];

/// The presets, in the order the Setting radio buttons list them.
const SETTINGS: [(Setting, &str); 5] =
    [(Setting::None, "None"), (Setting::Box, "Box"), (Setting::Shadow, "Shadow"), (Setting::ThreeD, "3-D"), (Setting::Custom, "Custom")];

/// The presets for a table's cells, where All stands in for the uneven boxes.
const CELL_SETTINGS: [(Setting, &str); 4] = [(Setting::None, "None"), (Setting::Box, "Box"), (Setting::All, "All"), (Setting::Custom, "Custom")];

/// The picker's edge for each side, in [`LineForm::sides`] order. The picker's inside horizontal line is the line
/// between paragraphs or a table's rows.
const EDGES: [(usize, EdgeKey); 6] = [
    (TOP, EdgeKey::Top),
    (BOTTOM, EdgeKey::Bottom),
    (LEFT, EdgeKey::Left),
    (RIGHT, EdgeKey::Right),
    (BETWEEN, EdgeKey::InsideHorizontal),
    (INSIDE_V, EdgeKey::InsideVertical),
];

/// What a border or a fill applies to: the "Apply to" choice of the Borders and Shading tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApplyTo {
    #[default]
    Paragraph,
    /// The selected text.
    Text,
    /// The selected table cells, or the caret's.
    Cell,
    /// The caret's table.
    Table,
}

const TARGETS: [(ApplyTo, &str); 4] =
    [(ApplyTo::Paragraph, "Paragraph"), (ApplyTo::Text, "Text"), (ApplyTo::Cell, "Cell"), (ApplyTo::Table, "Table")];

/// What the borders of a [`LineForm`] go around, which decides the settings and the lines it offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Around {
    Sample(SampleArea),
    /// Cells of a table, with lines between rows and between columns or not.
    Cells {
        inside: [bool; 2],
    },
}

impl Around {
    /// Whether there is a line on `side`.
    fn has(self, side: usize) -> bool {
        match (side, self) {
            (BETWEEN, Around::Cells { inside }) => inside[0],
            (INSIDE_V, Around::Cells { inside }) => inside[1],
            (BETWEEN, Around::Sample(area)) => area == SampleArea::Paragraph,
            (INSIDE_V, Around::Sample(_)) => false,
            _ => true,
        }
    }

    /// The preview: a sample, or the diagram with both inside lines where the cells have them. It has a line for each
    /// edge it draws, so cells with lines in one direction only get the outer four, and a check box for the inside one.
    fn look(self, fill: Option<Rgb>) -> EdgeLook {
        match self {
            Around::Sample(area) => EdgeLook::sample(area, fill.map(srgba)),
            Around::Cells { inside: [true, true] } => EdgeLook::Proxy,
            Around::Cells { .. } => EdgeLook::sample(SampleArea::Text, fill.map(srgba)),
        }
    }

    /// The name of the check box for `side`.
    fn side_name(self, side: usize) -> Label {
        let cells = matches!(self, Around::Cells { .. });
        match side {
            TOP => word(tl!("Top")),
            BOTTOM => word(tl!("Bottom")),
            LEFT => word(tl!("Left")),
            RIGHT => word(tl!("Right")),
            BETWEEN if cells => word(tl!("Inside Horizontal Border")),
            BETWEEN => word(tl!("Between")),
            _ => word(tl!("Inside Vertical Border")),
        }
    }
}

impl LineForm {
    fn read(b: Option<&Borders>) -> LineForm {
        let side = |x: Option<Border>| x.filter(Border::is_visible);
        let s = b.map(|b| [side(b.top), side(b.bottom), side(b.left), side(b.right), side(b.between), None]).unwrap_or_default();
        let on = s.map(|x| x.is_some());
        let first = s.iter().flatten().next().copied();
        let w = |i: usize| s.get(i).copied().flatten().map(|x| x.width).unwrap_or(0.0);
        let four = on[TOP] && on[BOTTOM] && on[LEFT] && on[RIGHT] && !on[BETWEEN];
        let setting = if first.is_none() {
            Setting::None
        } else if four && w(TOP) == w(LEFT) && w(BOTTOM) == w(RIGHT) && w(BOTTOM) > w(TOP) {
            Setting::Shadow
        } else if four && w(TOP) == w(LEFT) && w(BOTTOM) == w(RIGHT) && w(TOP) > w(BOTTOM) {
            Setting::ThreeD
        } else if four && w(TOP) == w(BOTTOM) && w(LEFT) == w(RIGHT) && w(TOP) == w(LEFT) {
            Setting::Box
        } else {
            Setting::Custom
        };
        // The base width of a heavier-sided preset is the lighter side's.
        let width = match setting {
            Setting::Shadow => w(TOP),
            Setting::ThreeD => w(BOTTOM),
            _ => first.map(|f| f.width).unwrap_or(0.5),
        };
        LineForm {
            setting,
            style: first.map(|f| f.style).unwrap_or(BorderStyle::Single),
            color: first.and_then(|f| f.color).map(Rgb::hex).unwrap_or_default(),
            width: if width > 0.0 { width } else { 0.5 },
            sides: on,
            partly: [false; 6],
        }
    }

    /// The lines of a block of table cells.
    fn read_cells(b: &BlockLines) -> LineForm {
        let l = &b.lines;
        let sides = [l.top, l.bottom, l.left, l.right, l.between, l.inside_v].map(|x| x.filter(Border::is_visible));
        let [top, left, bottom, right, between, inside_v] = b.partly;
        let mut form =
            LineForm { sides: sides.map(|x| x.is_some()), partly: [top, bottom, left, right, between, inside_v], ..LineForm::read(Some(l)) };
        // The first line's look stands for all of them; `read` doesn't know the inside vertical line.
        if let Some(first) = sides.iter().flatten().next() {
            (form.style, form.width) = (first.style, first.width);
            form.color = first.color.map(Rgb::hex).unwrap_or_default();
        }
        let around = Around::Cells { inside: b.inside };
        let alike = sides.iter().flatten().all(|x| (x.style, x.width, x.color) == (form.style, form.width, Rgb::parse(&form.color)));
        let exactly = |s: Setting| alike && form.sides == LineForm::sides_of(s, around);
        form.setting = if form.partly.contains(&true) {
            Setting::Custom
        } else if !form.sides.contains(&true) {
            Setting::None
        } else if exactly(Setting::Box) {
            Setting::Box
        } else if exactly(Setting::All) {
            Setting::All
        } else {
            Setting::Custom
        };
        form
    }

    /// The sides a preset turns on around `around`.
    fn sides_of(s: Setting, around: Around) -> [bool; 6] {
        match s {
            Setting::None => [false; 6],
            Setting::All => std::array::from_fn(|side| around.has(side)),
            _ => [true, true, true, true, false, false],
        }
    }

    fn apply_setting(&mut self, s: Setting, around: Around) {
        self.setting = s;
        if s != Setting::Custom || !(self.sides.contains(&true) || self.partly.contains(&true)) {
            self.sides = LineForm::sides_of(s, around);
            self.partly = [false; 6];
        }
    }

    /// Turns the line on `side` on or off all along.
    fn set_side(&mut self, side: usize, on: bool) {
        if let Some(x) = self.sides.get_mut(side) {
            *x = on;
        }
        if let Some(x) = self.partly.get_mut(side) {
            *x = false;
        }
        self.setting = if self.sides.contains(&true) || self.partly.contains(&true) { Setting::Custom } else { Setting::None };
    }

    /// The width of `side` under the setting (Shadow and 3-D double their heavier sides).
    fn side_width(&self, side: usize) -> f32 {
        let heavy = match self.setting {
            Setting::Shadow => side == BOTTOM || side == RIGHT,
            Setting::ThreeD => side == TOP || side == LEFT,
            _ => false,
        };
        let w = self.width.clamp(0.25, 6.0);
        if heavy { (w * 2.0).min(6.0) } else { w }
    }

    fn border(&self, side: usize) -> Border {
        Border { style: self.style, width: self.side_width(side), color: Rgb::parse(&self.color), space: 0.0 }
    }

    /// The line on `side` as a command's parameter.
    fn side_param(&self, side: usize) -> Value {
        let mut v = json!({"style": self.style.ooxml(), "width": self.side_width(side)});
        if Rgb::parse(&self.color).is_some() {
            v["color"] = json!(self.color);
        }
        v
    }

    /// The `sides` parameter of `para.borders` / `design.pageBorders`.
    fn sides_param(&self) -> Value {
        let on = |side: usize| self.sides.get(side).copied().unwrap_or(false);
        let keys = ["top", "bottom", "left", "right", "between"].into_iter().enumerate();
        Value::Object(keys.filter(|(i, _)| on(*i)).map(|(i, k)| (k.to_owned(), self.side_param(i))).collect())
    }

    /// The `sides` parameter of `table.borders`.
    fn cell_sides_param(&self) -> Value {
        let mut m = Map::new();
        for (i, k) in ["top", "bottom", "left", "right", "insideH", "insideV"].into_iter().enumerate() {
            if self.sides.get(i).copied().unwrap_or(false) {
                m.insert(k.into(), self.side_param(i));
            } else if self.partly.get(i).copied().unwrap_or(false) {
                m.insert(k.into(), json!("keep"));
            }
        }
        Value::Object(m)
    }

    /// The sides as the picker shows them, those that `around` has.
    fn edges(&self, around: Around) -> BorderEdges {
        let mut edges = BorderEdges::default();
        for (side, edge) in EDGES {
            edges.set(edge, self.sides.get(side).copied().unwrap_or(false) && around.has(side));
        }
        edges
    }

    /// Takes the picker's change: each side it flipped is toggled, so the setting follows (Custom, or None when
    /// no side is left).
    fn take_edges(&mut self, edges: BorderEdges, around: Around) {
        for (side, edge) in EDGES {
            if around.has(side) && edges.get(edge) != self.sides.get(side).copied().unwrap_or(false) {
                self.set_side(side, edges.get(edge));
            }
        }
    }
}

/// What the document shows for one "Apply to" choice.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
    lines: LineForm,
    fill: String,
    /// Whether there are lines between rows, and between columns.
    inside: [bool; 2],
}

/// What was edited on the Borders and Shading tabs, so that another "Apply to" can take it over.
#[derive(Clone, Debug, Default, PartialEq)]
struct Edits {
    /// The lines as the target now chosen took them over, or as a setting left them: later edits are what differs.
    from: LineForm,
    /// The setting picked last, unless it is Custom, which changes no line by itself.
    setting: Option<Setting>,
    /// The sides turned on or off one by one since then.
    sides: [Option<bool>; 6],
    style: Option<BorderStyle>,
    width: Option<f32>,
    color: Option<String>,
    /// The fill as its target took it over, and the fill picked since the dialog opened.
    fill_from: String,
    fill: Option<String>,
}

impl Edits {
    /// Setting `s` was picked, which made the lines `l`.
    fn pick(&mut self, s: Setting, l: &LineForm) {
        if s != Setting::Custom {
            (self.setting, self.sides) = (Some(s), [None; 6]);
            (self.from.setting, self.from.sides, self.from.partly) = (l.setting, l.sides, l.partly);
        }
    }

    /// Takes note of what was edited in `l`, lines around `around`, since the last target change.
    fn note(&mut self, l: &LineForm, around: Around) {
        let now = l.sides.iter().zip(&l.partly);
        let from = self.from.sides.iter().zip(&self.from.partly);
        for (side, ((now, from), edit)) in now.zip(from).zip(&mut self.sides).enumerate() {
            if now != from && around.has(side) {
                *edit = Some(*now.0);
            }
        }
        if l.style != self.from.style {
            self.style = Some(l.style);
        }
        if l.width != self.from.width {
            self.width = Some(l.width);
        }
        if l.color != self.from.color {
            self.color = Some(l.color.clone());
        }
    }

    /// The edits over the lines `l` around `around`.
    fn over(&mut self, mut l: LineForm, around: Around) -> LineForm {
        let cells = matches!(around, Around::Cells { .. });
        match self.setting {
            Some(Setting::Shadow | Setting::ThreeD) if cells => l.apply_setting(Setting::Box, around),
            Some(Setting::All) if !cells => l.apply_setting(Setting::Box, around),
            Some(s) => l.apply_setting(s, around),
            None => {}
        }
        for (side, edit) in self.sides.iter().enumerate().filter(|(side, _)| around.has(*side)) {
            let now = (l.sides.get(side).copied(), l.partly.get(side).copied());
            if let Some(on) = *edit
                && now != (Some(on), Some(false))
            {
                l.set_side(side, on);
            }
        }
        l.style = self.style.unwrap_or(l.style);
        l.width = self.width.unwrap_or(l.width);
        if let Some(color) = &self.color {
            l.color.clone_from(color);
        }
        self.from = l.clone();
        l
    }
}

/// What the dialog opened over, which [`BordersForm::commands`] compares with.
#[derive(Clone, Debug, Default, PartialEq)]
struct Basis {
    paragraph: Shown,
    /// The selected cells and their table, when the selection is inside one.
    cells: Option<[Shown; 2]>,
    page: LineForm,
}

impl Basis {
    fn shown(&self, to: ApplyTo) -> &Shown {
        match (to, &self.cells) {
            (ApplyTo::Cell, Some([cell, _])) => cell,
            (ApplyTo::Table, Some([_, table])) => table,
            _ => &self.paragraph,
        }
    }
}

/// The Borders and Shading dialog's fields.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BordersForm {
    /// 0 Borders, 1 Page Border, 2 Shading.
    pub tab: u8,
    /// The Borders tab's lines, for what `to` says.
    pub para: LineForm,
    pub to: ApplyTo,
    pub page: LineForm,
    /// Page borders apply to the whole document instead of this section.
    pub whole_doc: bool,
    /// Fill `RRGGBB`, empty for none.
    pub fill: String,
    pub fill_to: ApplyTo,
    /// The colours the colour fields offer, filled every pass by `prepare`.
    // PLAN: assumed `Palette` derives Clone, Debug, Default and PartialEq (ribbon-w11, S-L284)
    #[serde(skip)]
    palette: Palette,
    /// What `read` found. It is constant while the dialog is open.
    #[serde(skip)]
    basis: Box<Basis>,
    #[serde(skip)]
    edits: Box<Edits>,
}

impl BordersForm {
    pub fn read(app: &WordApp, tab: u8) -> Option<BordersForm> {
        let s = &app.session;
        let rp = s.doc.para_at(&s.sel.focus).map(|p| s.doc.styles.resolve_para(&p.props))?;
        let sect = wordcraft_engine::cmd::page::sect(s);
        let hex = |c: Option<Rgb>| c.map(Rgb::hex).unwrap_or_default();
        let cells = |whole: bool| {
            let b = table::block_lines(s, whole)?;
            Some(Shown { lines: LineForm::read_cells(&b), fill: hex(table::block_fill(s, whole)), inside: b.inside })
        };
        let mut page = LineForm::read(sect.page_borders.as_ref());
        page.sides[BETWEEN] = false;
        let basis = Basis {
            paragraph: Shown { lines: LineForm::read(rp.borders.as_ref()), fill: hex(rp.shading), inside: [false; 2] },
            cells: cells(false).zip(cells(true)).map(|(cell, table)| [cell, table]),
            page: page.clone(),
        };
        // The dialog opens on what Home's Borders and Shading buttons change.
        let cell_if = |cells: bool| if cells && basis.cells.is_some() { ApplyTo::Cell } else { ApplyTo::Paragraph };
        let to = cell_if(s.cell_range().is_some());
        let fill_to = cell_if(wordcraft_engine::cmd::para::shades_cells(s));
        Some(BordersForm {
            tab: tab.min(2),
            para: basis.shown(to).lines.clone(),
            to,
            page,
            whole_doc: true,
            fill: basis.shown(fill_to).fill.clone(),
            fill_to,
            palette: Palette::default(),
            edits: Box::new(Edits { from: basis.shown(to).lines.clone(), fill_from: basis.shown(fill_to).fill.clone(), ..Edits::default() }),
            basis: Box::new(basis),
        })
    }

    /// The commands OK runs, in order: only the parts that changed.
    pub fn commands(&self) -> Vec<(&'static str, Value)> {
        let b = &*self.basis;
        let mut out = Vec::new();
        if self.para != b.shown(self.to).lines || self.to == ApplyTo::Text {
            out.push(match self.to {
                ApplyTo::Paragraph => ("para.borders", json!({"sides": self.para.sides_param()})),
                ApplyTo::Text => {
                    let first = [TOP, LEFT, BOTTOM, RIGHT].into_iter().find(|i| self.para.sides.get(*i).copied().unwrap_or(false));
                    let border = match first {
                        Some(i) => self.para.border(i),
                        None => Border { style: BorderStyle::None, width: 0.0, color: None, space: 0.0 },
                    };
                    ("format.set", json!({"props": {"border": border}}))
                }
                ApplyTo::Cell => ("table.borders", json!({"sides": self.para.cell_sides_param(), "applyTo": "cells"})),
                ApplyTo::Table => ("table.borders", json!({"sides": self.para.cell_sides_param(), "applyTo": "table"})),
            });
        }
        if self.page != b.page || !self.whole_doc {
            let apply = if self.whole_doc { "document" } else { "section" };
            out.push(("design.pageBorders", json!({"sides": self.page.sides_param(), "applyTo": apply})));
        }
        if self.fill != b.shown(self.fill_to).fill || self.fill_to == ApplyTo::Text {
            let color = Rgb::parse(&self.fill).map(|c| json!(c.hex())).unwrap_or(Value::Null);
            out.push(match self.fill_to {
                // Shades the paragraphs even for text selected inside one.
                ApplyTo::Paragraph => ("para.shading", json!({"color": color, "paragraph": true})),
                ApplyTo::Text => ("format.shading", json!({"color": color})),
                ApplyTo::Cell => ("table.shading", json!({"color": color, "applyTo": "cells"})),
                ApplyTo::Table => ("table.shading", json!({"color": color, "applyTo": "table"})),
            });
        }
        out
    }

    /// What the Borders tab's lines go around.
    fn around(&self) -> Around {
        match self.to {
            ApplyTo::Paragraph => Around::Sample(SampleArea::Paragraph),
            ApplyTo::Text => Around::Sample(SampleArea::Text),
            ApplyTo::Cell | ApplyTo::Table => Around::Cells { inside: self.basis.shown(self.to).inside },
        }
    }

    /// Applies the lines to `to` instead. It takes over the lines `to` has now, except what was edited under any target
    /// so far: the sides, as far as `to` has them, and the lines' style, colour and width.
    fn set_to(&mut self, to: ApplyTo) {
        let of_text = |to: ApplyTo| matches!(to, ApplyTo::Paragraph | ApplyTo::Text);
        // Paragraph and Text both show the paragraph's lines.
        let same = self.to == to || (of_text(self.to) && of_text(to));
        if !same {
            self.edits.note(&self.para, self.around());
        }
        self.to = to;
        if !same {
            self.para = self.edits.over(self.basis.shown(to).lines.clone(), self.around());
        }
    }

    /// Applies the fill to `to` instead, with the fill it has unless one was picked under any target so far.
    fn set_fill_to(&mut self, to: ApplyTo) {
        if self.fill_to == to {
            return;
        }
        self.fill_to = to;
        if self.fill != self.edits.fill_from {
            self.edits.fill = Some(self.fill.clone());
        }
        self.fill = self.edits.fill.clone().unwrap_or_else(|| self.basis.shown(to).fill.clone());
        self.edits.fill_from.clone_from(&self.fill);
    }

    fn tab_strip(&mut self, ui: &mut Ui) {
        let tabs = [(0u8, tl!("Borders").to_string()), (1, tl!("Page Border").to_string()), (2, tl!("Shading").to_string())];
        let source = keyed(&tabs[..], |tab: &(u8, String)| tab.0).with_text(|tab| Cow::Borrowed(tab.1.as_str()));
        let strip = TabStrip::new(word(tl!("Borders and Shading"))).kind(TabKind::Text).shown(self.tab).natural_height(true);
        let out = strip
            .show_items(ui, &source, &mut |key, _| Tab::new(tabs.iter().find(|tab| tab.0 == *key).map_or_else(String::new, |tab| tab.1.clone())));
        for event in out.response.events {
            if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                && let Some(chosen) = keys.last()
            {
                self.tab = *chosen;
            }
        }
    }

    /// The "Apply to" choice of the Borders and Shading tabs, now `to`; Cell and Table are in it inside a table.
    fn pick_target(&self, ui: &mut Ui, to: ApplyTo) -> Option<ApplyTo> {
        let targets = if self.basis.cells.is_some() { &TARGETS[..] } else { &TARGETS[..2] };
        let names: Vec<Label> = targets.iter().map(|(_, name)| word(tl!(name))).collect();
        let current = targets.iter().position(|(target, _)| *target == to).unwrap_or(0);
        radios(ui, word(tl!("Apply to:")), &names, current).and_then(|at| targets.get(at)).map(|(target, _)| *target)
    }
}

/// Setting, style, colour and width on the left; the sample with its side toggles on the right. `around` is what the
/// borders go around. Returns the setting when one was picked.
fn lines(
    ui: &mut Ui,
    key: &'static str,
    l: &mut LineForm,
    around: Around,
    fill: Option<Rgb>,
    palette: &Palette,
    asks: &mut Vec<Asks>,
) -> Option<Setting> {
    let mut picked = None;
    Row::new().show(ui, |ui, _| {
        Stack::new().show(ui, |ui, _| {
            let settings = if matches!(around, Around::Cells { .. }) { &CELL_SETTINGS[..] } else { &SETTINGS[..] };
            let names: Vec<Label> = settings.iter().map(|(_, name)| word(tl!(name))).collect();
            let current = settings.iter().position(|(s, _)| *s == l.setting).unwrap_or(0);
            if let Some((setting, _)) = radios(ui, word(tl!("Setting:")), &names, current).and_then(|at| settings.get(at)) {
                l.apply_setting(*setting, around);
                picked = Some(*setting);
            }
        });
        Stack::new().show(ui, |ui, _| {
            let names: Vec<Label> = STYLES.iter().map(|(_, name)| word(tl!(name))).collect();
            let current = STYLES.iter().position(|(s, _)| *s == l.style);
            if let Some((style, _)) = pick(ui, "style", word(tl!("Style:")), &names, current, true).and_then(|at| STYLES.get(at)) {
                l.style = *style;
            }
            let automatic = ColorFieldEmpty::Automatic { label: word(tl!("Automatic")), value: "", face: AutoFace::One(srgba(Rgb(0, 0, 0))) };
            captioned_color_row(ui, key, word(tl!("Color:")), &mut l.color, &automatic, palette, asks);
            let names: Vec<Label> = WIDTHS.iter().map(|w| word(crate::i18n::fmt(tl!("{n} pt"), &[("n", &w.to_string())]))).collect();
            let current = WIDTHS.iter().position(|w| *w == l.width);
            if let Some(width) = pick(ui, "width", word(tl!("Width:")), &names, current, true).and_then(|at| WIDTHS.get(at)) {
                l.width = *width;
            }
        });
        Stack::new().show(ui, |ui, _| {
            let mut edges = l.edges(around);
            let picker = EdgePicker::new(word(tl!("Preview")), Bind::bound(&mut edges)).look(around.look(fill)).preview(EdgeSize::Sample);
            let picker = if around == Around::Sample(SampleArea::Paragraph) { picker.paragraph() } else { picker };
            picker.show(ui);
            l.take_edges(edges, around);
            for side in (TOP..=INSIDE_V).filter(|side| around.has(*side)) {
                let shown = l.sides.get(side).copied().unwrap_or(false);
                let partly = l.partly.get(side).copied().unwrap_or(false);
                let mut on = if partly { Mixed::Mixed } else { Mixed::Same(shown) };
                Checkbox::new(Bind::bound_mixed(&mut on)).label(around.side_name(side)).show(ui);
                if let Mixed::Same(on) = on
                    && (partly || on != shown)
                {
                    l.set_side(side, on);
                }
            }
        });
    });
    picked
}

impl WordForm for BordersForm {
    fn key(&self) -> &'static str {
        "borders"
    }

    fn title(&self) -> Label {
        word(tl!("Borders and Shading"))
    }

    // PLAN: assumed `WordForm::prepare(&mut self, &WordApp)` and `Palette::of(app)` (dialogs-w13 S-L283, ribbon-w11 S-L284)
    fn prepare(&mut self, app: &WordApp) {
        self.palette = Palette::of(app);
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, asks: &mut Vec<Asks>) -> bool {
        self.tab_strip(ui);
        let palette = self.palette.clone();
        let fill = Rgb::parse(&self.fill);
        match self.tab {
            0 => {
                let around = self.around();
                if let Some(setting) = lines(ui, "para", &mut self.para, around, fill, &palette, asks) {
                    self.edits.pick(setting, &self.para);
                }
                if let Some(to) = self.pick_target(ui, self.to) {
                    self.set_to(to);
                }
            }
            1 => {
                lines(ui, "page", &mut self.page, Around::Sample(SampleArea::Page), None, &palette, asks);
                let names = [word(tl!("This section")), word(tl!("Whole document"))];
                if let Some(at) = radios(ui, word(tl!("Apply to:")), &names, usize::from(self.whole_doc)) {
                    self.whole_doc = at == 1;
                }
            }
            _ => {
                captioned_color_row(ui, "fill", word(tl!("Fill")), &mut self.fill, &ColorFieldEmpty::NoColor, &palette, asks);
                // The same sample as the Borders tab shows, without the lines and not editable.
                let mut none = BorderEdges::default();
                let area = if self.fill_to == ApplyTo::Paragraph { SampleArea::Paragraph } else { SampleArea::Text };
                let sample = EdgeLook::sample(area, Rgb::parse(&self.fill).map(srgba));
                EdgePicker::new(word(tl!("Preview")), Bind::bound(&mut none)).look(sample).preview(EdgeSize::Sample).enabled(false).show(ui);
                if let Some(to) = self.pick_target(ui, self.fill_to) {
                    self.set_fill_to(to);
                }
            }
        }
        true
    }

    fn keep_on_set(&mut self, before: &Self) {
        self.basis = before.basis.clone();
        self.edits = before.edits.clone();
        if self.para.setting != before.para.setting {
            self.edits.pick(self.para.setting, &self.para);
        }
        // A new target takes over its own lines and fill, as when it is picked in the dialog.
        let (to, fill_to) = (self.to, self.fill_to);
        (self.to, self.fill_to) = (before.to, before.fill_to);
        self.set_to(to);
        self.set_fill_to(fill_to);
    }

    fn commands(&self) -> Vec<(String, Value)> {
        BordersForm::commands(self).into_iter().map(|(id, params)| (id.to_string(), params)).collect()
    }

    fn answer(&mut self, answer: ChildAnswer) {
        if let ChildAnswer::Color { field, hex } = answer {
            match field {
                "para" => self.para.color = hex,
                "page" => self.page.color = hex,
                "fill" => self.fill = hex,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::host::FormHost;
    use super::super::host::testing::{confirm, harness};
    use super::*;
    use wordcraft_engine::Session;

    fn open_tabs(h: &mut egui_kittest::Harness<'static, WordApp>) -> DialogId {
        let id = crate::dialogs::open(h.state_mut(), "tabs", &json!({})).expect("Tabs opens without params");
        h.run_steps(2);
        id
    }

    fn app_with(text: &str) -> WordApp {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        let _ = app.run("document.setText", json!({"text": text}));
        app
    }

    fn caret_tabs_of(app: &WordApp) -> Option<Vec<TabStop>> {
        app.session.doc.para_at(&app.session.sel.focus).and_then(|p| p.props.tabs.clone())
    }

    /// Home › Sort asks for the order, and the selected paragraphs move only on OK. The dialog opens on Ascending each
    /// time, so Enter at once sorts as the button did before it asked.
    #[test]
    fn home_sort_sorts_on_ok_in_the_chosen_order() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable as _;
        use wordcraft_doc::{Pos, StoryRef};

        fn click(h: &mut egui_kittest::Harness<'static, WordApp>, role: Role, name: &str) {
            h.get_by_role_and_label(role, name).click();
            h.run_steps(4);
        }
        let body = |h: &egui_kittest::Harness<'static, WordApp>| h.state().session.doc.plain_text(StoryRef::Body);
        let list = "Plums\nApricots\nLemons\nBring two bags";
        let mut app = app_with(list);
        app.session.set_selection(wordcraft_engine::Selection { anchor: Pos::body(0, 0), focus: Pos::body(2, 6) });
        let mut h = harness(app);
        h.run_steps(2);

        click(&mut h, Role::Button, "Sort");
        assert_eq!(body(&h), list, "nothing moves before OK");
        click(&mut h, Role::RadioButton, "Descending");
        click(&mut h, Role::Button, "OK");
        assert_eq!(body(&h), "Plums\nLemons\nApricots\nBring two bags");

        click(&mut h, Role::Button, "Sort");
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        assert_eq!(body(&h), "Apricots\nLemons\nPlums\nBring two bags", "Enter at once sorts ascending");
        assert!(h.state().canvas.focused(&h.ctx), "the page has the keyboard again");
    }

    /// OK sorts the paragraphs that the dialog opened over, and no others: an agent can move the selection behind it.
    /// The order is set here as an agent sets it, through the dialog's fields.
    #[test]
    fn sort_paragraphs_sorts_only_what_it_opened_over() {
        let body = |h: &egui_kittest::Harness<'static, WordApp>| h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        let lines = |from: usize, to: usize| json!({"anchor": {"block": from, "off": 0}, "focus": {"block": to, "off": 4}});
        let text = "Alder\nBirch\nCedar\nPine\nWillow";
        let mut h = harness(app_with(text));
        h.state_mut().execute("select.range", lines(0, 2)).expect("the first three lines are selected");
        let id = crate::dialogs::open(h.state_mut(), "paragraphSort", &json!({})).expect("Sort Paragraphs opens");
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().dialog_host.set_json_field(&ctx, id, "descending", json!(true)).expect("the order is a field");
        let fields = h.state().dialog_host.open_dialogs().pop().and_then(|dialog| dialog.fields);
        assert_eq!(fields, Some(json!({"descending": true})), "the only one: what OK is checked against can't be set");

        h.state_mut().execute("select.range", lines(3, 4)).expect("an agent selects the last two lines");
        confirm(&mut h, id);
        assert_eq!(body(&h), text, "no line moves");
        assert!(!h.state().dialog_host.is_empty(), "the dialog stays open");

        h.state_mut().execute("select.range", lines(0, 2)).expect("the first three lines are selected again");
        confirm(&mut h, id);
        assert_eq!(body(&h), "Cedar\nBirch\nAlder\nPine\nWillow");
    }

    /// The same positions can hold other paragraphs after an edit behind the dialog: OK then sorts nothing. Here
    /// Cedarwood takes Cedar's place, which leaves the selected letters as they were.
    #[test]
    fn sort_paragraphs_refuses_text_edited_under_the_selection() {
        let body = |h: &egui_kittest::Harness<'static, WordApp>| h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        let text = "Alder\nBirch\nCedar\nPine\nWillow";
        let mut h = harness(app_with(text));
        h.state_mut()
            .execute("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 2, "off": 5}}))
            .expect("the first three lines are selected");
        let id = crate::dialogs::open(h.state_mut(), "paragraphSort", &json!({})).expect("Sort Paragraphs opens");
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().dialog_host.set_json_field(&ctx, id, "descending", json!(true)).expect("the order is a field");

        h.state_mut().execute("edit.replaceAll", json!({"text": "Cedar", "with": "Cedarwood^pCedar"})).expect("an agent adds a paragraph");
        let edited = body(&h);
        assert_ne!(edited, text, "the text changed");
        confirm(&mut h, id);
        assert_eq!(body(&h), edited, "no line moves");
        assert!(!h.state().dialog_host.is_empty(), "the dialog stays open");
    }

    /// OK checks the paragraphs that `para.sort` sorts: the caret's own, also with the caret at its start, but not a later
    /// one that the selection only ends at the start of.
    #[test]
    fn sort_paragraphs_checks_the_paragraphs_it_sorts_and_no_others() {
        let mut h = harness(app_with("Alder\nBirch"));
        // Whether OK is accepted over a selection from Alder's start to the start of line `to`, after an agent's edit.
        let mut accepts = |to: usize, old: &str, new: &str| {
            let range = json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": to, "off": 0}});
            h.state_mut().execute("select.range", range).expect("the selection is set");
            let id = crate::dialogs::open(h.state_mut(), "paragraphSort", &json!({})).expect("Sort Paragraphs opens");
            h.run_steps(2);
            h.state_mut().execute("edit.replaceAll", json!({"text": old, "with": new})).expect("an agent edits a line");
            confirm(&mut h, id);
            h.state().dialog_host.is_empty()
        };
        assert!(accepts(1, "Birch", "Beech"), "an edit to Birch, where the selection only ends, doesn't stop OK");
        assert!(!accepts(0, "Alder", "Ash"), "an edit to Alder, with the caret at its start, stops OK");
    }

    /// #320: OK in Borders and Shading applies a box border with the chosen style, colour and
    /// width, and the page border and fill with it — one undo step for all three.
    #[test]
    fn borders_dialog_ok_applies_box_in_one_undo_step() {
        let mut h = harness(app_with("Boxed paragraph"));
        let id = crate::dialogs::open(h.state_mut(), "borders", &json!({})).expect("Borders and Shading opens from the menu item");
        h.run_steps(2);
        let f = h.state_mut().dialog_host.get_mut_by_id::<FormHost<BordersForm>>(id).expect("the form is hosted").form_mut();
        assert_eq!(f.para.setting, Setting::None);
        f.para.apply_setting(Setting::Box, Around::Sample(SampleArea::Paragraph));
        f.para.style = BorderStyle::Double;
        f.para.width = 1.5;
        f.para.color = "1F4E79".into();
        f.page.apply_setting(Setting::Shadow, Around::Sample(SampleArea::Page));
        f.fill = "DDEEFF".into();
        let undo_before = h.state().session.undo_labels().len();
        confirm(&mut h, id);
        let app = h.state_mut();
        let props = app.session.doc.para_at(&app.session.sel.focus).map(|p| p.props.clone()).unwrap_or_default();
        let b = props.borders.unwrap_or_default();
        for side in [b.top, b.bottom, b.left, b.right] {
            let side = side.unwrap_or_default();
            assert_eq!((side.style, side.width, side.color), (BorderStyle::Double, 1.5, Rgb::parse("1F4E79")));
        }
        assert!(b.between.is_none());
        assert_eq!(props.shading, Rgb::parse("DDEEFF"));
        let pb = app.session.doc.last_section.page_borders.unwrap_or_default();
        assert_eq!(pb.right.map(|x| x.width), Some(1.0), "Shadow doubles the right and bottom lines");
        assert_eq!(pb.top.map(|x| x.width), Some(0.5));
        assert_eq!(app.session.undo_labels().len(), undo_before + 1, "one undo step");
        let _ = app.run("edit.undo", json!({}));
        let props = app.session.doc.para_at(&app.session.sel.focus).map(|p| p.props.clone()).unwrap_or_default();
        assert!(props.borders.is_none() && props.shading.is_none());
        assert!(app.session.doc.last_section.page_borders.is_none());
        // Reading the result back gives the same setting.
        assert_eq!(LineForm::read(Some(&pb)).setting, Setting::Shadow);
        // Unchanged, OK runs nothing.
        let f = BordersForm::read(app, 0).unwrap_or_else(|| panic!("form"));
        assert!(f.commands().is_empty());
    }

    /// Opens the dialog on tab `name` with the caret in the first cell of a table of `rows` rows and 2 columns whose
    /// borders the `table.borders` calls `borders` made.
    fn open_in_table(name: &str, rows: usize, borders: &[Value]) -> egui_kittest::Harness<'static, WordApp> {
        let mut app = app_with("");
        app.run("insert.table", json!({"rows": rows, "cols": 2})).expect("a table is inserted");
        for params in borders {
            app.run("table.borders", params.clone()).expect("the table gets its borders");
        }
        let mut h = harness(app);
        h.run_steps(2);
        crate::dialogs::open(h.state_mut(), name, &json!({})).expect("the dialog opens");
        h.run_steps(4);
        h
    }

    fn press(h: &mut egui_kittest::Harness<'static, WordApp>, role: egui::accesskit::Role, name: &str) {
        use egui_kittest::kittest::Queryable as _;
        h.get_by_role_and_label(role, name).click();
        h.run_steps(4);
    }

    fn the_table(app: &WordApp) -> &wordcraft_doc::Table {
        app.session.doc.body.iter().find_map(|b| b.as_table()).expect("the document has a table")
    }

    /// Whether each cell's top, left, bottom and right show a line, row by row.
    fn cell_lines(app: &WordApp) -> Vec<[bool; 4]> {
        let t = the_table(app);
        let at = (0..t.rows.len()).flat_map(|r| (0..2).map(move |c| (r, c)));
        at.map(|(r, c)| wordcraft_layout::cell_borders(&app.session.doc, t, r, c))
            .map(|b| [b.top, b.left, b.bottom, b.right].map(|x| x.is_some_and(|x| x.is_visible())))
            .collect()
    }

    /// #2428: inside a table the borders go on what "Apply to" names, not on the paragraph in the cell.
    #[test]
    fn borders_apply_to_the_cell_or_the_table() {
        use egui::accesskit::Role;
        for (target, setting, want) in [
            ("Cell", "None", [[false; 4], [true, false, true, true], [false, true, true, true], [true; 4]]),
            ("Table", "Box", [[true, true, false, false], [true, false, false, true], [false, true, true, false], [false, false, true, true]]),
            ("Table", "None", [[false; 4]; 4]),
        ] {
            let mut h = open_in_table("borders", 2, &[]);
            assert_eq!(cell_lines(h.state()), [[true; 4]; 4], "a new table has every line");
            press(&mut h, Role::RadioButton, target);
            press(&mut h, Role::RadioButton, setting);
            press(&mut h, Role::Button, "OK");
            assert_eq!(cell_lines(h.state()), want, "{setting} on the {target}");
            let app = h.state();
            assert!(app.session.doc.para_at(&app.session.sel.focus).is_some_and(|p| p.props.borders.is_none()), "{target}: the paragraph has none");
        }
    }

    /// #2428: a colour picked before "Apply to" goes with the lines the new target has, and doesn't take them off.
    #[test]
    fn a_new_target_keeps_its_lines_and_takes_the_picked_colour() {
        let line = json!({"style": "dashed", "width": 3.0});
        let all = json!({"top": line, "bottom": line, "left": line, "right": line, "insideH": line, "insideV": line});
        let mut h = open_in_table("borders", 2, &[json!({"applyTo": "table", "sides": all})]);
        let id = h.state().dialog_host.open_dialogs().pop().expect("the dialog is open").id;
        h.state_mut().dialog_host.get_mut_by_id::<FormHost<BordersForm>>(id).expect("the form is hosted").form_mut().para.color = "C00000".into();
        press(&mut h, egui::accesskit::Role::RadioButton, "Table");
        press(&mut h, egui::accesskit::Role::Button, "OK");
        assert_eq!(cell_lines(h.state()), [[true; 4]; 4]);
        let app = h.state();
        let first = wordcraft_layout::cell_borders(&app.session.doc, the_table(app), 0, 0);
        for line in [first.top, first.right].map(Option::unwrap_or_default) {
            assert_eq!((line.color, line.style, line.width), (Rgb::parse("C00000"), BorderStyle::Dashed, 3.0));
        }
    }

    /// #2428: unticking the only line of a cell takes that line off the table too, but no other, unlike None.
    #[test]
    fn unticking_a_cells_only_line_keeps_the_tables_other_lines() {
        use egui::accesskit::Role;
        for (role, name, inside_and_bottom) in [(Role::CheckBox, "Top", true), (Role::RadioButton, "None", false)] {
            let mut h = open_in_table("borders", 3, &[json!({"applyTo": "cells", "sides": {"top": {}}})]);
            press(&mut h, Role::RadioButton, "Cell");
            press(&mut h, role, name);
            press(&mut h, Role::RadioButton, "Table");
            press(&mut h, Role::Button, "OK");
            let lines = cell_lines(h.state());
            assert_eq!([lines[0][0], lines[1][0]], [false; 2], "{name}: the table has no top line");
            assert_eq!([lines[2][2], lines[5][0], lines[5][2], lines[5][3]], [inside_and_bottom; 4], "{name}: {lines:?}");
        }
    }

    /// #2428: a picked colour stays picked when a target in between has that colour already.
    #[test]
    fn a_picked_colour_passes_through_a_target_that_has_it() {
        let red = json!({"color": "C00000"});
        let mut h = open_in_table("borders", 2, &[json!({"applyTo": "cells", "sides": {"top": red, "left": red, "bottom": red, "right": red}})]);
        let id = h.state().dialog_host.open_dialogs().pop().expect("the dialog is open").id;
        h.state_mut().dialog_host.get_mut_by_id::<FormHost<BordersForm>>(id).expect("the form is hosted").form_mut().para.color = "C00000".into();
        press(&mut h, egui::accesskit::Role::RadioButton, "Cell");
        press(&mut h, egui::accesskit::Role::RadioButton, "Table");
        let form = h.state_mut().dialog_host.get_mut_by_id::<FormHost<BordersForm>>(id).expect("the form is hosted").form_mut();
        assert_eq!(form.para.color, "C00000");
    }

    /// #2428: an agent that only turns to another tab or target has edited nothing, so OK changes nothing.
    #[test]
    fn a_tab_and_a_target_set_from_outside_change_no_borders() {
        let mut h = open_in_table("borders", 2, &[]);
        let (before, undo) = (h.state().session.doc.body.clone(), h.state().session.undo_labels().len());
        let id = h.state().dialog_host.open_dialogs().pop().expect("the dialog is open").id;
        let ctx = h.ctx.clone();
        for (field, value) in [("to", json!("table")), ("fillTo", json!("table")), ("tab", json!(1))] {
            h.state_mut().dialog_host.set_json_field(&ctx, id, field, value).expect("it is a field");
        }
        confirm(&mut h, id);
        assert!(h.state().dialog_host.is_empty(), "OK closed the dialog");
        assert_eq!(h.state().session.doc.body, before);
        assert_eq!(h.state().session.undo_labels().len(), undo, "no command ran");
    }

    /// #2428: a picked fill stays picked when a target in between has that fill already.
    #[test]
    fn a_picked_fill_passes_through_a_target_that_has_it() {
        let mut app = app_with("");
        app.run("insert.table", json!({"rows": 2, "cols": 2})).expect("a table is inserted");
        app.run("table.shading", json!({"color": "112233", "applyTo": "table"})).expect("the table is shaded");
        app.run("table.shading", json!({"color": "DDEEFF"})).expect("the caret's cell is shaded");
        let mut form = BordersForm::read(&app, 2).expect("a paragraph holds the caret");
        form.set_fill_to(ApplyTo::Paragraph);
        assert_eq!(form.fill, "", "nothing was picked, so it shows the paragraph's");
        form.fill = "DDEEFF".into();
        form.set_fill_to(ApplyTo::Cell);
        form.set_fill_to(ApplyTo::Table);
        assert_eq!(form.fill, "DDEEFF");
    }

    /// #2428: None set from outside for one cell means None for the table too, its inside lines included.
    #[test]
    fn a_setting_set_from_outside_goes_to_the_new_target() {
        let mut h = open_in_table("borders", 2, &[]);
        let id = h.state().dialog_host.open_dialogs().pop().expect("the dialog is open").id;
        let ctx = h.ctx.clone();
        let none = serde_json::to_value(LineForm { style: BorderStyle::Single, width: 0.5, ..LineForm::default() }).expect("the lines are JSON");
        for (field, value) in [("to", json!("cell")), ("para", none), ("to", json!("table"))] {
            h.state_mut().dialog_host.set_json_field(&ctx, id, field, value).expect("it is a field");
        }
        confirm(&mut h, id);
        assert_eq!(cell_lines(h.state()), [[false; 4]; 4]);
    }

    /// #2428: a caret in a cell opens Shading on Cell, as Home's button shades it, and Table shades every cell.
    #[test]
    fn shading_applies_to_the_cell_or_the_table() {
        use egui::accesskit::Role;
        for (target, shaded) in [(None, 1), (Some("Table"), 4)] {
            let mut h = open_in_table("shading", 2, &[]);
            if let Some(target) = target {
                press(&mut h, Role::RadioButton, target);
            }
            let id = h.state().dialog_host.open_dialogs().pop().expect("the dialog is open").id;
            h.state_mut().dialog_host.get_mut_by_id::<FormHost<BordersForm>>(id).expect("the form is hosted").form_mut().fill = "DDEEFF".into();
            press(&mut h, Role::Button, "OK");
            let cells = the_table(h.state()).rows.iter().flat_map(|r| &r.cells);
            assert_eq!(cells.filter(|c| c.props.shading == Rgb::parse("DDEEFF")).count(), shaded, "{target:?}");
            let app = h.state();
            assert!(app.session.doc.para_at(&app.session.sel.focus).is_some_and(|p| p.props.shading.is_none()), "{target:?}: not the paragraph");
        }
    }

    /// #2428: a rule under one row is only a part of the table's inside lines: it shows as mixed, and an edit of
    /// another side leaves it.
    #[test]
    fn a_rule_under_one_row_survives_an_edit_of_the_tables_other_sides() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::{NodeT as _, Queryable as _};
        let rule = [json!({"applyTo": "table", "sides": {}}), json!({"applyTo": "cells", "sides": {"bottom": {}}})];
        // The top line is ticked for the table, or for the cell before the target changes to the table.
        for first in ["Table", "Cell"] {
            let mut h = open_in_table("borders", 3, &rule);
            press(&mut h, Role::RadioButton, first);
            press(&mut h, Role::CheckBox, "Top");
            press(&mut h, Role::RadioButton, "Table");
            let inside =
                h.get_all_by_role_and_label(Role::CheckBox, "Inside Horizontal Border").any(|n| n.accesskit_node().toggled() == Some(Toggled::Mixed));
            assert!(inside, "the rule shows as mixed");
            press(&mut h, Role::Button, "OK");
            let lines = cell_lines(h.state());
            assert_eq!(lines[0], [true, false, true, false], "{first}: the new top line and the old rule");
            assert_eq!(lines[1], [true, false, false, false], "{first}: no rule under the second cell");
        }
    }

    /// #320: what the Tabs dialog answers reaches `para.tabs`: a stop set, a stop cleared, Clear All, and the default
    /// interval; an unchanged OK runs nothing.
    #[test]
    fn tabs_table_builds_and_clears() {
        let mut h = harness(app_with("a\tb"));
        let id = open_tabs(&mut h);
        let dialog = h.state_mut().dialog_host.get_mut_by_id::<TabStopsHost>(id).expect("the dialog is hosted").inner_mut();
        // Set, Set: rows at one and two default intervals; the first is cleared again.
        dialog.new_stop();
        dialog.new_stop();
        dialog.select(Some(0));
        dialog.clear();
        confirm(&mut h, id);
        assert_eq!(caret_tabs_of(h.state()), Some(vec![TabStop { pos: 72.0, align: TabAlign::Left, leader: TabLeader::None }]));

        // Clearing the one stop of two clears just it.
        let _ = h.state_mut().run("para.tabs", json!({"set": [{"pos": 144.0, "align": "right"}]}));
        let id = open_tabs(&mut h);
        let dialog = h.state_mut().dialog_host.get_mut_by_id::<TabStopsHost>(id).expect("the dialog is hosted").inner_mut();
        dialog.select(Some(0));
        dialog.clear();
        confirm(&mut h, id);
        assert_eq!(caret_tabs_of(h.state()), Some(vec![TabStop { pos: 144.0, align: TabAlign::Right, leader: TabLeader::None }]));

        // Unchanged, OK runs nothing; Clear All clears.
        let undo = h.state().session.undo_labels().len();
        let id = open_tabs(&mut h);
        confirm(&mut h, id);
        assert_eq!(h.state().session.undo_labels().len(), undo, "an unchanged OK is no undo step");
        let id = open_tabs(&mut h);
        h.state_mut().dialog_host.get_mut_by_id::<TabStopsHost>(id).expect("the dialog is hosted").inner_mut().clear_all();
        confirm(&mut h, id);
        assert!(caret_tabs_of(h.state()).is_none_or(|t| t.is_empty()));

        // The default interval, in points whatever the dialog shows.
        let mut result = TabStopsResult::default();
        let basis: Vec<TabStop> = Vec::new();
        result.default_interval = 72.0;
        assert_eq!(tabs_params(&basis, 36.0, &result), Some(json!({"default": 72.0})));
        assert_eq!(tabs_params(&basis, 72.0, &result), None);
    }
}
