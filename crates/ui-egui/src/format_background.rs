//! The Format Background pane (Draw › Edit › Format Background): the page's fill, as Word's
//! Fill Effects pane — no fill, a solid colour, a gradient, a picture or texture, or a pattern,
//! with transparency and a live preview of the page. Changes are a draft until Apply, which runs
//! `design.pageFill` as one undo step; Reset takes the document's fill back and Close leaves it.

use std::hash::{Hash, Hasher};

use craft::color_ui::ui::ColorPickerDialog;
use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, FieldLayout, Props as _, Show as _, ShowContainer as _, SideLabel};
use craft::ui::dialog::{DialogId, DialogResult};
use craft::ui::display::Text;
use craft::ui::form::{Field, SliderField};
use craft::ui::layout_components::Stack;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Env, Label, UnitKind};
use craft::ui::style::rgba_color;
use craft::ui::text::NumberField;
use egui::{Color32, Id, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use wordcraft_doc::fill::GradientKind;
use wordcraft_doc::wordart::GradStop;
use wordcraft_doc::{PagePattern, Rgb};

use crate::WordApp;
use crate::colors::{ColorFieldEmpty, Palette, color_field};
use crate::dialogs::host::{DialogHooks, Settle};
/// The most picture bytes the preview reads: past it the pane shows a dashed frame, like the
/// engine's thumbnail of an oversized picture. The read stops here, so a huge selection is
/// refused before it is held whole.
const MAX_PREVIEW_BYTES: u64 = 64 << 20;

/// What the pane will apply, before Apply.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum DraftFill {
    #[default]
    None,
    Solid {
        color: Rgb,
    },
    Gradient {
        start: Rgb,
        end: Rgb,
        angle: f32,
        transparency: f32,
        /// Whether the user moved the transparency slider: only then does Apply replace every
        /// stop's own transparency. Moving it and moving it back still counts as an edit, so a
        /// multi-stop gradient is not silently restored to its old values.
        transparency_touched: bool,
        /// The document's own stops, so Apply keeps interior colours and per-stop transparencies.
        stops: Vec<GradStop>,
        /// The document's gradient geometry (linear at an angle, or a path). Apply keeps it, so
        /// editing a colour does not turn a path gradient into a linear one or drop its tile and
        /// flip; the direction controls appear only for a linear gradient.
        kind: GradientKind,
    },
    Picture {
        media: Option<String>,
        /// The picked picture's raw bytes: previewed directly and base64-encoded only when Apply
        /// builds its params, so a pick doesn't also hold its base64 copy.
        data: Option<Vec<u8>>,
        /// The cache key of `data`, hashed once when the picker hands the picture over: the pane
        /// must not hash a large picture on every repaint.
        data_key: Option<String>,
        /// The picture's placement, as `v:fill/@type` says: `frame`, `tile` or `center`. Kept as
        /// the document has it, so applying only a transparency doesn't move a centered picture;
        /// a new picture starts `frame` and only the user's Tile toggle changes it.
        fill_type: String,
        transparency: f32,
    },
    Pattern {
        preset: String,
        fore: Rgb,
        back: Rgb,
        transparency: f32,
    },
}

/// The pane's state: the document it was read from and that document's fill at the time, so an
/// undo or another window's change is reflected instead of being overwritten by a stale draft.
#[derive(Clone, Debug, Default)]
pub struct Draft {
    pub loaded: bool,
    pub doc: u64,
    pub base: u64,
    /// Which open of the pane this draft belongs to: a file picker answer opened on an earlier
    /// visit is dropped, not written into this visit's draft.
    pub visit: u32,
    /// The pane's close count when this draft was read: a close since then ends the draft, even
    /// when the pane was reopened before the next draw.
    pub closes: u32,
    pub fill: DraftFill,
    /// Bumped when the pane's draft is reset: a picture pick opened before that reset is stale,
    /// so its answer does not write a picture and its placement into the reset draft.
    pub epoch: u64,
}

impl Draft {
    /// Bind the draft to the document that owns it now: a picker answer may arrive after the
    /// window left and returned to that document, and the pane reloads a draft whose `doc` or
    /// `base` does not match the document it draws, so without this the picked fill would be
    /// dropped on the next draw.
    pub(crate) fn bind_to_document(&mut self, doc_id: u64, doc: &wordcraft_doc::Document) {
        self.loaded = true;
        self.doc = doc_id;
        self.base = fill_fingerprint(doc);
    }

    /// The document's current fill.
    pub fn from_doc(doc: &wordcraft_doc::Document) -> Draft {
        let s = &doc.settings;
        let fill = if let Some(p) = &s.page_picture {
            DraftFill::Picture {
                media: Some(p.media.clone()),
                data: None,
                data_key: None,
                fill_type: if p.fill_type.is_empty() { "frame".into() } else { p.fill_type.clone() },
                transparency: p.transparency,
            }
        } else if let Some(g) = &s.page_gradient {
            let stops = g.stops.clone();
            let start = stops.first().map_or(Rgb::WHITE, |s| s.color);
            let end = stops.last().map_or(Rgb::WHITE, |s| s.color);
            let angle = match g.kind {
                GradientKind::Linear { angle, .. } if angle.is_finite() => angle,
                _ => 90.0,
            };
            let transparency = stops.iter().map(|s| s.transparency).sum::<f32>() / stops.len().max(1) as f32;
            DraftFill::Gradient { start, end, angle, transparency, transparency_touched: false, stops, kind: g.kind }
        } else if let Some(p) = &s.page_pattern {
            DraftFill::Pattern { preset: p.preset.clone(), fore: p.fore, back: p.back, transparency: p.transparency }
        } else if let Some(c) = s.page_color {
            DraftFill::Solid { color: c }
        } else {
            DraftFill::None
        };
        Draft { loaded: true, doc: 0, base: fill_fingerprint(doc), visit: 0, closes: 0, fill, epoch: 0 }
    }

    /// The command params that make this fill (a picture keeps the data the picker read, else
    /// the media key already in the document).
    /// The gradient's stops as the page draws them: the document's own stops, with the endpoint
    /// colours from the start/end pickers; fewer than two fall back to the two endpoints. The one
    /// transparency slider moves every stop only once the user has moved it, so an untouched
    /// multi-stop gradient keeps its own per-stop values. A file can hold more stops than the
    /// pane's stop editor offers, and Apply keeps every one of them rather than trimming the
    /// page's gradient to two endpoints (the engine refuses a list past its own limit, with the
    /// number it takes, so Apply says so instead of quietly dropping stops).
    pub(crate) fn gradient_stops(stops: &[GradStop], start: Rgb, end: Rgb, transparency: f32, touched: bool) -> Vec<GradStop> {
        if stops.len() >= 2 {
            let mut kept: Vec<GradStop> = stops.to_vec();
            kept[0].color = start;
            if let Some(last) = kept.last_mut() {
                last.color = end;
            }
            if touched {
                for s in &mut kept {
                    s.transparency = transparency;
                }
            }
            return kept;
        }
        vec![GradStop { pos: 0.0, color: start, transparency }, GradStop { pos: 100.0, color: end, transparency }]
    }

