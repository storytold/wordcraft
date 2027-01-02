use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, FieldLayout, Props as _, Show as _, ShowContainer as _, SideLabel};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{FieldDecimals, SliderField, SliderFieldLayout};
use craft::ui::layout_components::Stack;
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Label, LengthUnits, UnitKind};
use craft::ui::sections::Section;
use craft::ui::style::TypeRole;
use craft::ui::text::NumberField;
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use wordcraft_engine::cmd::objects::{drawn_frame_size, fit_size};

use super::{DialogId, WordApp, length_field, percent_field, points};
use crate::dialogs::host::{Asks, Filed, FormHost, WordForm, captioned, labelled};

// ---------------------------------------------------------------------------------------------
// Size

/// The Size dialog's fields (Picture Format › Size launcher, #2573) for the selected picture or
/// shape. Lengths are in points; the fields show them in the interface unit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SizeForm {
    /// Where the object sized is (the selected one when the dialog opened).
    #[serde(skip_deserializing)]
    pub at: wordcraft_doc::Pos,
    pub width: f32,
    pub height: f32,
    /// Changing one side changes the other in proportion (on for pictures, as in Word).
    pub lock: bool,
    /// The scale counts from the original size; otherwise from the size the dialog opened with.
    pub relative: bool,
    /// The size the dialog opened with.
    pub start: (f32, f32),
    /// The width and height as the dialog's own controls left them. A field set through automation
    /// differs from it until [`Self::settle`] applies it as a typed edit is applied.
    settled: (f32, f32),
    /// What the crop leaves of the picture's original size: Reset's size. None for a shape, or a
    /// picture whose image can't be read.
    pub original: Option<(f32, f32)>,
    /// The original size before the crop, and a bitmap's pixels, as shown.
    pub uncropped: Option<(f32, f32)>,
    pub pixels: Option<(u32, u32)>,
    /// Picture resolution (Reduce Picture Size); None for a shape, or a picture whose header
    /// can't be read.
    pub reduce: Option<ReduceForm>,
    /// What the form was read from (see [`seen`]).
    #[serde(skip)]
    seen: Seen,
    /// The picture memory limit [`Self::reduce`] was read at.
    #[serde(skip)]
    budget: u64,
    /// The user's length unit, which only the app knows; read with the form.
    #[serde(skip)]
    lengths: Option<LengthUnits>,
}

/// An object's picture, crop and shown size, bit for bit: what [`SizeForm::follow`] compares.
type Seen = (String, [u32; 4], [u32; 2]);

fn seen(o: &wordcraft_doc::para::InlineObject, (w, h): (f32, f32)) -> Seen {
    match o {
        wordcraft_doc::para::InlineObject::Image { media, crop, .. } => (media.clone(), crop.map(f32::to_bits), [w.to_bits(), h.to_bits()]),
        _ => (String::new(), [0; 4], [w.to_bits(), h.to_bits()]),
    }
}

impl SizeForm {
    /// The selected picture's or shape's size; None when nothing that has one is selected.
    pub fn read(app: &mut WordApp) -> Option<SizeForm> {
        use wordcraft_doc::para::InlineObject;
        let (at, o) = wordcraft_engine::cmd::objects::selected(&app.session)?;
        let (w, h) = drawn_frame_size(&mut app.session, &at, o.frame()?);
        let full = match &o {
            InlineObject::Image { media, .. } => wordcraft_engine::cmd::objects::original_size(&app.session, media),
            _ => None,
        };
        let original = wordcraft_engine::cmd::objects::cropped_original_size(&app.session, &o);
        let reduce = ReduceForm::read(app, &o, (w, h));
        Some(SizeForm {
            at,
            width: w,
            height: h,
            lock: matches!(o, InlineObject::Image { .. }),
            relative: original.is_some(),
            start: (w, h),
            settled: (w, h),
            original,
            uncropped: full.map(|f| (f.w, f.h)),
            pixels: full.and_then(|f| f.pixels),
            reduce,
            seen: seen(&o, (w, h)),
            budget: wordcraft_geom::decode_budget(),
            lengths: Some(crate::options::lengths(app.session.units())),
        })
    }

