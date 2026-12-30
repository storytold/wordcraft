//! Define New Multilevel List (Home › Paragraph › Multilevel List) and Track Changes Options
//! (Review › Tracking). Each fills a form from the session and ends in one command
//! (`list.define`, `review.trackingOptions`), so agents get the same result without the dialog.

use craft::behavior::{EditEvents, Selection, SelectionChange, keyed};
use craft::theme::variant::Tone;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, CollectionEvent, Politeness, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::DialogId;
use craft::ui::display::{Picture, PictureSize, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow, ThumbAspect, ThumbSize};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::primitives::{ContentPainterCx, TextRun};
use craft::ui::runtime::env::{Label, LengthUnits, UnitKind};
use craft::ui::sections::Section;
use craft::ui::style::TypeRole;
use craft::ui::text::{NumberField, TextField};
use egui::{Color32, Rect, Ui, pos2};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wordcraft_doc::section::NumFormat;
use wordcraft_engine::cmd::lists::{LEVELS, caret_list, level_json, levels_of};

use super::dialogs_para::{color_row, pick, radios, radios_in_section, srgba, word};
use super::host::{Asks, ChildAnswer, WordForm, open_form};
use crate::WordApp;
use crate::colors::{AutoFace, ColorFieldEmpty, Palette};
use crate::options::lengths;

/// Number styles a level can have: OOXML name and a sample.
const STYLES: [(&str, &str); 10] = [
    ("decimal", "1, 2, 3, …"),
    ("lowerLetter", "a, b, c, …"),
    ("upperLetter", "A, B, C, …"),
    ("lowerRoman", "i, ii, iii, …"),
    ("upperRoman", "I, II, III, …"),
    ("decimalZero", "01, 02, 03, …"),
    ("ordinal", "1st, 2nd, 3rd, …"),
    ("cardinalText", "One, Two, Three, …"),
    ("bullet", "•"),
    ("none", ""),
];

/// What follows a number, in the order of the Follow number with list.
const FOLLOWS: [&str; 3] = ["tab", "space", "nothing"];

/// How a number sits at its aligned-at position, in the order of the Number alignment radio group.
const ALIGNS: [&str; 3] = ["left", "center", "right"];

/// The range of a level's positions, points.
const POSITION_RANGE: std::ops::RangeInclusive<f64> = -720.0..=1584.0;

/// Opens Define New Multilevel List (`defineList`) or Track Changes Options (`trackChangesOptions`). `None` for
/// another name.
pub(crate) fn open(app: &mut WordApp, name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    match name {
        "defineList" => Some(open_form(app, parent, ListForm::read(app))),
        "trackChangesOptions" => Some(open_form(app, parent, TrackForm::read(app))),
        _ => None,
    }
}

/// The value a number field's events leave, `None` when they carry none.
fn edited(events: &EditEvents<Option<f64>>) -> Option<f64> {
    events.iter().filter_map(|e| e.value().copied().flatten()).next_back()
}

/// A length field of a level, points kept and shown in the interface unit; `enabled` false greys it.
fn length_field(ui: &mut Ui, salt: &'static str, label: Label, lengths: LengthUnits, points: &mut f32, enabled: bool) {
    let events = Field::new(label.clone())
        .id_salt(salt)
        .show(ui, |ui, _| {
            NumberField::length(label.clone(), Bind::given(Some(f64::from(*points))), lengths)
                .range(POSITION_RANGE)
                .enabled(enabled)
                .show(ui)
                .edit
                .events
        })
        .inner
        .unwrap_or_default();
    if let Some(v) = edited(&events) {
        *points = v as f32;
    }
}

/// A section of the dialog: a rule and `title` over a field group, so the section's fields share one label column.
fn section<R>(ui: &mut Ui, title: Label, mut body: impl FnMut(&mut Ui) -> R) -> Option<R> {
    Section::fixed(title.clone()).show(ui, |ui, _| FieldGroup::new(title.clone()).show(ui, |ui, _| body(ui)).inner).inner.flatten()
}

/// The points of one level kept and shown, stored points in the interface unit.
fn stored_points() -> LengthUnits {
    LengthUnits::new(UnitKind::Points, UnitKind::Points, 96.0)
}

/// One level of the Define New Multilevel List form. Positions are points.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelForm {
    pub text: String,
    pub format: String,
    pub start: u32,
    pub restart: bool,
    /// 1-based level it restarts after.
    pub restart_after: u8,
    /// Linked paragraph style id, empty for none.
    pub style: String,
    pub align: String,
    pub aligned_at: f32,
    pub indent_at: f32,
    pub follow: String,
    pub tab_on: bool,
    pub tab_at: f32,
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub legal: bool,
}

impl LevelForm {
    fn read(i: usize, v: &Value) -> LevelForm {
        let s = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_string();
        let f = |key: &str| v.get(key).and_then(Value::as_f64).map(|x| x as f32).filter(|x| x.is_finite());
        let restart_after = v.get("restartAfter").and_then(Value::as_u64);
        LevelForm {
            text: s("text"),
            format: s("format"),
            start: v.get("start").and_then(Value::as_u64).unwrap_or(1).min(32_767) as u32,
            restart: restart_after != Some(0),
            restart_after: restart_after.filter(|r| *r > 0).map(|r| r.min(8) as u8).unwrap_or(i as u8).max(1),
            style: s("style"),
            align: s("align"),
            aligned_at: f("alignedAt").unwrap_or(0.0),
            indent_at: f("indentAt").unwrap_or(0.0),
            follow: s("follow"),
            tab_on: f("tabAt").is_some(),
            tab_at: f("tabAt").or(f("indentAt")).unwrap_or(0.0),
            font: s("font"),
            bold: v.get("bold").and_then(Value::as_bool).unwrap_or(false),
            italic: v.get("italic").and_then(Value::as_bool).unwrap_or(false),
            legal: v.get("legal").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    /// The level as `list.define` takes it.
    pub fn params(&self, i: usize) -> Value {
        json!({
            "format": self.format,
            "text": self.text,
            "start": self.start,
            "restartAfter": if !self.restart { json!(0) } else if i > 0 && (self.restart_after as usize) < i { json!(self.restart_after) } else { Value::Null },
            "style": if self.style.is_empty() { Value::Null } else { json!(self.style) },
            "align": self.align,
            "alignedAt": self.aligned_at,
            "indentAt": self.indent_at,
            "follow": self.follow,
            "tabAt": if self.tab_on && self.follow == "tab" { json!(self.tab_at) } else { Value::Null },
            "font": if self.font.trim().is_empty() { Value::Null } else { json!(self.font.trim()) },
            "bold": self.bold,
            "italic": self.italic,
            "legal": self.legal,
        })
    }
}

/// The Define New Multilevel List form: nine levels and the one being edited.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListForm {
    pub levels: Vec<LevelForm>,
    pub level: usize,
    /// Paragraph styles a level can link to: (id, name).
    #[serde(skip)]
    pub styles: Vec<(String, String)>,
    /// The interface unit the positions are shown in, set by `read` because the body has no app.
    #[serde(skip, default = "stored_points")]
    lengths: LengthUnits,
}

impl Default for ListForm {
    fn default() -> Self {
        ListForm { levels: Vec::new(), level: 0, styles: Vec::new(), lengths: stored_points() }
    }
}

/// One level of the preview: what it shows and where.
#[derive(Clone, Debug)]
struct PreviewRow {
    sample: String,
    aligned_at: f32,
    indent_at: f32,
    align: String,
    follow: String,
}

impl ListForm {
    /// Starts from the caret's list, or from a new 1. a. i. list.
    pub fn read(app: &WordApp) -> ListForm {
        let s = &app.session;
        let levels =
            caret_list(s).and_then(|n| levels_of(s, n)).unwrap_or_else(|| wordcraft_doc::numbering::levels_for(wordcraft_doc::ListKind::Numbered));
        let levels = (0..LEVELS).map(|i| LevelForm::read(i, &levels.get(i).map(level_json).unwrap_or(Value::Null))).collect();
        let mut styles: Vec<(String, String)> = s
            .doc
            .styles
            .styles
            .iter()
            .filter(|st| st.kind == wordcraft_doc::StyleKind::Paragraph && !st.hidden)
            .map(|st| (st.id.clone(), st.name.clone()))
            .collect();
        styles.sort_by(|a, b| a.1.cmp(&b.1));
        ListForm { levels, level: 0, styles, lengths: lengths(s.units()) }
    }