    pub fn params(&self) -> serde_json::Value {
        use serde_json::json;
        match &self.fill {
            DraftFill::None => json!({"fill": "none"}),
            DraftFill::Solid { color } => json!({"fill": "solid", "color": color.hex()}),
            DraftFill::Gradient { start, end, angle: _, transparency, transparency_touched, stops, kind } => {
                let list: Vec<serde_json::Value> = Self::gradient_stops(stops, *start, *end, *transparency, *transparency_touched)
                    .iter()
                    .map(|s| json!({"pos": s.pos, "color": s.color.hex(), "transparency": s.transparency}))
                    .collect();
                // A path gradient has no angle: sending none keeps the document's path, tile and
                // flip (the engine carries them over), where an angle would make it linear.
                match kind {
                    GradientKind::Linear { angle: a, .. } => json!({"fill": "gradient", "angle": a, "stops": list}),
                    GradientKind::Path { .. } => json!({"fill": "gradient", "stops": list}),
                }
            }
            DraftFill::Picture { media, data, fill_type, transparency, .. } => {
                // A placement the schema doesn't name (an older file's `stretch`, or a variant
                // case) is left out so the engine keeps the document's own placement instead of
                // refusing the request. The pane's Tile toggle sets `frame`/`tile`, which are
                // sent as explicit changes.
                let named_placement = matches!(fill_type.as_str(), "frame" | "tile" | "center");
                let mut p = if named_placement {
                    json!({"fill": "picture", "type": fill_type, "transparency": transparency})
                } else {
                    json!({"fill": "picture", "transparency": transparency})
                };
                if let Some(o) = p.as_object_mut() {
                    if let Some(data) = data {
                        o.insert("data".into(), json!(wordcraft_engine::cmd::insert::base64_encode(data)));
                    } else if let Some(media) = media {
                        o.insert("media".into(), json!(media));
                    }
                }
                p
            }
            DraftFill::Pattern { preset, fore, back, transparency } => json!({
                "fill": "pattern", "preset": preset, "fore": fore.hex(), "back": back.hex(), "transparency": transparency,
            }),
        }
    }
}

/// A hash of the page fill settings alone: typing elsewhere in the document doesn't disturb the
/// pane's draft, but an undo of the fill (or another window's change) does.
pub(crate) fn fill_fingerprint(doc: &wordcraft_doc::Document) -> u64 {
    let s = &doc.settings;
    let key = format!("{:?}{:?}{:?}{:?}", s.page_color, s.page_picture, s.page_gradient, s.page_pattern);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

impl crate::WordApp {
    /// Identity of the shown document's page fill, reused until the document or its revision
    /// changes. Hashing a large imported gradient walks every stop, so the canvas, print preview
    /// and the background pane share this cached value instead of hashing the fill on each pass.
    pub(crate) fn fill_key(&self) -> u64 {
        let key = (self.session.document_id(), self.session.rev());
        if let Some((cached, hash)) = self.fill_cache.get()
            && cached == key
        {
            return hash;
        }
        let hash = fill_fingerprint(&self.session.doc);
        self.fill_cache.set(Some((key, hash)));
        hash
    }
}

/// The pane was closed: drop the draft, including any unsaved picture bytes a browser selection
/// put in it, and read the document's fill afresh next time it opens.
pub fn forget(app: &mut WordApp) {
    // The visit counter, the close count and the reset epoch survive the draft: the pane's next
    // open is another visit, the closes it has already seen are not new ones, and a pick opened
    // after a Reset on this document stays current across a round trip through another document.
    let (visit, closes, epoch) = (app.background.visit, app.session.view.format_background_closes, app.background.epoch);
    app.background = Draft::default();
    app.background.visit = visit;
    app.background.closes = closes;
    app.background.epoch = epoch;
}

/// The pane, while open.
pub fn pane(app: &mut WordApp, ui: &mut Ui) {
    let doc_id = app.session.document_id();
    let fp = app.fill_key();
    if !app.background.loaded || app.background.doc != doc_id || app.background.base != fp {
        // The pane's first frame after opening is another visit; a reload within one open (the
        // document changed under it) stays in the visit it belongs to.
        let visit = if app.background.loaded { app.background.visit } else { app.background.visit.wrapping_add(1) };
        let epoch = app.background.epoch;
        app.background = Draft::from_doc(&app.session.doc);
        app.background.doc = doc_id;
        app.background.visit = visit;
        app.background.epoch = epoch;
        app.background.closes = app.session.view.format_background_closes;
    }
    let theme = app.session.doc.settings.theme_colors.clone();
    let accent = theme.get(4).copied().unwrap_or(Rgb(0x15, 0x60, 0x82));

    Text::new(Label::from(tl!("Fill"))).show(ui);
    ui.add_space(2.0);
    let kind = lang_kind(&app.background.fill);
    let mut pick = kind as u8;
    RadioGroup::new(Label::from(tl!("Fill type")), Bind::bound(&mut pick)).show(ui, |ui, _| {
        Stack::new().show(ui, |ui, cx| {
            for (i, label) in ["No fill", "Solid", "Gradient", "Picture or texture", "Pattern"].into_iter().enumerate() {
                let side = SideLabel::new().layout(FieldLayout::After);
                cx.labelled(ui, i, Label::from(tl!(label)), side, Radio::new(i as u8));
            }
        });
    });
    if usize::from(pick) != kind {
        app.background.fill = match pick {
            1 => DraftFill::Solid { color: accent },
            2 => DraftFill::Gradient {
                start: accent,
                end: Rgb::WHITE,
                angle: 90.0,
                transparency: 0.0,
                transparency_touched: false,
                stops: Vec::new(),
                kind: GradientKind::Linear { angle: 90.0, scaled: false },
            },
            3 => DraftFill::Picture { media: None, data: None, data_key: None, fill_type: "frame".into(), transparency: 0.0 },
            4 => DraftFill::Pattern { preset: "ltDnDiag".into(), fore: Rgb::BLACK, back: Rgb::WHITE, transparency: 0.0 },
            _ => DraftFill::None,
        };
    }
    ui.add_space(6.0);

    let palette = Palette::of(app);
    let mut picking = false;
    let mut more: Option<DraftColor> = None;
    // "No Color" in the solid field means no fill; the other fields require a colour.
    let mut clear_fill = false;
    match &mut app.background.fill {
        DraftFill::None => {
            Text::new(Label::from(tl!("No page background."))).show(ui);
        }
        DraftFill::Solid { color } => {
            let out = color_button(ui, &palette, tl!("Color"), *color, &ColorFieldEmpty::NoColor);
            if let Some(c) = out.picked {
                *color = c;
            }
            clear_fill = out.cleared;
            more = out.more.then_some(DraftColor::Solid);
        }
        DraftFill::Gradient { start, end, angle, transparency, transparency_touched, kind, .. } => {
            let out = color_button(ui, &palette, tl!("Start"), *start, &ColorFieldEmpty::Required);
            if let Some(c) = out.picked {
                *start = c;
            }
            if out.more {
                more = Some(DraftColor::Start);
            }
            let out = color_button(ui, &palette, tl!("End"), *end, &ColorFieldEmpty::Required);
            if let Some(c) = out.picked {
                *end = c;
            }
            if out.more {
                more = Some(DraftColor::End);
            }
            // A path gradient has no direction: showing the controls would silently turn it into
            // a linear one on the next Apply.
            if let GradientKind::Linear { scaled, .. } = *kind {
                let entries: Vec<Entry<u8>> = DIRECTIONS
                    .iter()
                    .enumerate()
                    .map(|(i, (label, _))| Entry::new(i as u8, tl!(label)))
                    .chain(std::iter::once(Entry::new(CUSTOM_DIRECTION, tl!("Custom"))))
                    .collect();
                let mut picked = None;
                Field::new(Label::from(tl!("Direction"))).show(ui, |ui, _| {
                    picked = Select::new(tl!("Direction"), Bind::given(direction_value(*angle)), &entries).show(ui).events.committed().copied();
                });
                if let Some(i) = picked
                    && i != CUSTOM_DIRECTION
                {
                    *angle = DIRECTIONS[usize::from(i)].1;
                }
                let mut a = Some(f64::from(*angle));
                NumberField::new(Label::from(tl!("Angle")), Bind::bound(&mut a)).unit_kind(UnitKind::Degrees).range(0.0..=360.0).show(ui);
                if let Some(v) = a
                    && v.is_finite()
                {
                    *angle = (v as f32).clamp(0.0, 360.0);
                }
                *kind = GradientKind::Linear { angle: *angle, scaled };
            }
            let before = *transparency;
            let mut t = f64::from(before);
            SliderField::new(tl!("Transparency"), Bind::bound(&mut t), 0.0..=100.0).unit_kind(UnitKind::Percent).show(ui);
            let now = (t as f32).clamp(0.0, 100.0);
            // Moving the slider and moving it back is still an edit: only an untouched slider
            // leaves a multi-stop gradient's own per-stop transparencies alone.
            if (now - before).abs() > 0.01 {
                *transparency_touched = true;
            }
            *transparency = now;
        }
        DraftFill::Picture { media, data, fill_type, transparency, .. } => {
            let chosen = media.is_some() || data.is_some();
            Text::new(Label::from(if chosen { tl!("Picture") } else { tl!("No picture chosen") })).show(ui);
            if Button::new(tl!("Select Picture…").to_string()).show(ui).clicked() {
                picking = true;
            }
            let was_tile = fill_type.eq_ignore_ascii_case("tile");
            let mut tile = was_tile;
            Checkbox::new(Bind::bound(&mut tile)).label(Label::from(tl!("Tile picture as texture"))).show(ui);
            if tile != was_tile {
                *fill_type = if tile { "tile" } else { "frame" }.to_string();
            }
            let mut t = f64::from(*transparency);
            SliderField::new(tl!("Transparency"), Bind::bound(&mut t), 0.0..=100.0).unit_kind(UnitKind::Percent).show(ui);
            *transparency = (t as f32).clamp(0.0, 100.0);
        }
        DraftFill::Pattern { preset, fore, back, transparency } => {
            Text::new(Label::from(tl!("Pattern"))).show(ui);
            let mut chosen = preset.clone();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for p in wordcraft_doc::PATTERN_PRESETS.iter() {
                    let on = *preset == p.name;
                    if pattern_swatch(ui, p.name, *fore, *back, on).clicked() {
                        chosen = p.name.to_string();
                    }
                }
            });
            if chosen != *preset {
                *preset = chosen;
            }
            let out = color_button(ui, &palette, tl!("Foreground"), *fore, &ColorFieldEmpty::Required);
            if let Some(c) = out.picked {
                *fore = c;
            }
            if out.more {
                more = Some(DraftColor::Fore);
            }
            let out = color_button(ui, &palette, tl!("Background"), *back, &ColorFieldEmpty::Required);
            if let Some(c) = out.picked {
                *back = c;
            }
            if out.more {
                more = Some(DraftColor::Back);
            }
            let mut t = f64::from(*transparency);
            SliderField::new(tl!("Transparency"), Bind::bound(&mut t), 0.0..=100.0).unit_kind(UnitKind::Percent).show(ui);
            *transparency = (t as f32).clamp(0.0, 100.0);
        }
    }
    if clear_fill {
        app.background.fill = DraftFill::None;
    }
    if let Some(field) = more {
        open_more_colors(app, field, field.current(&app.background.fill));
    }
    if picking {
        app.pick_background_picture();
    }

    ui.add_space(8.0);
    preview(app, ui);
    ui.add_space(8.0);
    Stack::new().show(ui, |ui, _| {
        if Button::new(tl!("Apply").to_string()).show(ui).clicked() {
            let params = app.background.params();
            if app.run("design.pageFill", params).is_ok() {
                let (visit, epoch) = (app.background.visit, app.background.epoch);
                app.background = Draft::from_doc(&app.session.doc);
                app.background.doc = app.session.document_id();
                app.background.visit = visit;
                app.background.epoch = epoch;
            }
        }
        if Button::new(tl!("Reset").to_string()).show(ui).clicked() {
            reset(app);
        }
        if Button::new(tl!("Close").to_string()).show(ui).clicked() {
            let _ = app.run("view.formatBackgroundPane", serde_json::json!({"value": false}));
        }
    });
}