    /// Follow the selection: dialogs aren't modal, so a click on the page may pick another object,
    /// and the ribbon or the handles may crop, change or resize this one. The form then starts over
    /// on what is selected, or there is nothing to size (false: close the dialog). OK and Reset
    /// never work from numbers read from another object or an older state of this one.
    ///
    /// Two changes keep what was typed: a new picture memory limit reads only the Picture
    /// resolution section again, and Reduce (only the picture's data changes) keeps the sizes.
    pub fn follow(&mut self, app: &mut WordApp) -> bool {
        match wordcraft_engine::cmd::objects::selected(&app.session) {
            Some((at, o)) => match o.frame().map(|frame| drawn_frame_size(&mut app.session, &at, frame)) {
                Some(drawn) if at == self.at && seen(&o, drawn) == self.seen => {
                    if self.budget != wordcraft_geom::decode_budget() {
                        self.budget = wordcraft_geom::decode_budget();
                        self.reduce = ReduceForm::read(app, &o, drawn);
                    }
                    true
                }
                _ => match SizeForm::read(app) {
                    Some(mut f) => {
                        if f.at == self.at && (&f.seen.1, &f.seen.2) == (&self.seen.1, &self.seen.2) {
                            (f.width, f.height, f.lock, f.relative, f.start, f.settled) =
                                (self.width, self.height, self.lock, self.relative, self.start, self.settled);
                        }
                        *self = f;
                        true
                    }
                    None => false,
                },
            },
            None => false,
        }
    }

    /// What the scale counts from.
    fn base(&self) -> (f32, f32) {
        match self.original {
            Some(o) if self.relative => o,
            _ => self.start,
        }
    }

    /// The width and height as percentages of [`Self::base`].
    pub fn scale(&self) -> (f32, f32) {
        let (bw, bh) = self.base();
        (self.width / bw.max(0.01) * 100.0, self.height / bh.max(0.01) * 100.0)
    }

    /// A new width; locked, the height follows in proportion, both kept within 1–4000 pt by one
    /// factor (as `picture.size` does), so the limit never changes the shape.
    pub fn set_width(&mut self, w: f32) {
        if self.lock && self.width > 0.0 {
            (self.width, self.height) = fit_size(w, self.height * w / self.width, true);
        } else {
            self.width = fit_size(w, self.height, false).0;
        }
        self.settled = (self.width, self.height);
    }

    /// A new height; locked, the width follows (see [`Self::set_width`]).
    pub fn set_height(&mut self, h: f32) {
        if self.lock && self.height > 0.0 {
            (self.width, self.height) = fit_size(self.width * h / self.height, h, true);
        } else {
            self.height = fit_size(self.width, h, false).1;
        }
        self.settled = (self.width, self.height);
    }

    /// The width as a percentage of [`Self::base`].
    pub fn set_scale_width(&mut self, percent: f32) {
        self.set_width(self.base().0 * percent / 100.0);
    }

    /// The height as a percentage of [`Self::base`].
    pub fn set_scale_height(&mut self, percent: f32) {
        self.set_height(self.base().1 * percent / 100.0);
    }

    /// Reset: the picture's original size, less what is cropped; one past 4000 pt (a large photo)
    /// shrinks as a whole.
    pub fn reset(&mut self) {
        if let Some((w, h)) = self.original {
            (self.width, self.height) = fit_size(w, h, true);
            self.settled = (self.width, self.height);
        }
    }

    /// Apply a width or height that was put in the field without the setters (automation sets a
    /// field through the form's JSON) as a typed one is: within the limits, and with the other side
    /// following in proportion while the aspect ratio is locked.
    fn settle(&mut self) {
        let (w, h) = (self.width, self.height);
        let was = self.settled;
        if (w, h) == was {
            return;
        }
        (self.width, self.height) = was;
        if w != was.0 {
            self.set_width(w);
        }
        if h != was.1 {
            self.set_height(h);
        }
        self.settled = (self.width, self.height);
    }

    /// Whether the width and the height differ from the size the dialog opened with: the sides OK
    /// sends, so a side left alone keeps its share (#9845). Read from the values and not kept as
    /// flags: a field set through automation counts (#9930), and a side typed back to what it
    /// was does not (#9931).
    fn edited(&self) -> (bool, bool) {
        (self.width != self.start.0, self.height != self.start.1)
    }