    /// `list.define` parameters for the whole list.
    pub fn params(&self) -> Value {
        json!({"levels": self.levels.iter().enumerate().map(|(i, l)| l.params(i)).collect::<Vec<_>>()})
    }

    /// The number level `k` shows with every level at its start value, as in the preview.
    pub fn sample(&self, k: usize) -> String {
        let Some(l) = self.levels.get(k) else { return String::new() };
        match l.format.as_str() {
            "none" => return String::new(),
            "bullet" => return l.text.clone(),
            _ => {}
        }
        let mut out = String::new();
        let mut chars = l.text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '%'
                && let Some(d) = chars.peek().and_then(|d| d.to_digit(10))
            {
                chars.next();
                let j = (d as usize).saturating_sub(1).min(LEVELS - 1);
                let lv = self.levels.get(j);
                let fmt = if l.legal && j != k { NumFormat::Decimal } else { lv.map(|x| NumFormat::from_ooxml(&x.format)).unwrap_or_default() };
                out.push_str(&fmt.format(lv.map(|x| x.start).unwrap_or(1).max(1)));
            } else {
                out.push(c);
            }
        }
        out
    }

    /// The level list on the left and the preview of all nine levels on the right.
    fn level_row(&mut self, ui: &mut Ui) {
        let rows: Vec<PreviewRow> = (0..LEVELS)
            .filter_map(|k| {
                let l = self.levels.get(k)?;
                Some(PreviewRow {
                    sample: self.sample(k),
                    aligned_at: l.aligned_at,
                    indent_at: l.indent_at,
                    align: l.align.clone(),
                    follow: l.follow.clone(),
                })
            })
            .collect();
        let level = self.level;
        Row::new().show(ui, |ui, _| {
            Stack::new().show(ui, |ui, _| {
                Text::new(word(tl!("Click level to modify:"))).show(ui);
                let numbers: Vec<usize> = (0..LEVELS).collect();
                let source = keyed(&numbers, |at: &usize| *at);
                let events = List::new(word(tl!("Click level to modify:")))
                    .select(SelectMode::Single)
                    .natural_height(true)
                    .selection(Bind::given(Selection::single(level)))
                    .show_items(ui, &source, &mut |at, _| ListRow::new((*at + 1).to_string()))
                    .events;
                for event in events {
                    if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                        && let Some(chosen) = keys.last()
                    {
                        self.level = *chosen;
                    }
                }
            });
            Stack::new().show(ui, |ui, _| {
                Text::new(word(tl!("Preview"))).show(ui);
                Picture::painter(word(tl!("Preview")), ThumbAspect::new(5, 3), preview(rows.clone(), level))
                    .extent(PictureSize::Sample(ThumbSize::Large))
                    .show(ui);
            });
        });
    }
}

/// All nine levels, each number at its aligned-at position followed by a grey line of text at its text indent; the level
/// being edited at full strength and the others faded.
fn preview(rows: Vec<PreviewRow>, edited: usize) -> impl Fn(&ContentPainterCx, Rect) {
    move |cx: &ContentPainterCx, rect: Rect| {
        cx.data_shapes([
            egui::Shape::rect_filled(rect, 2.0, Color32::WHITE),
            egui::Shape::rect_stroke(rect, 2.0, egui::Stroke::new(1.0, Color32::from_gray(160)), egui::StrokeKind::Inside),
        ]);
        let row = rect.height() / LEVELS as f32;
        // Positions are points, scaled so 4.5 inches fit.
        let scale = (rect.width() - 16.0).max(1.0) / 324.0;
        let x_of = |points: f32| rect.left() + 8.0 + (points * scale).clamp(0.0, (rect.width() - 40.0).max(0.0));
        for (i, r) in rows.iter().enumerate() {
            let top = rect.top() + row * i as f32;
            let paint = |cx: &ContentPainterCx| {
                let run = TextRun::new(r.sample.clone()).role(TypeRole::Caption);
                let layout = cx.with_draw(|draw| draw.layout(&run, f32::INFINITY));
                let width = layout.size().x;
                let x = x_of(r.aligned_at);
                let number_x = match r.align.as_str() {
                    "center" => x - width / 2.0,
                    "right" => x - width,
                    _ => x,
                };
                let spare = if layout.galley.rows.len() <= 1 { (row - layout.size().y).max(0.0) } else { 0.0 };
                cx.data_shapes([egui::Shape::galley_with_override_text_color(
                    pos2(number_x, top + spare / 2.0),
                    layout.galley.clone(),
                    Color32::BLACK,
                )]);
                let text_x = match r.follow.as_str() {
                    "space" => number_x + width + 3.0,
                    "nothing" => number_x + width,
                    _ => x_of(r.indent_at).max(number_x + width + 2.0),
                };
                let bar = Rect::from_min_max(pos2(text_x, top + row / 2.0 - 2.0), pos2(rect.right() - 8.0, top + row / 2.0 + 2.0));
                if bar.width() > 0.0 {
                    let draw_bar = |cx: &ContentPainterCx| cx.data_shapes([egui::Shape::rect_filled(bar, 1.0, Color32::BLACK)]);
                    cx.faded(0.45, draw_bar);
                }
            };
            if i == edited {
                paint(cx);
            } else {
                cx.faded(0.5, paint);
            }
        }
    }
}

impl WordForm for ListForm {
    fn key(&self) -> &'static str {
        "defineList"
    }

    fn title(&self) -> Label {
        word(tl!("Define New Multilevel List"))
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        self.level_row(ui);
        let i = self.level.min(LEVELS - 1);
        let (styles, lengths) = (self.styles.clone(), self.lengths);
        let Some(l) = self.levels.get_mut(i) else { return true };
        section(ui, word(tl!("Number format")), |ui| number_format(ui, l, i, &styles));
        section(ui, word(tl!("Position")), |ui| position(ui, l, lengths));
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("list.define".to_string(), self.params())]
    }
}