/// A gradient angle without a matching preset shows as Custom, not as Down (90°): the Direction
/// control must not claim a direction the draft does not have.
#[cfg(test)]
mod custom_direction_tests {
    use super::*;

    #[test]
    fn a_custom_angle_has_no_direction_preset() {
        assert_eq!(direction_value(30.0), CUSTOM_DIRECTION);
        assert_eq!(direction_value(90.0), 0);
        assert_eq!(direction_value(270.0), 1);
        assert_eq!(direction_value(0.0), 2);
        assert_eq!(direction_value(360.0), 2);
        // Either side of 0° is the Right preset, not a jump to Custom.
        assert_eq!(direction_value(359.999), 2);
        assert_eq!(direction_value(0.001), 2);
    }
}

/// The pane's Reset: the document's fill again. A picture pick opened before the reset is stale,
/// so its answer cannot write the picture and its pre-reset placement into this draft.
pub(crate) fn reset(app: &mut WordApp) {
    let (visit, epoch) = (app.background.visit, app.background.epoch);
    app.background = Draft::from_doc(&app.session.doc);
    app.background.doc = app.session.document_id();
    app.background.visit = visit;
    app.background.epoch = epoch.wrapping_add(1);
}

/// The radio the draft's fill is.
fn lang_kind(f: &DraftFill) -> usize {
    match f {
        DraftFill::None => 0,
        DraftFill::Solid { .. } => 1,
        DraftFill::Gradient { .. } => 2,
        DraftFill::Picture { .. } => 3,
        DraftFill::Pattern { .. } => 4,
    }
}

/// Word's gradient directions, as the angle they run at (0° left to right, 90° top to bottom).
/// The names stay short so the drop-down fits the narrowest task pane.
const DIRECTIONS: [(&str, f32); 8] = [
    ("Down", 90.0),
    ("Up", 270.0),
    ("Right", 0.0),
    ("Left", 180.0),
    ("Down-right", 45.0),
    ("Up-right", 315.0),
    ("Down-left", 135.0),
    ("Up-left", 225.0),
];

/// The Direction select's value for `angle`: a matching preset's index, or [`CUSTOM_DIRECTION`]
/// when the angle has no preset (so the control does not claim a wrong direction).
const CUSTOM_DIRECTION: u8 = DIRECTIONS.len() as u8;

fn direction_of(angle: f32) -> Option<usize> {
    let x = angle.rem_euclid(360.0);
    DIRECTIONS.iter().position(|(_, a)| {
        // The angle and the preset can sit on either side of 0°, so the shorter way round counts.
        let diff = (a - x).abs();
        diff.min(360.0 - diff) < 0.01
    })
}

fn direction_value(angle: f32) -> u8 {
    direction_of(angle).map_or(CUSTOM_DIRECTION, |i| i as u8)
}

/// One colour field of the pane: where More Colors… puts its answer.
#[derive(Clone, Copy, Debug)]
enum DraftColor {
    Solid,
    Start,
    End,
    Fore,
    Back,
}