    /// `picture.size` parameters: only the sides changed here.
    pub fn params(&self) -> Value {
        let (width, height) = self.edited();
        let mut map = serde_json::Map::new();
        if width {
            map.insert("width".into(), json!(self.width));
        }
        if height {
            map.insert("height".into(), json!(self.height));
        }
        map.insert("lockAspect".into(), json!(false));
        Value::Object(map)
    }
}

impl WordForm for SizeForm {
    fn key(&self) -> &'static str {
        "pictureSize"
    }

    fn title(&self) -> Label {
        tl!("Size").to_string().into()
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, asks: &mut Vec<Asks>) -> bool {
        self.settle();
        let lengths = self.lengths.unwrap_or_else(points);
        // A value already outside the range (a 1 px picture is 0.75 pt) is shown as it is; only a typed
        // change is applied.
        Section::new(tl!("Size").to_string()).show(ui, |ui, _| {
            let mut h = self.height;
            if length_field(ui, tl!("Height:"), &mut h, lengths, 1.0..=4000.0, true) {
                self.set_height(h);
            }
            let mut w = self.width;
            if length_field(ui, tl!("Width:"), &mut w, lengths, 1.0..=4000.0, true) {
                self.set_width(w);
            }
        });
        Section::new(tl!("Scale").to_string()).show(ui, |ui, _| {
            let (mut sw, mut sh) = self.scale();
            if percent_field(ui, tl!("Height:"), &mut sh, 1.0..=10_000.0) {
                self.set_scale_height(sh);
            }
            if percent_field(ui, tl!("Width:"), &mut sw, 1.0..=10_000.0) {
                self.set_scale_width(sw);
            }
            let original = self.original.is_some();
            Checkbox::new(Bind::bound(&mut self.lock)).label(tl!("Lock aspect ratio").to_string()).show(ui);
            Checkbox::new(Bind::bound(&mut self.relative)).label(tl!("Relative to original picture size").to_string()).enabled(original).show(ui);
        });
        if let Some((mut w, mut h)) = self.uncropped {
            Section::new(tl!("Original size").to_string()).show(ui, |ui, _| {
                length_field(ui, tl!("Height:"), &mut h, lengths, 0.0..=f64::MAX, false);
                length_field(ui, tl!("Width:"), &mut w, lengths, 0.0..=f64::MAX, false);
                if let Some((pw, ph)) = self.pixels {
                    let (pw, ph) = (pw.to_string(), ph.to_string());
                    Text::new(crate::i18n::fmt(tl!("{width} × {height} pixels"), &[("width", &pw), ("height", &ph)])).show(ui);
                }
                if Button::new(tl!("Reset").to_string()).show(ui).clicked() {
                    self.reset();
                }
            });
        }
        if let Some(reduce) = &mut self.reduce {
            reduce.show(ui, asks);
        }
        true
    }

    /// Reduce: runs and announces `picture.reduce` (the picture changes away from the focus).
    fn applied(&mut self, app: &mut WordApp, filed: Filed, _outcome: Result<&[Value], &str>) {
        if let (Filed::Act(REDUCE), Some(reduce)) = (filed, &self.reduce) {
            crate::too_large_bar::reduce(app, reduce.params());
        }
    }

    fn commands(&self) -> Vec<(String, Value)> {
        let mut form = self.clone();
        form.settle();
        if form.edited() == (false, false) {
            return Vec::new();
        }
        vec![("picture.size".to_string(), form.params())]
    }
}

/// The Size dialog's body action that reduces the picture ([`Asks::Act`]).
const REDUCE: u32 = 0;

/// The Size dialog's Picture resolution section: Reduce Picture Size (`picture.reduce`) for the
/// picture, every picture, or every picture too large to show.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReduceForm {
    /// The picture's pixels as they are (after any earlier edit).
    pub pixels: (u32, u32),
    /// Whether it shows within the picture memory limit.
    pub shows: bool,
    /// The most each side keeps for it to show, percent (at least 1), and the size that is.
    pub fit_percent: f64,
    pub fit: (u32, u32),
    /// Pixels an inch at its size on the page, its crop counted; None when it isn't shown at a size.
    pub ppi: Option<f64>,
    /// Each side kept, percent: the slider.
    pub percent: f64,
    /// `picture.reduce`'s `target`: `selected`, `all` or `tooLarge`.
    pub target: String,
}