/// The Number format part of a level: the number's text and style, what it restarts after, the linked style, the font
/// and legal numbering.
fn number_format(ui: &mut Ui, l: &mut LevelForm, i: usize, styles: &[(String, String)]) {
    Field::new(word(tl!("Enter formatting for number:"))).id_salt("number-text").show(ui, |ui, _| {
        TextField::new(word(tl!("Enter formatting for number:")), Bind::bound(&mut l.text)).show(ui);
    });
    let names: Vec<Label> = STYLES
        .iter()
        .map(|(_, sample)| match *sample {
            "" => word(tl!("None")),
            "•" => word(format!("• {}", tl!("Bullet"))),
            other => word(other),
        })
        .collect();
    let current = STYLES.iter().position(|(k, _)| *k == l.format);
    if let Some((k, _)) = pick(ui, "number-style", word(tl!("Number style for this level:")), &names, current, true).and_then(|at| STYLES.get(at)) {
        // A new style puts this level's number in the text if it had none (a bullet its character).
        if *k == "bullet" {
            l.text = "•".into();
        } else if l.format == "bullet" || !l.text.contains('%') {
            l.text = format!("%{}.", i + 1);
        }
        l.format = k.to_string();
    }
    let level_name = |n: usize| word(crate::i18n::fmt(tl!("Level {n}"), &[("n", &n.to_string())]));
    if i > 0 {
        let names: Vec<Label> = (1..=i).map(level_name).collect();
        if let Some(at) = pick(ui, "include-level", word(tl!("Include level number from:")), &names, None, true) {
            l.text.push_str(&format!("%{}", at + 1));
        }
    }
    let events = Field::new(word(tl!("Start at:")))
        .id_salt("start-at")
        .show(ui, |ui, _| NumberField::new(word(tl!("Start at:")), Bind::given(Some(f64::from(l.start)))).range(0.0..=32_767.0).show(ui).edit.events)
        .inner
        .unwrap_or_default();
    if let Some(v) = edited(&events) {
        l.start = v.round().clamp(0.0, 32_767.0) as u32;
    }
    if i > 0 {
        toggle(ui, word(tl!("Restart list after:")), &mut l.restart, true);
        let names: Vec<Label> = (1..=i).map(level_name).collect();
        let current = usize::from(l.restart_after).clamp(1, i) - 1;
        if let Some(at) = pick(ui, "restart-after", word(tl!("Restart list after:")), &names, Some(current), l.restart) {
            l.restart_after = (at + 1).min(8) as u8;
        }
    }
    let mut names: Vec<Label> = vec![word(tl!("(no style)"))];
    names.extend(styles.iter().map(|(_, name)| word(name)));
    let current = if l.style.is_empty() { Some(0) } else { styles.iter().position(|(id, _)| *id == l.style).map(|at| at + 1) };
    if let Some(at) = pick(ui, "link-style", word(tl!("Link level to style:")), &names, current, true) {
        l.style = at.checked_sub(1).and_then(|k| styles.get(k)).map(|(id, _)| id.clone()).unwrap_or_default();
    }
    Field::new(word(tl!("Font:"))).id_salt("font").show(ui, |ui, _| {
        TextField::new(word(tl!("Font:")), Bind::bound(&mut l.font)).show(ui);
    });
    toggle(ui, word(tl!("Bold")), &mut l.bold, true);
    toggle(ui, word(tl!("Italic")), &mut l.italic, true);
    toggle(ui, word(tl!("Legal style numbering")), &mut l.legal, true);
}

/// A check box over `on`.
fn toggle(ui: &mut Ui, label: Label, on: &mut bool, enabled: bool) {
    let mut now = *on;
    Checkbox::new(Bind::bound(&mut now)).label(label).enabled(enabled).show(ui);
    *on = now;
}

/// The Position part of a level: the number's alignment and position, the text indent and what follows the number.
fn position(ui: &mut Ui, l: &mut LevelForm, lengths: LengthUnits) {
    let names = [word(tl!("Left")), word(tl!("Center")), word(tl!("Right"))];
    let current = ALIGNS.iter().position(|a| *a == l.align).unwrap_or(0);
    if let Some(at) = radios(ui, word(tl!("Number alignment:")), &names, current) {
        l.align = ALIGNS.get(at).map(|a| a.to_string()).unwrap_or_default();
    }
    length_field(ui, "aligned-at", word(tl!("Aligned at:")), lengths, &mut l.aligned_at, true);
    length_field(ui, "indent-at", word(tl!("Text indent at:")), lengths, &mut l.indent_at, true);
    let names = [word(tl!("Tab character")), word(tl!("Space")), word(tl!("Nothing"))];
    let current = FOLLOWS.iter().position(|f| *f == l.follow).unwrap_or(0);
    if let Some(at) = pick(ui, "follow", word(tl!("Follow number with:")), &names, Some(current), true) {
        l.follow = FOLLOWS.get(at).map(|f| f.to_string()).unwrap_or_default();
    }
    let tab = l.follow == "tab";
    toggle(ui, word(tl!("Add tab stop at:")), &mut l.tab_on, tab);
    length_field(ui, "tab-at", word(tl!("Add tab stop at:")), lengths, &mut l.tab_at, tab && l.tab_on);
}

/// Track Changes Options (Review › Tracking): what markup shows and how revisions look.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackForm {
    pub comments: bool,
    pub ink: bool,
    pub insertions_deletions: bool,
    pub formatting: bool,
    pub balloons: String,
    pub comment_display: String,
    pub insert_mark: String,
    /// Hex, empty = by author.
    pub insert_color: String,
    pub delete_mark: String,
    pub delete_color: String,
    pub changed_lines: String,
    /// Hex, empty = automatic.
    pub changed_lines_color: String,
    pub track_formatting: bool,
    pub move_from_mark: String,
    /// Hex, empty = by author.
    pub move_from_color: String,
    pub move_to_mark: String,
    pub move_to_color: String,
    /// The authors a colour can be chosen for (#3362): the document's, the user, and anyone with a colour already.
    pub author_colors: Vec<AuthorColor>,
    /// Which of them the Author colors rows show.
    pub author_at: usize,
    /// The colours the colour fields offer, filled every pass by `prepare`.
    // PLAN: assumed `Palette` derives Clone, Debug, Default and PartialEq (ribbon-w11, S-L284)
    #[serde(skip)]
    palette: Palette,
}

/// One author of Track Changes Options › Author colors.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorColor {
    /// The name as the document records it (empty for changes that name nobody).
    pub author: String,
    /// Hex, empty = automatic.
    pub color: String,
    /// The saved colour, filled when the form is read and every pass by `prepare`: OK sends only the authors whose
    /// colour differs from it. `None` when it is not known (a `set_json_field` round trip drops a skipped field), and
    /// OK then sends the author's colour whatever it is, so a reset to Automatic is never lost.
    #[serde(skip)]
    was: Option<String>,
}

/// Why OK can't save an author's colour.
enum ColorFault {
    /// Not RRGGBB.
    Malformed,
    /// `review.authorColor` refuses it as too light for the page.
    TooLight,
}

impl AuthorColor {
    /// The name the form shows: a change that names nobody is by "Author", as on its balloon.
    fn shown(&self) -> Label {
        word(self.name())
    }

    fn name(&self) -> &str {
        if self.author.is_empty() { tl!("Author") } else { &self.author }
    }

    /// Whether OK has this author's colour to save.
    fn changed(&self) -> bool {
        self.was.as_deref() != Some(self.color.as_str())
    }

    /// What is wrong with the chosen colour, if `review.authorColor` would refuse it.
    fn fault(&self) -> Option<ColorFault> {
        if self.color.is_empty() {
            return None;
        }
        match wordcraft_doc::Rgb::parse(&self.color) {
            None => Some(ColorFault::Malformed),
            Some(c) if !wordcraft_engine::cmd::review::author_color_readable(c) => Some(ColorFault::TooLight),
            Some(_) => None,
        }
    }