impl DraftColor {
    /// The dialog key that names the field, and what it maps back to.
    fn key(self) -> &'static str {
        match self {
            Self::Solid => "formatBackground.solid",
            Self::Start => "formatBackground.start",
            Self::End => "formatBackground.end",
            Self::Fore => "formatBackground.fore",
            Self::Back => "formatBackground.back",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Self::Solid, Self::Start, Self::End, Self::Fore, Self::Back].into_iter().find(|f| f.key() == key)
    }

    /// The colour the field holds now, if the draft is still the fill it belonged to.
    fn current(self, fill: &DraftFill) -> Rgb {
        match (self, fill) {
            (Self::Solid, DraftFill::Solid { color }) => *color,
            (Self::Start, DraftFill::Gradient { start, .. }) => *start,
            (Self::End, DraftFill::Gradient { end, .. }) => *end,
            (Self::Fore, DraftFill::Pattern { fore, .. }) => *fore,
            (Self::Back, DraftFill::Pattern { back, .. }) => *back,
            _ => Rgb::WHITE,
        }
    }

    /// Puts the answer in the draft, if it is still the fill the field belonged to.
    fn set(self, fill: &mut DraftFill, c: Rgb) {
        match (self, fill) {
            (Self::Solid, DraftFill::Solid { color }) => *color = c,
            (Self::Start, DraftFill::Gradient { start, .. }) => *start = c,
            (Self::End, DraftFill::Gradient { end, .. }) => *end = c,
            (Self::Fore, DraftFill::Pattern { fore, .. }) => *fore = c,
            (Self::Back, DraftFill::Pattern { back, .. }) => *back = c,
            _ => {}
        }
    }
}

/// What a pane colour field did in this pass.
struct ColorButtonOut {
    /// The colour picked from the palette.
    picked: Option<Rgb>,
    /// More Colors… was chosen: the pane opens the Colors dialog for the field.
    more: bool,
    /// "No Color" was chosen: the field emptied.
    cleared: bool,
}

/// The pane's colour field: a swatch and drop-down holding the theme colours and More Colors….
/// `empty` is the field's empty choice: a solid fill offers "No Color" (it means no fill); a
/// start, end, pattern foreground or background needs a colour and offers none.
fn color_button(ui: &mut Ui, palette: &Palette, label: &str, c: Rgb, empty: &ColorFieldEmpty) -> ColorButtonOut {
    let mut value = c.hex();
    let (mut picked, mut more, mut cleared) = (None, false, false);
    // A visible caption: the field itself shows only the hex, so a gradient's Start and End (and
    // a pattern's Foreground and Background) need telling apart on screen. The field's own
    // accessible name already carries the same words.
    Field::new(Label::from(label.to_string())).show(ui, |ui, _| {
        let out = color_field(ui, &Label::from(label.to_string()), &mut value, empty, palette);
        more = out.more_colors;
        cleared = out.changed && value.is_empty();
        picked = out.changed.then(|| Rgb::parse(&value)).flatten().filter(|n| *n != c);
    });
    if more {
        return ColorButtonOut { picked: None, more: true, cleared: false };
    }
    ColorButtonOut { picked, more: false, cleared }
}

/// Opens the Colors dialog for a pane colour field; its answer goes into the draft. The draft
/// the field belonged to rides in the key: a document change under the modal rebinds the draft,
/// and the answer must not land in that new one.
fn open_more_colors(app: &mut WordApp, field: DraftColor, current: Rgb) {
    let at = format!("{}|{}|{}|{}", field.key(), app.session.document_id(), app.background.base, app.background.visit);
    let dialog = crate::colors::more_colors(Some(current), at, Default::default());
    crate::dialogs::host::open_with(app, None, dialog, DialogHooks { prepare: None, settle: settle_more_colors });
}

/// The pane's More Colors… answer, into the draft field it was opened for; true once the dialog is gone.
fn settle_more_colors(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    match app.dialog_host.take_by_id::<ColorPickerDialog>(id) {
        Some(DialogResult::Ok(result)) => {
            // The draft is still the one the dialog was opened for, or the answer (and its
            // result) is consumed here: an external change while the dialog was up wins.
            let mut parts = result.key.splitn(4, '|');
            let key = parts.next().unwrap_or_default();
            let doc = parts.next().and_then(|d| d.parse::<u64>().ok());
            let base = parts.next().and_then(|b| b.parse::<u64>().ok());
            let visit = parts.next().and_then(|v| v.parse::<u32>().ok());
            let same_draft = doc == Some(app.session.document_id()) && base == Some(app.background.base) && visit == Some(app.background.visit);
            let c = result.picked.color;
            let channel = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
            if same_draft && let Some(field) = DraftColor::from_key(key) {
                field.set(&mut app.background.fill, Rgb(channel(c.r), channel(c.g), channel(c.b)));
            }
            Settle::Done
        }
        Some(_) => Settle::Done,
        None if app.dialog_host.get_by_id::<ColorPickerDialog>(id).is_none() => Settle::Done,
        None => Settle::Keep,
    }
}

/// A pattern preset's marks, repeated over `rect` at `size` points and clipped to it: some presets
/// draw strokes past their tile (`dkDnDiag` to y = 2, `dkUpDiag` to y = -1), and the last tile
/// column and row run past its edge, so without the clip a mark lands over the page's margin or
/// the gallery beside its swatch.
fn paint_pattern_marks(p: &egui::Painter, rect: Rect, tile: &wordcraft_doc::PatternTile, size: f32, ink: Color32) {
    let p = &p.with_clip_rect(rect.intersect(p.clip_rect()));
    let mut x = rect.min.x;
    while x < rect.max.x {
        let mut y = rect.min.y;
        while y < rect.max.y {
            for [rx, ry, rw, rh] in &tile.rects {
                p.rect_filled(Rect::from_min_size(pos2(x + rx * size, y + ry * size), vec2(rw * size, rh * size)).intersect(rect), 0.0, ink);
            }
            for [cx, cy, rad] in &tile.dots {
                let c = pos2(x + cx * size, y + cy * size);
                if rect.contains(c) {
                    p.circle_filled(c, (rad * size).max(0.6), ink);
                }
            }
            for [x0, y0, x1, y1, w] in &tile.strokes {
                p.line_segment([pos2(x + x0 * size, y + y0 * size), pos2(x + x1 * size, y + y1 * size)], Stroke::new((w * size).max(0.5), ink));
            }
            y += size;
        }
        x += size;
    }
}

/// A preset's own marks in a small square (the same pattern geometry the page draws), a click
/// selecting it.
fn pattern_swatch(ui: &mut Ui, preset: &str, fore: Rgb, back: Rgb, on: bool) -> egui::Response {
    let env = Env::of(ui);
    let (accent, border) = (rgba_color(env.tokens.color.accent.solid), rgba_color(env.tokens.color.line.border));
    let (r, resp) = ui.allocate_exact_size(vec2(34.0, 30.0), Sense::click());
    let tile = PagePattern { preset: preset.into(), fore, back, transparency: 0.0 };
    ui.painter().rect_filled(r.shrink(2.0), 2.0, crate::theme::c32(back));
    let inner = r.shrink(3.0);
    paint_pattern_marks(ui.painter(), inner, &tile.tile(), 10.0, crate::theme::c32(fore));
    ui.painter().rect_stroke(r.shrink(2.0), 2.0, Stroke::new(if on { 2.0 } else { 1.0 }, if on { accent } else { border }), egui::StrokeKind::Inside);
    // One translation serves the screen reader and the hover text, so a non-English interface
    // does not announce English preset names.
    let name = tl!(wordcraft_doc::PATTERN_PRESETS.iter().find(|p| p.name == preset).map_or(preset, |p| p.label));
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, name));
    resp.on_hover_text(name)
}