impl ReduceForm {
    fn read(app: &WordApp, o: &wordcraft_doc::para::InlineObject, shown: (f32, f32)) -> Option<ReduceForm> {
        let wordcraft_doc::para::InlineObject::Image { crop, .. } = o else { return None };
        let fit = wordcraft_engine::cmd::objects::reduce_fit_shown(&app.session, o, shown)?;
        // Whole percents, rounded down, so the starting one never asks for more than shows.
        let percent = |ratio: f64| (ratio * 100.0).floor().clamp(1.0, 100.0);
        Some(ReduceForm {
            pixels: fit.pixels,
            shows: fit.shows,
            fit_percent: percent(fit.fit_ratio()),
            fit: fit.fit,
            ppi: wordcraft_geom::shown_ppi(fit.pixels, shown, wordcraft_engine::cmd::objects::visible_share(*crop)),
            percent: percent(fit.start_ratio()),
            target: "selected".to_string(),
        })
    }

    /// The pixels each side keeps at the slider's percent; the fit when the slider is at the most
    /// that shows but whole percents can't come down to it (a fit under 1%).
    fn reduced(&self) -> (u32, u32) {
        let (w, h) = wordcraft_geom::reduced_size(self.pixels.0, self.pixels.1, self.percent / 100.0);
        if !self.shows && self.percent <= self.fit_percent && (w > self.fit.0 || h > self.fit.1) { self.fit } else { (w, h) }
    }

    /// `picture.reduce` parameters: the slider's ratio for this picture (its exact fit at
    /// [`Self::reduced`]'s), its resolution for every picture (each at its own size on the page),
    /// and each one's own fit for the pictures too large to show.
    pub fn params(&self) -> Value {
        match self.target.as_str() {
            "tooLarge" => json!({"fit": true, "target": "tooLarge"}),
            "all" => match self.ppi {
                Some(ppi) => json!({"ppi": (ppi * self.percent / 100.0).round().max(1.0), "target": "all"}),
                None => json!({"ratio": self.percent / 100.0, "target": "all"}),
            },
            _ if !self.shows && self.reduced() == self.fit => json!({"fit": true}),
            _ => json!({"ratio": self.percent / 100.0}),
        }
    }

    fn show(&mut self, ui: &mut Ui, asks: &mut Vec<Asks>) {
        Section::new(tl!("Picture resolution").to_string()).show(ui, |ui, _| {
            if !self.shows {
                let most = format!("{:.0}", self.fit_percent);
                let line = tl!("This picture is too large to show. Reduce it to {percent}% or less to show it.");
                Text::new(crate::i18n::fmt(line, &[("percent", &most)])).show(ui);
            }
            SliderField::new(tl!("Reduce to"), Bind::bound(&mut self.percent), 1.0..=100.0)
                .step(1.0)
                .field_decimals(FieldDecimals::Fixed(0))
                .layout(SliderFieldLayout::Inline)
                .unit_kind(UnitKind::Percent)
                .show(ui);
            let (w, h) = self.reduced();
            let mib = (u64::from(w) * u64::from(h) * 8).div_ceil(wordcraft_engine::MIB).to_string();
            let (ws, hs) = (w.to_string(), h.to_string());
            let size = crate::i18n::fmt(tl!("{width} × {height} pixels, {mib} MiB to show"), &[("width", &ws), ("height", &hs), ("mib", &mib)]);
            Text::new(size).role(TypeRole::Caption).show(ui);
            if let Some(ppi) = self.ppi {
                let at = format!("{:.0}", ppi * self.percent / 100.0);
                let line = if ppi <= f64::from(wordcraft_engine::cmd::objects::PRINT_PPI) {
                    crate::i18n::fmt(tl!("{ppi} ppi at this size: no more than print needs already"), &[("ppi", &at)])
                } else {
                    crate::i18n::fmt(tl!("{ppi} ppi at this size (print needs about 220)"), &[("ppi", &at)])
                };
                Text::new(line).role(TypeRole::Caption).shade(Shade::Faint).show(ui);
            }
            captioned(ui, tl!("Apply to").to_string(), |name, ui| {
                RadioGroup::new(name, Bind::bound(&mut self.target)).show(ui, |ui, _| {
                    Stack::new().show(ui, |ui, _| {
                        Radio::new("selected".to_string()).label(tl!("This picture").to_string()).show(ui);
                        Radio::new("all".to_string()).label(tl!("All pictures, to this resolution").to_string()).show(ui);
                        Radio::new("tooLarge".to_string())
                            .label(tl!("All pictures too large to show, each to the size that shows").to_string())
                            .show(ui);
                    });
                });
            });
            let unchanged = self.target == "selected" && self.reduced() == self.pixels;
            if Button::new(tl!("Reduce").to_string()).enabled(!unchanged).show(ui).clicked() {
                asks.push(Asks::Act(REDUCE));
            }
        });
    }
}