    /// The refusal for this author's colour, naming the author: the form shows one author at a time.
    fn refusal(&self, fault: ColorFault) -> Label {
        let text = match fault {
            ColorFault::Malformed => tl!("The color for {author} is not a color. Choose one from the list."),
            ColorFault::TooLight => tl!("The color for {author} is too light to read on the page. Choose a darker color."),
        };
        word(crate::i18n::fmt(text, &[("author", self.name())]))
    }
}

/// The colour `author` has saved, as the form writes it: hex, empty = automatic.
fn saved_color(markup: &wordcraft_layout::display::MarkupOptions, author: &str) -> String {
    markup.author_colors.get(author).map(|c| c.hex()).unwrap_or_default()
}

impl TrackForm {
    pub fn read(app: &WordApp) -> TrackForm {
        let markup = &app.session.prefs.markup;
        let author_colors = wordcraft_engine::cmd::review::color_authors(&app.session.doc, markup, &app.session.author)
            .into_iter()
            .map(|author| {
                let color = saved_color(markup, &author);
                AuthorColor { author, was: Some(color.clone()), color }
            })
            .collect();
        let v = wordcraft_engine::cmd::review::tracking_json(&app.session.prefs.markup);
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let c = |k: &str| wordcraft_doc::Rgb::parse(&s(k)).map(|c| c.hex()).unwrap_or_default();
        let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(true);
        TrackForm {
            comments: b("comments"),
            ink: b("ink"),
            insertions_deletions: b("insertionsDeletions"),
            formatting: b("formatting"),
            balloons: s("balloons"),
            comment_display: s("commentDisplay"),
            insert_mark: s("insertMark"),
            insert_color: c("insertColor"),
            delete_mark: s("deleteMark"),
            delete_color: c("deleteColor"),
            changed_lines: s("changedLines"),
            changed_lines_color: c("changedLinesColor"),
            track_formatting: b("trackFormatting"),
            move_from_mark: s("moveFromMark"),
            move_from_color: c("moveFromColor"),
            move_to_mark: s("moveToMark"),
            move_to_color: c("moveToColor"),
            author_colors,
            author_at: 0,
            palette: Palette::default(),
        }
    }

    /// `review.trackingOptions` parameters.
    pub fn params(&self) -> Value {
        let or = |c: &str, auto: &str| if c.is_empty() { auto.to_string() } else { c.to_string() };
        json!({
            "comments": self.comments,
            "ink": self.ink,
            "insertionsDeletions": self.insertions_deletions,
            "formatting": self.formatting,
            "balloons": self.balloons,
            "commentDisplay": self.comment_display,
            "insertMark": self.insert_mark,
            "insertColor": or(&self.insert_color, "byAuthor"),
            "deleteMark": self.delete_mark,
            "deleteColor": or(&self.delete_color, "byAuthor"),
            "changedLines": self.changed_lines,
            "changedLinesColor": or(&self.changed_lines_color, "auto"),
            "trackFormatting": self.track_formatting,
            "moveFromMark": self.move_from_mark,
            "moveFromColor": or(&self.move_from_color, "byAuthor"),
            "moveToMark": self.move_to_mark,
            "moveToColor": or(&self.move_to_color, "byAuthor"),
        })
    }

    /// The `review.authorColor` parameters of each author whose colour the form changed: the authors going back to
    /// Automatic first, so one OK can give an author's place among the `MAX_AUTHOR_COLORS` to another. A colour the
    /// command would refuse is never sent: `check` refuses a changed one first, and one that was saved that way is
    /// not the form's to save again.
    pub fn author_params(&self) -> Vec<Value> {
        let changed = || self.author_colors.iter().filter(|a| a.changed() && a.fault().is_none());
        let resets = changed().filter(|a| a.color.is_empty()).map(|a| json!({"author": a.author, "color": "auto"}));
        let choices = changed().filter(|a| !a.color.is_empty()).map(|a| json!({"author": a.author, "color": a.color}));
        resets.chain(choices).collect()
    }
}

/// How insertions (and moved text where it went) can be marked: (value, label).
const INSERT_MARKS: &[(&str, &str)] = &[
    ("underline", "Underline"),
    ("doubleUnderline", "Double Underline"),
    ("bold", "Bold"),
    ("italic", "Italic"),
    ("strikethrough", "Strikethrough"),
    ("colorOnly", "Color only"),
    ("none", "None"),
];

/// How deletions (and the place moved text was taken from) can be marked, in Word for Mac's
/// order: (value, label).
const DELETE_MARKS: &[(&str, &str)] = &[
    ("none", "(none)"),
    ("colorOnly", "Color only"),
    ("bold", "Bold"),
    ("italic", "Italic"),
    ("underline", "Underline"),
    ("doubleUnderline", "Double Underline"),
    ("strikethrough", "Strikethrough"),
    ("hidden", "Hidden"),
    ("caret", "^"),
    ("hash", "#"),
    ("doubleStrikethrough", "Double Strikethrough"),
];

/// How moved text is marked where it went, in Word for Mac's order: (value, label).
const MOVE_TO_MARKS: &[(&str, &str)] = &[
    ("none", "(none)"),
    ("colorOnly", "Color only"),
    ("bold", "Bold"),
    ("italic", "Italic"),
    ("underline", "Underline"),
    ("doubleUnderline", "Double Underline"),
    ("strikethrough", "Strikethrough"),
];

/// The balloon choices, the comment display choices and the changed-line choices: (value, label).
const BALLOONS: &[(&str, &str)] = &[
    ("revisions", "Show revisions in balloons"),
    ("inline", "Show all revisions inline"),
    ("commentsAndFormatting", "Show only comments and formatting in balloons"),
];
const COMMENT_DISPLAYS: &[(&str, &str)] = &[("margin", "In the margin"), ("selected", "Only for the selected text")];
const CHANGED_LINES: &[(&str, &str)] = &[("outside", "Outside border"), ("left", "Left border"), ("right", "Right border"), ("none", "None")];

/// The choice `value` of `options` ((value, label)) as the index of a drop-down or radio group over their labels.
fn index_of(options: &[(&str, &str)], value: &str) -> Option<usize> {
    options.iter().position(|(v, _)| *v == value)
}

fn labels(options: &[(&str, &str)]) -> Vec<Label> {
    options.iter().map(|(_, text)| word(tl!(text))).collect()
}

/// A drop-down over `options` setting `value`.
fn choose(ui: &mut Ui, salt: &'static str, label: Label, options: &[(&str, &str)], value: &mut String) {
    if let Some((v, _)) = pick(ui, salt, label, &labels(options), index_of(options, value), true).and_then(|at| options.get(at)) {
        *value = v.to_string();
    }
}

/// A radio group over `options` setting `value`.
fn choose_radio(ui: &mut Ui, label: Label, options: &[(&str, &str)], value: &mut String) {
    let current = index_of(options, value).unwrap_or(0);
    if let Some((v, _)) = radios_in_section(ui, label, &labels(options), current).and_then(|at| options.get(at)) {
        *value = v.to_string();
    }
}