/// A small page showing the draft fill behind a few lines of text.
fn preview(app: &WordApp, ui: &mut Ui) {
    let env = Env::of(ui);
    let (shadow, edge) = (rgba_color(env.tokens.color.surface.shadow), rgba_color(env.tokens.color.line.frame));
    let (pw, ph) = app.session.doc.sections().first().map(|(_, s)| (s.page_w, s.page_h)).unwrap_or((612.0, 792.0));
    let w = (ui.available_width() - 8.0).clamp(120.0, 240.0);
    let h = (w * ph.max(1.0) / pw.max(1.0)).clamp(80.0, 180.0);
    let (page, resp) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(page.translate(vec2(0.0, 2.0)).expand(1.5), 1.0, shadow);
    painter.rect_filled(page, 0.0, Color32::WHITE);
    let body = page.shrink2(vec2(page.width() * 0.09, page.height() * 0.08));
    paint_draft_fill(app, ui, painter, body);
    // A few lines of text, so the fill is seen behind writing.
    let ink = if is_dark(&app.background.fill) { Color32::from_gray(230) } else { Color32::from_gray(90) };
    let mut y = body.min.y + 6.0;
    let mut i = 0;
    while y < body.max.y - 4.0 {
        let len = if i % 5 == 4 {
            0.55
        } else if i % 3 == 1 {
            0.92
        } else {
            0.78
        };
        let width = body.width() * len;
        painter.rect_filled(Rect::from_min_size(pos2(body.min.x, y), vec2(width, 2.0)), 0.5, ink.gamma_multiply(0.55));
        y += 8.0;
        i += 1;
    }
    painter.rect_stroke(page, 0.0, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    resp.on_hover_text(tl!("Preview"));
}

/// Paint the draft fill over `rect`, exactly as the page draws it (solid, gradient, pattern,
/// picture). The pattern's presets draw strokes past their own tile (`dkDnDiag` to y = 2), so the
/// painter is clipped to `rect` as the page's tile is clipped by the page.
fn paint_draft_fill(app: &WordApp, ui: &Ui, p: &egui::Painter, rect: Rect) {
    let p = &p.with_clip_rect(rect.intersect(p.clip_rect()));
    match &app.background.fill {
        DraftFill::None => {}
        DraftFill::Solid { color } => {
            p.rect_filled(rect, 0.0, crate::theme::c32(*color));
        }
        DraftFill::Gradient { start, end, angle: _, transparency, transparency_touched, stops, kind } => {
            match kind {
                // The preview draws the same stops Apply sends: endpoint pickers over the
                // document's own stops, not just the two endpoints.
                GradientKind::Linear { .. } => {
                    let (dx, dy) = kind.linear_direction(rect.width(), rect.height()).unwrap_or((0.0, 1.0));
                    paint_gradient(p, rect, &Draft::gradient_stops(stops, *start, *end, *transparency, *transparency_touched), (dx, dy));
                }
                // Apply keeps a path gradient's geometry; the preview draws linear bands only, so
                // it says the fill cannot be shown here instead of drawing a linear stand-in.
                GradientKind::Path { .. } => {
                    p.rect_filled(rect, 0.0, Color32::WHITE);
                    p.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        tl!("Path gradient: not previewed"),
                        egui::FontId::proportional(11.0),
                        Color32::from_gray(90),
                    );
                }
            }
        }
        DraftFill::Pattern { preset, fore, back, transparency } => {
            // The page applies transparency once, to the whole opaque pattern; compositing the
            // background and then the marks separately would darken every mark that sits on the
            // background. Mix each colour with the white page at this alpha instead.
            let alpha = 1.0 - transparency.clamp(0.0, 100.0) / 100.0;
            let over_white = |c: Rgb| {
                let mix = |v: u8| (f32::from(v) * alpha + 255.0 * (1.0 - alpha)).round().clamp(0.0, 255.0) as u8;
                Color32::from_rgb(mix(c.0), mix(c.1), mix(c.2))
            };
            p.rect_filled(rect, 0.0, over_white(*back));
            let src = PagePattern { preset: preset.clone(), fore: *fore, back: *back, transparency: 0.0 }.tile();
            paint_pattern_marks(p, rect, &src, 10.0, over_white(*fore));
        }
        DraftFill::Picture { .. } => paint_picture_preview(app, ui, p, rect),
    }
}

/// Paints a linear gradient over `rect`: `stops` (position 0–100, colour, transparency) run along
/// the box's gradient direction, each stop's colour composited over the white page at its
/// transparency. Bands perpendicular to the gradient are drawn past `rect` and
/// clipped to it, so the preview matches the page's own shading. `d` is the unit vector the fill
/// runs along, `GradientKind::linear_direction` of the draft's own kind and the preview's box.
fn paint_gradient(p: &egui::Painter, rect: Rect, stops: &[GradStop], direction: (f32, f32)) {
    let Some(first) = stops.first() else { return };
    match gradient_mesh(rect, stops, direction) {
        Some(mesh) => p.with_clip_rect(rect.intersect(p.clip_rect())).add(egui::Shape::mesh(mesh)),
        None => p.rect_filled(rect, 0.0, over_paper(*first)),
    };
}

/// The mesh [`paint_gradient`] draws: bands perpendicular to the gradient direction, one row a
/// sample position and two at a hard stop (both of its colours, in order). `None` when the box or
/// the direction can't be drawn, and the caller fills the rectangle with the first stop instead.
fn gradient_mesh(rect: Rect, stops: &[GradStop], (dx, dy): (f32, f32)) -> Option<egui::Mesh> {
    if stops.is_empty() || !(dx.is_finite() && dy.is_finite() && rect.width() > 0.0 && rect.height() > 0.0) {
        return None;
    }
    let d = vec2(dx, dy);
    let n = vec2(-d.y, d.x);
    let c = rect.center();
    let proj = |q: Pos2| (q.x - c.x) * d.x + (q.y - c.y) * d.y;
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for q in [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()] {
        let t = proj(q);
        lo = lo.min(t);
        hi = hi.max(t);
    }
    let span = hi - lo;
    if !(span.is_finite() && span > 0.5) {
        return None;
    }
    let reach = rect.width().hypot(rect.height());
    let steps = 64;
    // The stops ordered by position: a document read from JSON can carry them unsorted, and the
    // sweep below needs the order the engine sorts them into on Apply. A sorted list is borrowed;
    // only an out-of-order one is copied.
    let mut ordered_storage = Vec::new();
    let ordered: &[GradStop] = if stops.windows(2).all(|w| w[0].pos <= w[1].pos) {
        stops
    } else {
        ordered_storage.extend_from_slice(stops);
        ordered_storage.sort_by(|a, b| a.pos.total_cmp(&b.pos));
        &ordered_storage
    };
    let count = ordered.len();
    // A colour between two stops at one percent position along the gradient. The engine pads
    // outside the endpoint stops with their own colour, so interpolation does not extrapolate
    // past them either.
    let colour_between = |left: GradStop, right: GradStop, at: f32| {
        let f = if right.pos > left.pos { ((at - left.pos) / (right.pos - left.pos)).clamp(0.0, 1.0) } else { 1.0 };
        let (a0, a1) = (
            (1.0 - left.transparency.clamp(0.0, 100.0) / 100.0).clamp(0.0, 1.0),
            (1.0 - right.transparency.clamp(0.0, 100.0) / 100.0).clamp(0.0, 1.0),
        );
        let alpha = a0 + (a1 - a0) * f;
        // Premultiplied, as the page's raster interpolates the stops: interpolate colour×alpha
        // and alpha, then composite over the white page.
        let over = |x: u8, y: u8| {
            let premul = f32::from(x) * a0 + (f32::from(y) * a1 - f32::from(x) * a0) * f;
            (premul + (1.0 - alpha) * 255.0).round().clamp(0.0, 255.0) as u8
        };
        Color32::from_rgb(over(left.color.0, right.color.0), over(left.color.1, right.color.1), over(left.color.2, right.color.2))
    };
    let mut mesh = egui::Mesh::default();
    // Uniform samples plus each stop's exact position: a narrow opaque band between two uniform
    // samples would not show at all.
    let mut samples: Vec<f32> = (0..=steps).map(|k| lo + span * k as f32 / steps as f32).collect();
    samples.extend(stops.iter().map(|s| lo + span * (s.pos / 100.0).clamp(0.0, 1.0)));
    samples.sort_by(f32::total_cmp);
    samples.dedup();
    // One row a position, and two where a hard stop puts two colours at one position: a single
    // row there would interpolate to the next stop's colour across a band the applied fill
    // crosses at once.
    let mut rows: Vec<(f32, Color32)> = Vec::with_capacity(samples.len() + 2);
    // The pairs a sample falls in only move forward as the samples rise (`at` increases with `t`),
    // so the whole mesh is a linear sweep over the stops and the samples rather than a scan of
    // every stop pair per sample: a file with thousands of stops still previews in linear work.
    // `first` is the first pair containing the position, `last` the last (they differ at a hard
    // stop, where two stops share a position).
    let (mut first, mut last) = (0usize, 0usize);
    for t in &samples {
        let at = ((t - lo) / span).clamp(0.0, 1.0) * 100.0;
        while first + 2 < count && ordered[first + 1].pos < at {
            first += 1;
        }
        let in_pair = count >= 2 && first + 1 < count && ordered[first].pos <= at && at <= ordered[first + 1].pos;
        if in_pair {
            while last + 2 < count && ordered[last + 1].pos <= at {
                last += 1;
            }
            let before = colour_between(ordered[first], ordered[first + 1], at);
            let after = colour_between(ordered[last], ordered[last + 1], at);
            rows.push((*t, before));
            if after != before {
                rows.push((*t, after));
            }
        } else if at <= ordered[0].pos {
            // Before the first stop (or a single stop): its own colour, as the applied paint
            // clamps to the endpoint instead of blending two coincident stops.
            rows.push((*t, colour_between(ordered[0], ordered[0], at)));
        } else if at >= ordered[count - 1].pos {
            rows.push((*t, colour_between(ordered[count - 1], ordered[count - 1], at)));
        } else {
            rows.push((*t, colour_between(ordered[0], ordered[count - 1], at)));
        }
    }
    for (t, colour) in &rows {
        let centre = c + d * *t;
        mesh.colored_vertex(centre + n * reach, *colour);
        mesh.colored_vertex(centre - n * reach, *colour);
    }
    for k in 0..rows.len().saturating_sub(1) {
        let (a, b, d, e) = (k * 2, k * 2 + 1, k * 2 + 2, k * 2 + 3);
        mesh.add_triangle(a as u32, b as u32, d as u32);
        mesh.add_triangle(b as u32, d as u32, e as u32);
    }
    Some(mesh)
}