/// Runs `follow` on the form of the open dialog `id`, writing it back only when it changed, so what the user is
/// typing survives a pass that follows nothing. False when the dialog has no form or `follow` says to close.
fn follow_form<F: WordForm>(app: &mut WordApp, id: DialogId, follow: impl FnOnce(&mut F, &mut WordApp) -> bool) -> bool {
    let Some(mut form) = app.dialog_host.get_by_id::<FormHost<F>>(id).map(|h| h.form().clone()) else {
        return false;
    };
    let keep = follow(&mut form, app);
    if let Some(host) = app.dialog_host.get_mut_by_id::<FormHost<F>>(id)
        && *host.form() != form
    {
        *host.form_mut() = form;
    }
    keep
}

/// The Size dialog's per-pass hook: follows the selection and closes the dialog when nothing is left to size.
pub(super) fn prepare_size(app: &mut WordApp, id: DialogId) {
    if !follow_form::<SizeForm>(app, id, |f, app| f.follow(app)) {
        // The hook has no `Context`, so the host closes the dialog at its next `run`.
        app.dialog_host.close_by_id(id);
    }
}

/// The Page Number Format dialog's per-pass hook: follows the caret to its section.
pub(super) fn prepare_page_numbers(app: &mut WordApp, id: DialogId) {
    follow_form::<PageNumbersForm>(app, id, |f, app| {
        f.follow(app);
        true
    });
}

// ---------------------------------------------------------------------------------------------
// Format Page Numbers

/// The Format Page Numbers dialog's fields (#1113): the number format, and where numbering
/// starts — `cont` numbers on from the section before (no `w:start`), else the pages start at
/// `start`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PageNumbersForm {
    /// The section the fields were read from (see [`Self::follow`]).
    pub section: usize,
    /// OOXML number format (`decimal`, `upperRoman`, …).
    pub format: String,
    pub cont: bool,
    pub start: u32,
    #[serde(skip)]
    before_edit: Option<(usize, u32, bool)>,
}

impl PageNumbersForm {
    /// The section's numbering as it is at the caret.
    pub fn read(app: &WordApp) -> PageNumbersForm {
        let sp = wordcraft_engine::cmd::page::sect(&app.session);
        PageNumbersForm {
            section: wordcraft_engine::cmd::page::section_index_of_focus(&app.session),
            format: sp.page_num_format.ooxml().to_string(),
            cont: sp.page_num_start.is_none(),
            start: sp.page_num_start.unwrap_or(1).min(100_000),
            before_edit: None,
        }
    }

    /// Follow the caret: dialogs aren't modal, so a click on the page may move it to another
    /// section. The form then shows that section's numbering, so OK never writes numbers read
    /// from another one (the Size dialog follows its object the same way).
    pub fn follow(&mut self, app: &WordApp) {
        if self.section != wordcraft_engine::cmd::page::section_index_of_focus(&app.session) {
            *self = PageNumbersForm::read(app);
        }
    }

    /// `layout.pageNumberFormat` parameters: no `start` (null) when the pages number on from the
    /// section before.
    pub fn params(&self) -> Value {
        let start = if self.cont { Value::Null } else { json!(self.start) };
        json!({"format": self.format, "start": start})
    }
}

/// Parse a starting page number typed into `Start at:`: a decimal number, or a Roman numeral or
/// letter sequence (`i`, `iv`, `a`, `aa`…).
pub(super) fn parse_page_start(s: &str, format: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(n) = s.parse::<f64>() {
        return (n.is_finite() && n.fract() == 0.0).then_some(n);
    }
    if matches!(format, "lowerLetter" | "upperLetter") {
        parse_letters(s).or_else(|| parse_roman(s)).map(f64::from)
    } else {
        parse_roman(s).or_else(|| parse_letters(s)).map(f64::from)
    }
}