impl WordForm for TrackForm {
    fn key(&self) -> &'static str {
        "trackChangesOptions"
    }

    fn title(&self) -> Label {
        word(tl!("Track Changes Options"))
    }

    // PLAN: assumed `WordForm::prepare(&mut self, &WordApp)` and `Palette::of(app)` (dialogs-w13 S-L283, ribbon-w11 S-L284)
    fn prepare(&mut self, app: &WordApp) {
        self.palette = Palette::of(app);
        for author in &mut self.author_colors {
            author.was = Some(saved_color(&app.session.prefs.markup, &author.author));
        }
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, asks: &mut Vec<Asks>) -> bool {
        let palette = self.palette.clone();
        let by_author = |name: &str| ColorFieldEmpty::Automatic {
            label: word(name),
            value: "",
            face: AutoFace::Several((0..3).map(|k| srgba(wordcraft_layout::display::revision_color(k))).collect()),
        };
        let automatic = ColorFieldEmpty::Automatic {
            label: word(tl!("Automatic")),
            value: "",
            face: AutoFace::One(srgba(wordcraft_layout::display::CHANGE_BAR)),
        };
        section(ui, word(tl!("Show")), |ui| {
            toggle(ui, word(tl!("Comments")), &mut self.comments, true);
            toggle(ui, word(tl!("Ink")), &mut self.ink, true);
            toggle(ui, word(tl!("Insertions and Deletions")), &mut self.insertions_deletions, true);
            toggle(ui, word(tl!("Formatting")), &mut self.formatting, true);
        });
        section(ui, word(tl!("Balloons")), |ui| choose_radio(ui, word(tl!("Balloons")), BALLOONS, &mut self.balloons));
        section(ui, word(tl!("Comments")), |ui| choose_radio(ui, word(tl!("Comments")), COMMENT_DISPLAYS, &mut self.comment_display));
        section(ui, word(tl!("Advanced")), |ui| {
            choose(ui, "insert-mark", word(tl!("Insertions:")), INSERT_MARKS, &mut self.insert_mark);
            color_row(ui, "insert", &word(tl!("Color:")), &mut self.insert_color, &by_author(tl!("By author")), &palette, asks);
            choose(ui, "delete-mark", word(tl!("Deletions:")), DELETE_MARKS, &mut self.delete_mark);
            color_row(ui, "delete", &word(tl!("Color:")), &mut self.delete_color, &by_author(tl!("By author")), &palette, asks);
            choose(ui, "changed-lines", word(tl!("Changed lines:")), CHANGED_LINES, &mut self.changed_lines);
            color_row(ui, "lines", &word(tl!("Color:")), &mut self.changed_lines_color, &automatic, &palette, asks);
        });
        section(ui, word(tl!("Moves")), |ui| {
            choose(ui, "move-from-mark", word(tl!("Moved from:")), DELETE_MARKS, &mut self.move_from_mark);
            color_row(ui, "moveFrom", &word(tl!("Color:")), &mut self.move_from_color, &by_author(tl!("By author")), &palette, asks);
            choose(ui, "move-to-mark", word(tl!("Moved to:")), MOVE_TO_MARKS, &mut self.move_to_mark);
            color_row(ui, "moveTo", &word(tl!("Color:")), &mut self.move_to_color, &by_author(tl!("By author")), &palette, asks);
        });
        // Author colors: one author at a time, so the form stays as short with fifty reviewers as with two.
        let mut readable = true;
        section(ui, word(tl!("Author colors")), |ui| {
            let names: Vec<Label> = self.author_colors.iter().map(AuthorColor::shown).collect();
            let at = self.author_at.min(names.len().saturating_sub(1));
            if let Some(picked) = pick(ui, "author-name", word(tl!("Author:")), &names, Some(at), !names.is_empty()) {
                self.author_at = picked;
            }
            if let Some(author) = self.author_colors.get_mut(self.author_at) {
                color_row(ui, "author", &word(tl!("Author color:")), &mut author.color, &by_author(tl!("Automatic")), &palette, asks);
            }
            // Every colour OK would send is checked, not only the one shown; a colour that was saved unusable (by
            // hand, or under another floor) is not sent, so it does not hold up the other options.
            if let Some((author, fault)) = self.author_colors.iter().filter(|a| a.changed()).find_map(|a| Some((a, a.fault()?))) {
                readable = false;
                Notice::new(Tone::Bad, author.refusal(fault)).layout(NoticeLayout::Inline).announce(Politeness::Assertive).show(ui);
            }
        });
        toggle(ui, word(tl!("Track formatting")), &mut self.track_formatting, true);
        readable
    }

    /// Refuses what `review.authorColor` would refuse, against the saved colours as they are now, before
    /// `review.trackingOptions` runs: a failed command puts the document back but not the preferences, so a refusal
    /// part-way would leave the other options and the earlier authors' colours saved.
    fn check(&self, app: &WordApp) -> Result<(), Label> {
        // The list names each author once as the form makes it; one set as a field value may not. An author named
        // twice would be sent twice, a reset and a colour in the order of `author_params`, not the list's.
        let mut named = std::collections::BTreeSet::new();
        if let Some(twice) = self.author_colors.iter().find(|a| !named.insert(a.author.as_str())) {
            let text = tl!("{author} is in the author colors more than once. Name each author once.");
            return Err(word(crate::i18n::fmt(text, &[("author", twice.name())])));
        }
        let saved = &app.session.prefs.markup.author_colors;
        let mut after: std::collections::BTreeSet<&str> = saved.keys().map(String::as_str).collect();
        for author in &self.author_colors {
            if author.color.is_empty() {
                after.remove(author.author.as_str());
                continue;
            }
            after.insert(&author.author);
            if author.color != saved_color(&app.session.prefs.markup, &author.author)
                && let Some(fault) = author.fault()
            {
                return Err(author.refusal(fault));
            }
        }
        // As the command counts: a new author needs a free place once the resets have run.
        let most = wordcraft_engine::cmd::review::MAX_AUTHOR_COLORS;
        let adds = self.author_colors.iter().any(|a| !a.color.is_empty() && !saved.contains_key(&a.author));
        if adds && after.len() > most {
            let text = tl!("{n} authors already have a color of their own. Set one back to Automatic first.");
            return Err(word(crate::i18n::fmt(text, &[("n", &most.to_string())])));
        }
        Ok(())
    }

    fn commands(&self) -> Vec<(String, Value)> {
        let mut commands = vec![("review.trackingOptions".to_string(), self.params())];
        commands.extend(self.author_params().into_iter().map(|params| ("review.authorColor".to_string(), params)));
        commands
    }

    fn answer(&mut self, answer: ChildAnswer) {
        if let ChildAnswer::Color { field, hex } = answer {
            match field {
                "insert" => self.insert_color = hex,
                "delete" => self.delete_color = hex,
                "lines" => self.changed_lines_color = hex,
                "moveFrom" => self.move_from_color = hex,
                "moveTo" => self.move_to_color = hex,
                "author" => {
                    if let Some(author) = self.author_colors.get_mut(self.author_at) {
                        author.color = hex;
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_engine::Session;

    use super::super::host::FormHost;
    use super::super::host::testing::{confirm, harness};
    use super::{DELETE_MARKS, INSERT_MARKS, ListForm, MOVE_TO_MARKS, TrackForm};
    use crate::{Services, WordApp};

    fn app() -> WordApp {
        WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default())
    }

    /// The id of the open dialog `key`: the one the command opened (a command that answers `pending` has
    /// handled its request, so the dialog is already open and a second `open` would stack another on it).
    fn opened(app: &WordApp, key: &str) -> craft::ui::dialog::DialogId {
        app.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some(key)).map(|d| d.id).expect("the command opened the dialog")
    }

    /// #328: the ribbon opens Define New Multilevel List; OK defines the list and numbers the
    /// paragraph. Scripts without levels get an error, never the dialog.
    #[test]
    fn define_new_multilevel_list_opens_from_the_ribbon_and_applies() {
        let mut h = harness(app());
        h.state_mut().run("text.insert", json!({"text": "Intro"})).unwrap();
        assert_eq!(h.state_mut().run("list.define", json!({})).unwrap(), json!({"pending": "defineList"}));
        let id = opened(h.state(), "defineList");
        h.run_steps(2);
        let form = h.state_mut().dialog_host.get_mut_by_id::<FormHost<ListForm>>(id).expect("the form is hosted").form_mut();
        assert_eq!((form.levels.len(), form.sample(0), form.sample(1)), (9, "1.".to_string(), "a.".to_string()));
        form.levels[0].text = "Part %1:".into();
        form.levels[0].format = "upperRoman".into();
        form.levels[1].text = "%1.%2".into();
        form.levels[1].legal = true;
        assert_eq!((form.sample(0), form.sample(1)), ("Part I:".to_string(), "1.a".to_string()), "legal shows levels above in digits");
        confirm(&mut h, id);
        let got = h.state_mut().session.run("list.get", &json!({})).unwrap();
        assert_eq!((got["levels"][0]["text"].as_str(), got["levels"][0]["format"].as_str()), (Some("Part %1:"), Some("upperRoman")));
        // Opening it again starts from the caret's list.
        assert_eq!(h.state_mut().run("list.define", json!({})).unwrap(), json!({"pending": "defineList"}));
        let id = opened(h.state(), "defineList");
        h.run_steps(2);
        assert_eq!(h.state_mut().dialog_host.get_mut_by_id::<FormHost<ListForm>>(id).expect("the form is hosted").form().sample(0), "Part I:");
        let mut b = app();
        assert!(b.execute("list.define", json!({})).is_err());
        assert!(b.dialog_host.is_empty());
    }

    /// #328: the Tracking group's launcher opens Track Changes Options; OK changes the per-user
    /// preference that is saved with the interface settings.
    #[test]
    fn track_changes_options_open_from_the_launcher_and_persist() {
        let mut h = harness(app());
        assert_eq!(h.state_mut().run("review.trackingOptions", json!({})).unwrap(), json!({"pending": "trackChangesOptions"}));
        let id = opened(h.state(), "trackChangesOptions");
        h.run_steps(2);
        let form = h.state_mut().dialog_host.get_mut_by_id::<FormHost<TrackForm>>(id).expect("the form is hosted").form_mut();
        assert_eq!((form.insert_mark.as_str(), form.balloons.as_str(), form.insert_color.as_str()), ("underline", "commentsAndFormatting", ""));
        assert_eq!(form.comment_display, "margin", "comments stay in the margin, as in Word, unless chosen otherwise (#1055)");
        form.comment_display = "selected".into();
        form.insert_mark = "doubleUnderline".into();
        form.changed_lines = "right".into();
        form.changed_lines_color = "FF0000".into();
        confirm(&mut h, id);
        let a = h.state_mut();
        let m = &a.session.prefs.markup;
        assert_eq!(m.insert_mark, wordcraft_layout::display::InsertMark::DoubleUnderline);
        assert_eq!(m.comment_display, wordcraft_layout::display::CommentDisplay::Selected);
        assert_eq!(m.changed_lines_color, Some(wordcraft_doc::Rgb(0xFF, 0, 0)));
        // Saved and restored with the preferences.
        // PLAN: the round trip reads `Prefs` once shell-w13 lands it; the lines stay `prefs()`/`apply_prefs` until then.
        let saved = a.prefs();
        let mut b = app();
        b.apply_prefs(saved);
        assert_eq!(b.session.prefs.markup.changed_lines, wordcraft_layout::display::ChangeBar::Right);
    }

    /// Each colour of Track Changes Options shows its "Color:" label, and its picker starts where the drop-down above
    /// it starts, as the other rows of the form do.
    #[test]
    fn track_changes_options_colours_are_labelled_and_line_up_with_their_marks() {
        let mut h = harness(app());
        h.state_mut().run("review.trackingOptions", json!({})).unwrap();
        h.run_steps(2);
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable as _;
        assert_eq!(h.query_all_by_role_and_label(Role::Label, "Color:").count(), 5, "every colour row draws its label");
        // The label describes the picker rather than naming it, so the split button still speaks its colour.
        assert_eq!(h.query_all_by_role_and_label(Role::Button, "Color:").count(), 0, "no colour button is named just \"Color:\"");
        assert!(h.query_all_by_role_and_label(Role::Button, "Color: Automatic").next().is_some(), "the Changed lines colour speaks its colour");
        // The first "By author" picker is the Insertions colour row's.
        let picker = h.query_all_by_role_and_label(Role::Button, "Color: By author").next().expect("the Insertions colour").rect().min.x;
        let mark = h.get_by_label("Insertions:").rect().min.x;
        assert!((picker - mark).abs() < 1.0, "the Insertions colour picker starts at {picker}, its drop-down at {mark}");
    }

    /// Gap #5: the Moves rows (Moved from / Moved to: mark and colour) start at green double
    /// strikethrough and double underline, and OK applies them. There is no Track moves
    /// checkbox (as in Word for Mac), so OK leaves the document's setting alone.
    #[test]
    fn track_changes_options_moves_rows_apply_marks_and_colours() {
        use wordcraft_layout::display::{DeleteMark, InsertMark, MOVE_COLOR};
        let mut h = harness(app());
        h.state_mut().session.run("review.trackingOptions", &json!({"trackMoves": false})).unwrap();
        let id = crate::dialogs::open(h.state_mut(), "trackChangesOptions", &json!({})).expect("the dialog opens");
        h.run_steps(2);
        let form = h.state_mut().dialog_host.get_mut_by_id::<FormHost<TrackForm>>(id).expect("the form is hosted").form_mut();
        assert_eq!(
            (form.move_from_mark.as_str(), form.move_from_color.clone(), form.move_to_mark.as_str(), form.move_to_color.clone()),
            ("doubleStrikethrough", MOVE_COLOR.hex(), "doubleUnderline", MOVE_COLOR.hex())
        );
        form.move_from_mark = "strikethrough".into();
        form.move_from_color = "FF0000".into();
        form.move_to_mark = "bold".into();
        form.move_to_color = String::new();
        assert!(form.params().get("trackMoves").is_none(), "{}", form.params());
        confirm(&mut h, id);
        let a = h.state_mut();
        let m = &a.session.prefs.markup;
        assert_eq!((m.move_from_mark, m.move_from_color), (DeleteMark::Strikethrough, Some(wordcraft_doc::Rgb(0xFF, 0, 0))));
        assert_eq!((m.move_to_mark, m.move_to_color), (InsertMark::Bold, None), "empty = by author");
        assert!(!a.session.doc.settings.track_moves, "the document setting is untouched");
    }

    /// Gap #5: every mark the Insertions, Deletions, Moved from and Moved to lists offer is one the engine
    /// parses and `review.trackingOptions` accepts, so no choice of the dialog fails on OK.
    #[test]
    fn track_changes_options_mark_lists_follow_word() {
        use wordcraft_layout::display::{DeleteMark, InsertMark};
        assert!(DELETE_MARKS.iter().all(|(v, _)| DeleteMark::parse(v).is_some()));
        assert!(MOVE_TO_MARKS.iter().chain(INSERT_MARKS).all(|(v, _)| InsertMark::parse(v).is_some()));
        let mut a = app();
        for (v, _) in DELETE_MARKS {
            a.run("review.trackingOptions", json!({"deleteMark": v, "moveFromMark": v})).unwrap();
        }
        for (v, _) in INSERT_MARKS {
            a.run("review.trackingOptions", json!({"insertMark": v})).unwrap();
        }
        for (v, _) in MOVE_TO_MARKS {
            a.run("review.trackingOptions", json!({"moveToMark": v})).unwrap();
        }
    }

    /// #7325: the Define New Multilevel List dialog preview renders an opaque white paper sheet
    /// with a crisp stroke outline across both Light and Dark themes, and renders level samples
    /// and text bars in fixed dark ink.
    #[test]
    fn define_new_multilevel_list_preview_opaque_paper_in_both_themes() {
        use egui::epaint::ClippedShape;

        fn collect_shapes<'a>(shapes: &'a [ClippedShape], out: &mut Vec<&'a egui::Shape>) {
            for clipped in shapes {
                fn walk<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
                    match shape {
                        egui::Shape::Vec(children) => {
                            for child in children {
                                walk(child, out);
                            }
                        }
                        other => out.push(other),
                    }
                }
                walk(&clipped.shape, out);
            }
        }

        for theme in ["light", "dark"] {
            let mut a = app();
            a.run("ui.theme", json!({"value": theme})).unwrap();
            let mut h = harness(a);
            assert_eq!(h.state_mut().run("list.define", json!({})).unwrap(), json!({"pending": "defineList"}));
            h.run_steps(2);

            // The sheet fills the Preview image's rect, which is larger than the 80 × 48 icon-side thumbnail it once
            // shrank to (#7977).
            let preview = egui_kittest::kittest::Queryable::get_by_role_and_label(&h, egui::accesskit::Role::Image, "Preview").rect();
            assert!(preview.width() > 80.0 && preview.height() > 48.0, "{theme}: the preview is {preview:?}");
            let is_sheet = |r: egui::Rect| (r.width() - preview.width()).abs() <= 2.0 && (r.height() - preview.height()).abs() <= 2.0;

            let mut shapes = Vec::new();
            collect_shapes(&h.output().shapes, &mut shapes);

            // Verify the preview paper sheet is painted as an opaque white rect
            let white_rects: Vec<_> = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Rect(r) if r.fill == egui::Color32::WHITE && is_sheet(r.rect) => Some(r),
                    _ => None,
                })
                .collect();
            assert!(!white_rects.is_empty(), "{theme}: preview sheet must have an opaque white paper background");

            // Verify crisp stroke border (StrokeKind::Inside with gray 160)
            let stroke_rects: Vec<_> = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Rect(r) if r.stroke.color == egui::Color32::from_gray(160) && is_sheet(r.rect) => Some(r),
                    _ => None,
                })
                .collect();
            assert!(!stroke_rects.is_empty(), "{theme}: preview sheet must have a crisp stroke border");

            // Verify sample text has black override text color in both themes
            let black_text_samples: Vec<_> = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Text(t) if t.override_text_color == Some(egui::Color32::BLACK) => Some(t),
                    _ => None,
                })
                .collect();
            assert!(!black_text_samples.is_empty(), "{theme}: preview text samples must override text color with black");
        }
    }

    /// #3362: Author colors offers the document's authors by name; the colour chosen for one is saved for that author
    /// alone, and a colour too light to read on the page says so and is not saved.
    #[test]
    fn track_changes_options_author_colours_are_saved_for_the_chosen_author() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable as _;
        let mut a = app();
        a.session.run("document.setText", &json!({"text": "base"})).unwrap();
        a.session.run("review.trackChanges", &json!({"value": true})).unwrap();
        for who in ["Ana", "Ben"] {
            a.session.author = who.into();
            a.session.run("caret.docStart", &json!({})).unwrap();
            a.session.run("text.insert", &json!({"text": "new "})).unwrap();
        }
        let mut h = harness(a);
        let id = crate::dialogs::open(h.state_mut(), "trackChangesOptions", &json!({})).expect("the dialog opens");
        h.run_steps(2);
        // The rows are there for a screen reader: the author drop-down by its label, the colour speaking its choice.
        assert!(h.query_by_label("Author:").is_some(), "the author drop-down is labelled");
        assert!(h.query_all_by_role_and_label(Role::Button, "Author color: Automatic").next().is_some(), "the colour speaks its choice");
        let form = h.state_mut().dialog_host.get_mut_by_id::<FormHost<TrackForm>>(id).expect("the form is hosted").form_mut();
        let at = |form: &TrackForm, who: &str| form.author_colors.iter().position(|a| a.author == who).expect("the document's author is offered");
        let (ana, ben) = (at(form, "Ana"), at(form, "Ben"));
        assert!(form.author_colors.iter().all(|a| a.color.is_empty()), "nobody has a colour of their own yet");
        // Too light: the form says why and OK saves nothing.
        form.author_at = ana;
        form.author_colors[ana].color = "FFFF00".into();
        h.run_steps(2);
        assert!(h.query_all_by_label_contains("too light to read").next().is_some(), "the refusal is shown");
        confirm(&mut h, id);
        assert!(h.state().session.prefs.markup.author_colors.is_empty(), "an unreadable colour is not saved");
        // A readable colour for Ben; Ana goes back to automatic.
        let form = h.state_mut().dialog_host.get_mut_by_id::<FormHost<TrackForm>>(id).expect("the form is still open").form_mut();
        form.author_colors[ana].color = String::new();
        form.author_at = ben;
        form.author_colors[ben].color = "800020".into();
        h.run_steps(2);
        confirm(&mut h, id);
        let saved = &h.state().session.prefs.markup.author_colors;
        assert_eq!(saved.iter().map(|(a, c)| (a.as_str(), c.hex())).collect::<Vec<_>>(), [("Ben", "800020".to_string())]);
        // Saved and restored with the preferences, and shown again when the dialog reopens.
        let prefs = h.state_mut().prefs();
        let mut b = app();
        b.apply_prefs(prefs);
        assert_eq!(b.session.prefs.markup.author_colors, h.state().session.prefs.markup.author_colors);
        let again = TrackForm::read(h.state());
        assert_eq!(again.author_colors[at(&again, "Ben")].color, "800020");
    }

    /// Track Changes Options open over `a`, after the passes that show it.
    fn track_options(a: WordApp) -> (egui_kittest::Harness<'static, WordApp>, craft::ui::dialog::DialogId) {
        let mut h = harness(a);
        let id = crate::dialogs::open(h.state_mut(), "trackChangesOptions", &json!({})).expect("the dialog opens");
        h.run_steps(2);
        (h, id)
    }

    fn track_form<'a>(h: &'a mut egui_kittest::Harness<'static, WordApp>, id: craft::ui::dialog::DialogId) -> &'a mut TrackForm {
        h.state_mut().dialog_host.get_mut_by_id::<FormHost<TrackForm>>(id).expect("the form is open").form_mut()
    }

    fn set_field(h: &mut egui_kittest::Harness<'static, WordApp>, id: craft::ui::dialog::DialogId, field: &str, value: serde_json::Value) {
        let ctx = h.ctx.clone();
        h.state_mut().dialog_host.set_json_field(&ctx, id, field, value).expect("the dialog has the field");
    }

    fn saved_colors(h: &egui_kittest::Harness<'static, WordApp>) -> Vec<(String, String)> {
        h.state().session.prefs.markup.author_colors.iter().map(|(a, c)| (a.clone(), c.hex())).collect()
    }

    /// An author set back to Automatic through a dialog field (as the control channel and agents set them) is saved
    /// that way, with or without a pass of the dialog before OK.
    #[test]
    fn track_changes_options_saves_a_reset_made_through_a_dialog_field() {
        let mut a = app();
        for (who, color) in [("Ana", "004080"), ("Ben", "800020")] {
            a.session.run("review.authorColor", &json!({"author": who, "color": color})).unwrap();
        }
        let (mut h, id) = track_options(a);
        set_field(&mut h, id, "ink", json!(false));
        set_field(&mut h, id, "authorColors", json!([{"author": "Ana", "color": "004080"}, {"author": "Ben", "color": ""}]));
        confirm(&mut h, id);
        assert_eq!(saved_colors(&h), [("Ana".to_string(), "004080".to_string())]);
    }

    /// A colour that was saved too light to read (a preferences file edited by hand) does not hold up OK for the other
    /// options, and the notice for a colour chosen too light names its author, who may not be the one shown.
    #[test]
    fn track_changes_options_ok_is_held_only_by_a_colour_it_would_save() {
        use egui_kittest::kittest::Queryable as _;
        let mut a = app();
        a.session.author = "Ben".into();
        a.session.prefs.markup.author_colors.insert("Ana".into(), wordcraft_doc::Rgb(0xFF, 0xFF, 0x00));
        let comments = a.session.prefs.markup.comments;
        let (mut h, id) = track_options(a);
        assert!(h.query_all_by_label_contains("too light to read").next().is_none(), "a colour nobody chose here is not refused");
        let form = track_form(&mut h, id);
        let at = |form: &TrackForm, who: &str| form.author_colors.iter().position(|a| a.author == who).expect("the author is offered");
        let (ana, ben) = (at(form, "Ana"), at(form, "Ben"));
        form.author_at = ana;
        form.author_colors[ben].color = "FFFF00".into();
        h.run_steps(2);
        assert!(h.query_all_by_label_contains("Ben is too light to read").next().is_some(), "the notice names the author");
        let form = track_form(&mut h, id);
        form.author_colors[ben].color = String::new();
        form.comments = !comments;
        h.run_steps(2);
        confirm(&mut h, id);
        assert_eq!(h.state().session.prefs.markup.comments, !comments, "the other options are saved");
        assert_eq!(saved_colors(&h), [("Ana".to_string(), "FFFF00".to_string())], "the colour nobody touched stays as it was");
    }

    /// With every place for an author's own colour taken, OK for one more author is refused before anything is saved;
    /// giving a place back in the same OK makes room, wherever the two authors stand in the list.
    #[test]
    fn track_changes_options_saves_nothing_when_no_more_authors_can_have_a_colour() {
        let most = wordcraft_engine::cmd::review::MAX_AUTHOR_COLORS;
        let mut a = app();
        a.session.author = "Ben".into();
        for n in 0..most {
            a.session.prefs.markup.author_colors.insert(format!("Reviewer {n}"), wordcraft_doc::Rgb(0x80, 0x00, 0x20));
        }
        let before = a.session.prefs.markup.clone();
        let (mut h, id) = track_options(a);
        let at = |form: &TrackForm, who: &str| form.author_colors.iter().position(|a| a.author == who).expect("the author is offered");
        let form = track_form(&mut h, id);
        let (ben, other) = (at(form, "Ben"), at(form, "Reviewer 0"));
        assert!(ben < other, "the new author comes before the one who makes room");
        form.comments = !before.comments;
        form.author_colors[ben].color = "004080".into();
        h.run_steps(2);
        confirm(&mut h, id);
        assert!(h.state().session.prefs.markup == before, "a refused OK saves none of the form");
        let form = track_form(&mut h, id);
        form.author_colors[other].color = String::new();
        h.run_steps(2);
        confirm(&mut h, id);
        let after = &h.state().session.prefs.markup;
        assert_eq!(after.comments, !before.comments);
        assert_eq!(after.author_colors.len(), most);
        assert!(after.author_colors.contains_key("Ben") && !after.author_colors.contains_key("Reviewer 0"));
    }

    /// A colour that is not one, set through a dialog field, is refused before the other options are saved.
    #[test]
    fn track_changes_options_saves_nothing_with_a_colour_that_is_not_one() {
        use egui_kittest::kittest::Queryable as _;
        let a = app();
        let before = a.session.prefs.markup.clone();
        let (mut h, id) = track_options(a);
        set_field(&mut h, id, "comments", json!(!before.comments));
        set_field(&mut h, id, "authorColors", json!([{"author": "Ben", "color": "maroon"}]));
        confirm(&mut h, id);
        assert!(h.state().session.prefs.markup == before, "a refused OK saves none of the form");
        assert!(h.query_all_by_label_contains("Ben is not a color").next().is_some(), "the form says which colour and why");
    }

    /// A field value that names an author twice is refused whole. With every place taken, a reset of that author
    /// would make room for another one and the author's second entry would then take a place that is not there,
    /// after the other options were saved.
    #[test]
    fn track_changes_options_saves_nothing_when_an_author_is_named_twice() {
        let most = wordcraft_engine::cmd::review::MAX_AUTHOR_COLORS;
        let mut a = app();
        a.session.author = "Ben".into();
        for n in 0..most {
            a.session.prefs.markup.author_colors.insert(format!("Reviewer {n}"), wordcraft_doc::Rgb(0x80, 0x00, 0x20));
        }
        let before = a.session.prefs.markup.clone();
        let (mut h, id) = track_options(a);
        set_field(&mut h, id, "comments", json!(!before.comments));
        let twice = json!([{"author": "Ben", "color": "004080"}, {"author": "Reviewer 0", "color": "004080"}, {"author": "Reviewer 0", "color": ""}]);
        set_field(&mut h, id, "authorColors", twice);
        h.run_steps(2);
        confirm(&mut h, id);
        assert!(h.state().session.prefs.markup == before, "a refused OK saves none of the form");
        match h.state().dialog_host.held_state(id) {
            Some(craft::ui::dialog::HeldOk::Refused(message)) => {
                assert!(message.as_str().contains("Reviewer 0"), "the refusal says who: {message:?}")
            }
            other => panic!("OK is refused with a reason: {other:?}"),
        }
    }

    /// The By author colour choice's swatch shows the first three author colours side by side, as it did before the
    /// port, not the first author's colour alone.
    #[test]
    fn track_changes_options_by_author_swatch_shows_three_author_colours() {
        use egui_kittest::kittest::Queryable as _;
        fn fills_in(shape: &egui::Shape, area: egui::Rect, out: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| fills_in(shape, area, out)),
                egui::Shape::Rect(rect) if area.contains_rect(rect.rect) => out.push(rect.fill),
                _ => {}
            }
        }
        let mut h = harness(app());
        h.state_mut().run("review.trackingOptions", json!({})).unwrap();
        h.run_steps(3);
        // The Insertions row's colour field, at By author.
        // The first node named "Color: By author" is the field's body, or its arrow once the row's `Field` names the body
        // "Color:" (#7525); the field is every part of either name in that row.
        let first = h.query_all_by_label("Color: By author").next().expect("a By author colour field").rect();
        let field = h
            .query_all_by_label("Color: By author")
            .chain(h.query_all_by_label("Color:"))
            .map(|node| node.rect())
            .filter(|rect| (rect.center().y - first.center().y).abs() < 1.0)
            .fold(first, |all, rect| all.union(rect));
        let mut fills = Vec::new();
        for clipped in &h.output().shapes {
            fills_in(&clipped.shape, field, &mut fills);
        }
        for k in 0..3 {
            let c = wordcraft_layout::display::revision_color(k);
            assert!(fills.contains(&egui::Color32::from_rgb(c.0, c.1, c.2)), "author {k}'s colour is in the swatch: {fills:?}");
        }
    }
}