/// The cells a tiled picture preview draws over `area`: the picture repeated, each cell keeping
/// the picture's own aspect ratio (`base` points along its shorter side), as the applied fill
/// tiles it at its natural size — a wide picture is not squeezed into a square cell. Each cell
/// comes with the part of the texture it shows, clipped to `area`.
pub(crate) fn tile_cells(texture: egui::Vec2, area: Rect, base: f32) -> Vec<(Rect, Rect)> {
    let (w, h) = (texture.x.max(1.0), texture.y.max(1.0));
    let (tw, th) = if w >= h { (base * w / h, base) } else { (base, base * h / w) };
    let mut cells = Vec::new();
    let mut x = area.min.x;
    while x < area.max.x {
        let mut y = area.min.y;
        while y < area.max.y {
            let cell = Rect::from_min_size(pos2(x, y), vec2(tw, th)).intersect(area);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(cell.width() / tw, cell.height() / th));
            cells.push((cell, uv));
            y += th;
        }
        x += tw;
    }
    cells
}

/// A gradient stop's colour as the white page shows it at its transparency.
fn over_paper(stop: GradStop) -> Color32 {
    let alpha = (1.0 - stop.transparency.clamp(0.0, 100.0) / 100.0).clamp(0.0, 1.0);
    let mix = |over: u8| (f32::from(over) * alpha + 255.0 * (1.0 - alpha)).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(mix(stop.color.0), mix(stop.color.1), mix(stop.color.2))
}

/// The cache key of the chosen picture: a fingerprint of its `data` bytes or its media key.
/// The data fingerprint hashes the whole bytes: sampled windows can collide, and two pictures of
/// one length would then share a cached texture (or a cached failure). The media fallback is
/// scoped to the open document and the media's byte length, so a key reused by another document
/// (or replaced bytes under one key) can't serve the wrong cached texture.
pub(crate) fn picture_cache_key(data: Option<&[u8]>, media: &Option<String>, doc_id: u64, media_len: impl Fn(&str) -> usize) -> Option<String> {
    if let Some(d) = data {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        d.hash(&mut h);
        return Some(format!("data:{}:{:016x}", d.len(), h.finish()));
    }
    media.as_ref().map(|m| format!("media:{doc_id}:{m}:{}", media_len(m)))
}

/// The chosen picture's thumbnail, its texture cached by data or media key; a dashed frame when
/// none is chosen or it can't be read.
fn paint_picture_preview(app: &WordApp, ui: &Ui, p: &egui::Painter, rect: Rect) {
    let DraftFill::Picture { media, data, data_key, fill_type, transparency } = &app.background.fill else {
        return;
    };
    // `data_key` was hashed when the picture arrived; hashing the whole picture here would run on
    // every repaint. The media fallback carries the document and the media's byte length,
    // so a key reused by another document can't serve the wrong cached texture.
    let doc_id = app.session.document_id();
    // The media key alone does not identify its bytes: undo and a later command can bind new
    // bytes of the same length under one key. The session revision changes with every such
    // command, so a rebound picture cannot hit the old texture.
    let key = data_key.clone().or_else(|| {
        media.as_ref().map(|m| format!("media:{doc_id}:{m}:{}:{}", app.session.doc.media.get(m).map_or(0, |b| b.len()), app.session.rev()))
    });
    let Some(key) = key else {
        dashed_frame(p, rect, rgba_color(Env::of(ui).tokens.color.line.frame));
        return;
    };
    let tex_id = Id::unique(("formatBackground.picture", &key));
    // Only the picture now chosen keeps a texture: a user trying several in the pane would
    // otherwise leave each one's texture, and its pixels, in the context.
    let shown_id = Id::unique(("formatBackground.picture.shown", app.session.document_id()));
    if ui.ctx().data(|d| d.get_temp::<String>(shown_id)).as_deref() != Some(key.as_str()) {
        ui.ctx().data_mut(|d| {
            if let Some(previous) = d.get_temp::<String>(shown_id) {
                let _ = d.remove_temp::<Option<egui::TextureHandle>>(Id::unique(("formatBackground.picture", &previous)));
            }
            d.insert_temp(shown_id, key.clone());
        });
    }
    // A load that fails (a metafile, a picture past the size limit) is cached too: the pane
    // decodes the picture once, not on every frame it is open.
    let tex = match ui.ctx().data(|d| d.get_temp::<Option<egui::TextureHandle>>(tex_id)) {
        Some(cached) => cached,
        None => {
            let loaded = (|| {
                // Past the thumbnail limit the pane shows a dashed frame, not the picture.
                // Document media and the draft's picked bytes are borrowed: the limit checks
                // them where they lie, and only a picture small enough to decode is decoded.
                let bytes: std::borrow::Cow<'_, [u8]> = if let Some(media) = media {
                    app.session
                        .doc
                        .media
                        .get(media)
                        .filter(|b| b.len() as u64 <= MAX_PREVIEW_BYTES)
                        .map(|bytes| std::borrow::Cow::Borrowed(bytes.as_slice()))
                } else {
                    data.as_ref().filter(|b| b.len() as u64 <= MAX_PREVIEW_BYTES).map(|bytes| std::borrow::Cow::Borrowed(bytes.as_slice()))
                }?;
                let img = thumbnail(&bytes)?;
                Some(ui.ctx().load_texture(format!("formatBackground.picture::{key}"), img, egui::TextureOptions::LINEAR))
            })();
            ui.ctx().data_mut(|d| d.insert_temp(tex_id, loaded.clone()));
            loaded
        }
    };
    let Some(tex) = tex else {
        dashed_frame(p, rect, rgba_color(Env::of(ui).tokens.color.line.frame));
        return;
    };
    p.rect_filled(rect, 0.0, picture_preview_paper(app));
    let a = (1.0 - transparency.clamp(0.0, 100.0) / 100.0).clamp(0.0, 1.0);
    let tint = Color32::WHITE.gamma_multiply(a);
    if fill_type.eq_ignore_ascii_case("tile") {
        for (cell, uv) in tile_cells(tex.size_vec2(), rect, 28.0) {
            p.image(tex.id(), cell, uv, tint);
        }
    } else if fill_type.eq_ignore_ascii_case("center") {
        // Its natural size in document points (0.75 pt per picture pixel), centred and scaled
        // into the preview, then clipped where the page itself would clip it.
        let natural = data
            .as_deref()
            .and_then(wordcraft_geom::picture::background_size)
            .or_else(|| media.as_ref().and_then(|m| app.session.doc.media.get(m)).and_then(|b| wordcraft_geom::picture::background_size(b)));
        let (page_w, page_h) = app.session.doc.sections().first().map_or((612.0, 792.0), |(_, s)| (s.page_w.max(1.0), s.page_h.max(1.0)));
        // The inset body does not keep the page's aspect ratio: use the smaller factor so the
        // picture keeps its shape and covers no more of either axis than it does on the page.
        let scale = (rect.width() / page_w).min(rect.height() / page_h);
        let size = natural.map_or(tex.size_vec2() * 0.75, |(w, h)| vec2(w as f32, h as f32) * 0.75) * scale;
        let cell = Rect::from_center_size(rect.center(), size);
        p.with_clip_rect(rect).image(tex.id(), cell, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
    } else {
        p.image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
    }
}