/// Parse a canonical Roman numeral (`i`..`mmmcmxcix`, case-insensitive) into its page number.
fn parse_roman(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let val = |b: u8| match b.to_ascii_lowercase() {
        b'i' => Some(1u32),
        b'v' => Some(5),
        b'x' => Some(10),
        b'l' => Some(50),
        b'c' => Some(100),
        b'd' => Some(500),
        b'm' => Some(1000),
        _ => None,
    };
    let mut total = 0u32;
    let mut prev = 0u32;
    for &b in s.as_bytes().iter().rev() {
        let v = val(b)?;
        if v < prev {
            total = total.checked_sub(v)?;
        } else {
            total = total.checked_add(v)?;
            prev = v;
        }
    }
    (total > 0 && wordcraft_doc::section::roman(total).eq_ignore_ascii_case(s)).then_some(total)
}

/// Parse a repeated-letter page numeral (`a`..`z`, `aa`..`zz`, case-insensitive) into its page number.
fn parse_letters(s: &str) -> Option<u32> {
    let first = s.chars().next()?.to_ascii_lowercase();
    if !first.is_ascii_lowercase() || !s.chars().all(|c| c.eq_ignore_ascii_case(&first)) {
        return None;
    }
    let count = u32::try_from(s.len()).ok()?;
    (1..=30).contains(&count).then(|| (count - 1) * 26 + u32::from(first as u8 - b'a') + 1)
}

impl WordForm for PageNumbersForm {
    fn key(&self) -> &'static str {
        "pageNumbers"
    }

    fn title(&self) -> Label {
        tl!("Page Number Format").to_string().into()
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        let formats: Vec<Entry<String>> =
            crate::dialogs_notes::FORMATS.iter().map(|(v, l)| Entry::new((*v).to_string(), tl!(l).to_string())).collect();
        labelled(ui, tl!("Number format").to_string(), |name, ui| Select::new(name, Bind::bound(&mut self.format), &formats).show(ui));
        let cont_before_radio = self.cont;
        captioned(ui, tl!("Page numbering").to_string(), |name, ui| {
            RadioGroup::new(name, Bind::bound(&mut self.cont)).show(ui, |ui, _| {
                Stack::new().show(ui, |ui, cx| {
                    cx.labelled(
                        ui,
                        0,
                        Label::from(tl!("Continue from previous section")),
                        SideLabel::new().layout(FieldLayout::After),
                        Radio::new(true),
                    );
                    cx.labelled(ui, 1, Label::from(tl!("Start at:")), SideLabel::new().layout(FieldLayout::After), Radio::new(false));
                });
            })
        });
        let radio_changed = self.cont != cont_before_radio;
        if radio_changed {
            self.before_edit = None;
        }
        let fmt = self.format.clone();
        let codec = craft::behavior::NumberCodec::new(craft::behavior::Reader::new(), 0).or_parse(move |s| parse_page_start(s, &fmt));
        let out =
            NumberField::new(tl!("Start at:").to_string(), Bind::given(Some(f64::from(self.start)))).codec(codec).range(0.0..=100_000.0).show(ui);
        let clamp_start = |n: f64| (n.round().max(0.0) as u32).clamp(0, 100_000);
        for event in out.edit.events.iter() {
            match event {
                craft::behavior::EditEvent::Begin { .. } => {
                    self.before_edit = Some((self.section, self.start, self.cont));
                }
                craft::behavior::EditEvent::Update { value: Some(n), .. } => {
                    self.before_edit.get_or_insert((self.section, self.start, self.cont));
                    self.start = clamp_start(*n);
                    self.cont = false;
                }
                craft::behavior::EditEvent::Commit { after, .. } | craft::behavior::EditEvent::Set { after, .. } => {
                    self.before_edit = None;
                    if !radio_changed && let Some(n) = after {
                        self.start = clamp_start(*n);
                        self.cont = false;
                    }
                }
                craft::behavior::EditEvent::Cancel { .. } => {
                    if let Some((sec, start, cont)) = self.before_edit.take()
                        && sec == self.section
                    {
                        self.start = start;
                        self.cont = cont;
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("layout.pageNumberFormat".to_string(), self.params())]
    }
}