/// The paper under a prospective picture fill: Apply keeps an existing solid fill's `page_color`
/// when it replaces it with a picture, and clears a gradient's or pattern's fallback colour. The
/// preview shows the same paper beneath the picture, white when Apply clears the old fallback.
fn picture_preview_paper(app: &WordApp) -> Color32 {
    let s = &app.session.doc.settings;
    if s.page_gradient.is_some() || s.page_pattern.is_some() {
        return Color32::WHITE;
    }
    s.page_color.map_or(Color32::WHITE, crate::theme::c32)
}

/// A dashed rectangle, for a picture that isn't there.
fn dashed_frame(p: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.0, color);
    let step = 8.0;
    let mut y = rect.min.y;
    while y < rect.max.y {
        p.line_segment([pos2(rect.min.x, y), pos2(rect.max.x, y)], stroke);
        y += step;
    }
    let mut x = rect.min.x;
    while x < rect.max.x {
        p.line_segment([pos2(x, rect.min.y), pos2(x, rect.max.y)], stroke);
        x += step;
    }
}

/// Decode `bytes` to a thumbnail the pane can show, bounded (hostile files).
fn thumbnail(bytes: &[u8]) -> Option<egui::ColorImage> {
    if bytes.len() > 64 << 20 {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 << 20);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    reader.limits(limits);
    let img = reader.decode().ok()?.thumbnail(320, 320);
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    Some(egui::ColorImage::from_rgba_unmultiplied([w, h], rgba.as_raw()))
}

/// Whether the fill is dark enough that preview text should be light.
fn is_dark(f: &DraftFill) -> bool {
    let lum = |c: Rgb| 0.2126 * f32::from(c.0) + 0.7152 * f32::from(c.1) + 0.0722 * f32::from(c.2);
    match f {
        DraftFill::None => false,
        DraftFill::Solid { color } => lum(*color) < 128.0,
        DraftFill::Gradient { start, end, .. } => (lum(*start) + lum(*end)) / 2.0 < 128.0,
        DraftFill::Pattern { .. } => false,
        DraftFill::Picture { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// A pattern's marks stop at the rectangle they are painted in: `dkDnDiag`'s strokes run to
    /// y = 2 and `dkUpDiag`'s to y = -1, so without the clip they land over the page's margin in
    /// the preview and over the gallery beside a swatch.
    #[test]
    fn pattern_marks_are_clipped_to_their_rectangle() {
        let rect = Rect::from_min_size(pos2(100.0, 100.0), vec2(34.0, 30.0));
        let ctx = egui::Context::default();
        let mut out = ctx.run_pass(egui::RawInput::default(), |ctx| {
            let p = ctx.layer_painter(egui::LayerId::background());
            for preset in ["dkDnDiag", "dkUpDiag", "smCheck", "pct90"] {
                let tile = PagePattern { preset: preset.into(), fore: Rgb::BLACK, back: Rgb::WHITE, transparency: 0.0 }.tile();
                paint_pattern_marks(&p, rect, &tile, 10.0, Color32::BLACK);
            }
        });
        let shapes = std::mem::take(&mut out.shapes);
        out.drop_without_applying_deltas();
        assert!(shapes.iter().any(|s| !rect.contains_rect(s.shape.visual_bounding_rect())), "a preset's marks do leave the rectangle");
        for s in &shapes {
            assert!(rect.expand(0.1).contains_rect(s.clip_rect), "a mark was not clipped to {rect:?}: {:?}", s.clip_rect);
        }
    }

    /// A picture that can't be decoded is tried once: its failure is cached under the picture's
    /// key, so a repaint doesn't read and decode the file again. Choosing another picture
    /// releases the one before it, so trying several doesn't collect them all.
    #[test]
    fn picture_textures_are_cached_once_and_released() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 200, 30, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("x")), Default::default());
        a.session.doc.media.insert("good.png".into(), Arc::new(png));
        a.session.doc.media.insert("junk.png".into(), Arc::new(b"not a picture".to_vec()));
        let entry =
            |ctx: &egui::Context, key: &str| ctx.data(|d| d.get_temp::<Option<egui::TextureHandle>>(Id::unique(("formatBackground.picture", key))));
        let frame = |ctx: &egui::Context, a: &WordApp| {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_picture_preview(a, ui, ui.painter(), Rect::from_min_size(pos2(10.0, 10.0), vec2(40.0, 30.0)));
            })
            .drop_without_applying_deltas();
        };
        let ctx = egui::Context::default();
        let doc_id = a.session.document_id();
        let good_len = a.session.doc.media.get("good.png").map_or(0, |b| b.len());
        let junk_len = a.session.doc.media.get("junk.png").map_or(0, |b| b.len());
        let rev = a.session.rev();
        let good = format!("media:{doc_id}:good.png:{good_len}:{rev}");
        let junk = format!("media:{doc_id}:junk.png:{junk_len}:{rev}");
        a.background.fill =
            DraftFill::Picture { media: Some("good.png".into()), data: None, data_key: None, fill_type: "frame".into(), transparency: 0.0 };
        frame(&ctx, &a);
        assert!(matches!(entry(&ctx, &good), Some(Some(_))), "the decoded picture is cached");
        // An unreadable one caches its failure, so it isn't decoded every frame.
        a.background.fill =
            DraftFill::Picture { media: Some("junk.png".into()), data: None, data_key: None, fill_type: "frame".into(), transparency: 0.0 };
        frame(&ctx, &a);
        assert!(matches!(entry(&ctx, &junk), Some(None)), "the failed load is cached");
        frame(&ctx, &a);
        assert!(matches!(entry(&ctx, &junk), Some(None)), "and still is");
        // The picture before it is released.
        assert!(entry(&ctx, &good).is_none(), "the previous picture's texture is gone");
    }

    /// A data picture's key is hashed once, when the picker hands it over: the preview uses the
    /// stored key, not a fresh hash of the whole picture on every repaint.
    #[test]
    fn picture_data_uses_its_stored_key() {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("x")), Default::default());
        a.background.fill = DraftFill::Picture {
            media: None,
            data: Some(b"not an image".to_vec()), // the load fails and caches that
            data_key: Some("data:12:sentinel".into()),
            fill_type: "frame".into(),
            transparency: 0.0,
        };
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_picture_preview(&a, ui, ui.painter(), Rect::from_min_size(pos2(10.0, 10.0), vec2(40.0, 30.0)));
        })
        .drop_without_applying_deltas();
        let entry = ctx.data(|d| d.get_temp::<Option<egui::TextureHandle>>(Id::unique(("formatBackground.picture", "data:12:sentinel"))));
        assert!(matches!(entry, Some(None)), "the stored key is the one cached");
    }

    /// A hard stop keeps both of its colours: two stops at one position give the preview a row for
    /// the colour just before it and a row for the colour just after it, so it does not blend
    /// across a band the applied fill crosses at once.
    #[test]
    fn a_hard_gradient_stop_keeps_both_colours() {
        let stops = vec![
            GradStop { pos: 0.0, color: Rgb::BLACK, transparency: 0.0 },
            GradStop { pos: 50.0, color: Rgb::BLACK, transparency: 0.0 },
            GradStop { pos: 50.0, color: Rgb::WHITE, transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb::WHITE, transparency: 0.0 },
        ];
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 20.0));
        let mesh = gradient_mesh(rect, &stops, (1.0, 0.0)).expect("a gradient box this size is drawn as a mesh");
        // The vertices at the hard stop's place, the middle of the box along the gradient.
        let at_middle: Vec<Color32> = mesh.vertices.iter().filter(|v| (v.pos.x - 50.0).abs() < 0.01).map(|v| v.color).collect();
        assert!(at_middle.contains(&Color32::BLACK), "the colour before the hard stop is kept: {at_middle:?}");
        assert!(at_middle.contains(&Color32::WHITE), "the colour after it is kept too: {at_middle:?}");
        // Between distinct stop positions nothing changes: a plain two-stop gradient has one row
        // a position.
        let plain = vec![GradStop { pos: 0.0, color: Rgb::BLACK, transparency: 0.0 }, GradStop { pos: 100.0, color: Rgb::WHITE, transparency: 0.0 }];
        let mesh = gradient_mesh(rect, &plain, (1.0, 0.0)).expect("drawn");
        let xs: Vec<f32> = mesh.vertices.chunks(2).map(|row| row[0].pos.x).collect();
        let mut distinct = xs.clone();
        distinct.sort_by(f32::total_cmp);
        distinct.dedup();
        assert_eq!(distinct.len(), xs.len(), "one row a position: {xs:?}");
    }

    /// Coincident endpoint stops clamp to their own colours: before the first stop the preview
    /// shows that stop's colour (not the second stop's), and after the last stop the last's.
    #[test]
    fn coincident_endpoint_stops_keep_the_endpoint_colours() {
        let stops = vec![GradStop { pos: 50.0, color: Rgb::BLACK, transparency: 0.0 }, GradStop { pos: 50.0, color: Rgb::WHITE, transparency: 0.0 }];
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(64.0, 20.0));
        let mesh = gradient_mesh(rect, &stops, (1.0, 0.0)).expect("drawn");
        let colour_at = |x: f32| mesh.vertices.iter().find(|v| (v.pos.x - x).abs() < 0.01).map(|v| v.color);
        assert_eq!(colour_at(10.0), Some(Color32::BLACK), "before the first stop: the first stop's colour");
        assert_eq!(colour_at(54.0), Some(Color32::WHITE), "after the last stop: the last stop's colour");
    }

    /// A prospective picture fill previews the paper Apply leaves beneath it: a solid fill's
    /// colour is kept when a picture replaces it, while a gradient's or pattern's fallback is
    /// cleared and the picture sits on white.
    #[test]
    fn picture_preview_uses_the_paper_apply_keeps() {
        use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
        use wordcraft_doc::wordart::GradStop;
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 0])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("x")), Default::default());
        a.session.doc.media.insert("paper.png".into(), Arc::new(png));
        a.session.doc.settings.page_color = Some(Rgb(255, 0, 0));
        a.background.fill =
            DraftFill::Picture { media: Some("paper.png".into()), data: None, data_key: None, fill_type: "frame".into(), transparency: 100.0 };
        assert_eq!(picture_preview_paper(&a), Color32::from_rgb(255, 0, 0), "a replaced solid fill keeps its page colour");
        let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(40.0, 30.0));
        let ctx = egui::Context::default();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_picture_preview(&a, ui, ui.painter(), rect);
        });
        fn has_fill(shape: &egui::Shape, want: Color32) -> bool {
            match shape {
                egui::Shape::Rect(r) => r.fill == want,
                egui::Shape::Vec(v) => v.iter().any(|s| has_fill(s, want)),
                _ => false,
            }
        }
        let painted = out.shapes.iter().any(|clipped| has_fill(&clipped.shape, Color32::from_rgb(255, 0, 0)));
        out.drop_without_applying_deltas();
        assert!(painted, "the preview paints the retained red paper under the transparent picture");
        // A gradient's fallback colour is cleared by Apply, so the preview is white.
        a.session.doc.settings.page_gradient = Some(Gradient {
            stops: vec![
                GradStop { pos: 0.0, color: Rgb(255, 0, 0), transparency: 0.0 },
                GradStop { pos: 100.0, color: Rgb(0, 0, 255), transparency: 0.0 },
            ],
            kind: GradientKind::Linear { angle: 0.0, scaled: false },
            tile: None,
            rot_with_shape: false,
            flip: GradientFlip::None,
        });
        assert_eq!(picture_preview_paper(&a), Color32::WHITE, "a gradient's fallback is cleared under a picture");
        a.session.doc.settings.page_gradient = None;
        a.session.doc.settings.page_pattern = Some(PagePattern { preset: "pct20".into(), fore: Rgb::BLACK, back: Rgb::WHITE, transparency: 0.0 });
        assert_eq!(picture_preview_paper(&a), Color32::WHITE, "a pattern's fallback is cleared under a picture");
    }

    /// A tiled preview keeps the picture's aspect ratio: the applied fill tiles a picture at its
    /// natural size, so a 200×100 picture is drawn in 2:1 cells instead of being squeezed into
    /// squares.
    #[test]
    fn tiled_preview_cells_keep_the_pictures_aspect_ratio() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 60.0));
        let cells = tile_cells(egui::vec2(200.0, 100.0), area, 28.0);
        let (first, uv) = cells[0];
        assert!((first.width() - 56.0).abs() < 0.01 && (first.height() - 28.0).abs() < 0.01, "a 2:1 cell: {first:?}");
        assert_eq!(uv, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), "a whole cell shows the whole picture");
        // A clipped cell shows the part of the picture it covers.
        let (clipped, uv) = *cells.last().expect("the grid reaches the far corner");
        assert!(area.contains_rect(clipped), "{clipped:?} stays inside {area:?}");
        assert!(uv.width() <= 1.0 && uv.height() <= 1.0, "{uv:?}");
        // A square picture still tiles as squares.
        let square = tile_cells(egui::vec2(64.0, 64.0), area, 28.0);
        assert!((square[0].0.width() - 28.0).abs() < 0.01 && (square[0].0.height() - 28.0).abs() < 0.01, "{:?}", square[0].0);
    }
}
