//! Insert › Chart and the Chart Design tab: insert a chart, change its type, data, title, legend
//! and data labels.
//!
//! A chart is an inline [`InlineObject::Graphic`] whose graphic keeps its model
//! ([`ChartSpec`]); it is drawn by the same code that draws charts read from files, and saved as
//! a chart part with its data in it (see `wordcraft_docx::chart_xml`). Charts made by other
//! programs are shown as they are; the chart commands only edit charts with a model.

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::chart::{ChartAxis, ChartSeries, ChartSpec, ChartType, LegendPos, MAX_POINTS, MAX_SERIES, value_axis};
use wordcraft_doc::graphic::{Graphic, GraphicKind};
use wordcraft_doc::para::{Float, InlineObject};
use wordcraft_doc::props::Rgb;

use super::objects::selected;
use super::{delete_selection, sel_result};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

/// A new chart's size: 15 × 7.5 cm, points.
pub const DEFAULT_W: f32 = 15.0 / 2.54 * 72.0;
pub const DEFAULT_H: f32 = 7.5 / 2.54 * 72.0;

const TYPES: &str = "column|columnStacked|bar|barStacked|line|area|pie|doughnut|scatter";
const DATA: &str = r#"{"categories": [string], "series": [{"name": string, "values": [number|null]}]}"#;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("insert.chart", "Chart", "Insert › Illustrations", insert).params(
            r#"{"type"?: "column|columnStacked|bar|barStacked|line|area|pie|doughnut|scatter", "data"?: {"categories": [string], "series": [{"name": string, "values": [number|null]}]}, "title"?: string, "legend"?: "right|left|top|bottom|none", "dataLabels"?: bool, "width"?: pt, "height"?: pt} (no params: the chart type picker)"#,
        ),
        CommandSpec::new("chart.type", "Change Chart Type", "Chart Design › Type", |s, v| {
            let kind = chart_type(v)?.ok_or_else(|| CmdError::Params(format!("`type` is required: {TYPES}")))?;
            edit(s, |c| {
                // A scatter series is drawn as markers without a line; the other types draw it.
                if (c.kind == ChartType::Scatter) != (kind == ChartType::Scatter) {
                    for series in &mut c.series {
                        series.no_line = kind == ChartType::Scatter;
                        if series.no_line && series.markers == Some(false) {
                            series.markers = None;
                        }
                    }
                }
                // Pie and doughnut charts have a plain value axis and the other types a new
                // chart's value axis; an axis left as the old type had it takes the new type's.
                if c.kind.is_round() != kind.is_round() {
                    let (from, to) = if kind.is_round() { (value_axis(), ChartAxis::default()) } else { (ChartAxis::default(), value_axis()) };
                    if c.val_axis == from {
                        c.val_axis = to;
                    }
                }
                c.kind = kind;
                Ok(())
            })
        })
        .params(r#"{"type": "column|columnStacked|bar|barStacked|line|area|pie|doughnut|scatter"}"#)
        .when(has_chart),
        CommandSpec::new("chart.editData", "Edit Data", "Chart Design › Data", |s, v| {
            let d = v.get("data").unwrap_or(v);
            let (cats, series) = (d.get("categories"), d.get("series"));
            if cats.is_none() && series.is_none() {
                return Err(CmdError::Params(format!("`data` is required: {DATA}")));
            }
            let cats = cats.map(categories).transpose()?;
            let series = series.map(series_list).transpose()?;
            edit(s, move |c| {
                if let Some(cats) = &cats {
                    c.categories = cats.clone();
                }
                if let Some(series) = &series {
                    // Each series keeps the formatting of the one it replaces.
                    c.series = series
                        .iter()
                        .enumerate()
                        .map(|(i, (name, values))| match c.series.get(i) {
                            Some(old) => ChartSeries { name: name.clone(), values: values.clone(), ..old.clone() },
                            None => ChartSeries::new(c.kind, name.clone(), values.clone()),
                        })
                        .collect();
                }
                Ok(())
            })
        })
        .params(r#"{"data": {"categories"?: [string], "series"?: [{"name": string, "values": [number|null]}]}}"#)
        .when(has_chart),
        CommandSpec::new("chart.title", "Chart Title", "Chart Design › Chart Layouts › Add Chart Element", |s, v| {
            let text = match v.get("text") {
                Some(Value::String(t)) => Some(Some(t.clone())),
                Some(Value::Null) => Some(None),
                None => None,
                Some(_) => return Err(CmdError::Params("`text`: a string, or null for no title".into())),
            };
            edit(s, move |c| {
                c.title = match &text {
                    Some(t) => t.clone(),
                    // No text given: switch the title on (placeholder) or off.
                    None if c.title.is_some() => None,
                    None => Some("Chart Title".into()),
                };
                Ok(())
            })
        })
        .params(r#"{"text"?: string|null} (no text: switch the title on or off)"#)
        .when(has_chart),
        CommandSpec::new("chart.legend", "Legend", "Chart Design › Chart Layouts › Add Chart Element", |s, v| {
            let pos = match p::str(v, "pos").or_else(|| p::str(v, "position")) {
                Some(id) if id.eq_ignore_ascii_case("none") => Some(None),
                Some(id) => Some(Some(LegendPos::from_id(id).ok_or_else(|| CmdError::Params("`pos`: right|left|top|bottom|none".into()))?)),
                None => None,
            };
            edit(s, move |c| {
                c.legend = match pos {
                    Some(p) => p,
                    None if c.legend.is_some() => None,
                    None => Some(LegendPos::Bottom),
                };
                Ok(())
            })
        })
        .params(r#"{"pos"?: "right|left|top|bottom|none"} (no pos: switch the legend on or off)"#)
        .when(has_chart),
        CommandSpec::new("chart.dataLabels", "Data Labels", "Chart Design › Chart Layouts › Add Chart Element", |s, v| {
            let on = p::bool(v, "on").or_else(|| p::bool(v, "value"));
            edit(s, move |c| {
                c.data_labels = on.unwrap_or(!c.data_labels);
                // The chart's setting replaces each series' own.
                for series in &mut c.series {
                    series.labels = None;
                }
                Ok(())
            })
        })
        .params(r#"{"on"?: bool} (no value: switch the data labels on or off)"#)
        .when(has_chart),
        CommandSpec::new("chart.axis", "Format Axis", "Chart Design › Current Selection › Format Axis", |s, v| {
            let side = side(v)?;
            let axis = axis_of(v)?;
            edit_bound(s, v, move |c| {
                if c.kind.is_round() {
                    return Err(CmdError::Params("pie and doughnut charts have no axes".into()));
                }
                let a = side.pick(&mut c.cat_axis, &mut c.val_axis);
                if let Some(t) = &axis.title {
                    a.title = t.clone();
                }
                if let Some(m) = axis.min {
                    a.min = m;
                }
                if let Some(m) = axis.max {
                    a.max = m;
                }
                if let Some(f) = &axis.fmt {
                    a.fmt = Some(f.clone());
                }
                if let Some(g) = axis.gridlines {
                    a.gridlines = g;
                }
                if let Some(l) = axis.labels {
                    a.labels = l;
                }
                if let Some(l) = axis.line {
                    a.line = l;
                }
                Ok(())
            })
        })
        .params(r#"{"side"?: "category|value", "title"?: string|null, "min"?: number|null (null: Auto), "max"?: number|null (null: Auto), "format"?: string, "gridlines"?: bool, "labels"?: bool, "line"?: bool} (side: the category axis of a scatter chart is its x axis)"#)
        .when(|s| {
            has_chart(s).or_else(|| selected_chart(s).filter(|c| c.kind.is_round()).map(|_| "pie and doughnut charts have no axes"))
        }),
        CommandSpec::new("chart.series", "Format Series", "Chart Design › Current Selection › Format Series", |s, v| {
            let i = match v.get("index") {
                None | Some(Value::Null) => 0,
                Some(x) => p::u64(v, "index")
                    .filter(|_| x.as_f64().is_some_and(|f| f.fract() == 0.0))
                    .and_then(|i| usize::try_from(i).ok())
                    .ok_or_else(|| CmdError::Params(format!("`index`: a series number from 0, not `{x}`")))?,
            };
            let mut set = ChartSeries::default();
            let mut fill_auto = false;
            let mut line_auto = false;
            if let Some(x) = v.get("fill") {
                match x {
                    Value::String(t) if t.eq_ignore_ascii_case("none") => set.no_fill = true,
                    Value::String(t) if t.eq_ignore_ascii_case("auto") => fill_auto = true,
                    Value::String(t) => set.fill = Some(Rgb::parse(t).ok_or_else(|| CmdError::Params("`fill`: a colour as hex (RRGGBB), \"none\" or null".into()))?),
                    Value::Null => set.no_fill = true,
                    other => return Err(CmdError::Params(format!("`fill`: a colour as hex (RRGGBB), \"none\" or null, not `{other}`"))),
                }
            }
            if let Some(x) = v.get("line") {
                match x {
                    Value::String(t) if t.eq_ignore_ascii_case("none") => set.no_line = true,
                    Value::String(t) if t.eq_ignore_ascii_case("auto") => line_auto = true,
                    Value::Null => set.no_line = true,
                    Value::Number(n) => set.line_w = n.as_f64().filter(|w| w.is_finite()).map(|w| w.clamp(0.0, 20.0) as f32),
                    other => return Err(CmdError::Params(format!("`line`: a width in points, \"auto\", \"none\" or null, not `{other}`"))),
                }
            }
            set.markers = p::bool(v, "markers").or_else(|| p::bool(v, "marker"));
            let smooth = p::bool(v, "smooth");
            set.labels = p::bool(v, "labels").or_else(|| p::bool(v, "dataLabels"));
            let format = match v.get("format") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::String(code)) => Some(Some(code)),
                Some(_) => return Err(CmdError::Params("`format`: a number format string or null to use the chart default".into())),
            };
            let fill_or_line = v.get("fill").is_some() || v.get("line").is_some();
            edit_bound(s, v, move |c| {
                if c.kind.is_round() && fill_or_line {
                    return Err(CmdError::Params("series fill and line are unavailable for pie and doughnut charts".into()));
                }
                if !has_line_markers(c.kind) && (set.markers.is_some() || smooth.is_some()) {
                    return Err(CmdError::Params("markers and smoothing require a line or scatter chart".into()));
                }
                let n = c.series.len();
                let s = c.series.get_mut(i).ok_or_else(|| CmdError::Params(format!("`index` must be a series of the chart (0-based, {n} series)")))?;
                if fill_auto {
                    s.fill = None;
                    s.no_fill = false;
                }
                if let Some(f) = &set.fill {
                    s.fill = Some(*f);
                    s.no_fill = false;
                }
                if set.no_fill {
                    s.no_fill = true;
                    s.fill = None;
                }
                if line_auto {
                    s.line_w = None;
                    s.no_line = false;
                }
                if let Some(w) = set.line_w {
                    s.line_w = Some(w);
                    s.no_line = false;
                }
                if set.no_line {
                    s.no_line = true;
                }
                if set.markers.is_some() {
                    s.markers = set.markers;
                }
                if let Some(sm) = smooth {
                    s.smooth = sm;
                }
                if set.labels.is_some() {
                    s.labels = set.labels;
                }
                if let Some(f) = format {
                    s.fmt = f.cloned();
                }
                Ok(())
            })
        })
        .params(r#"{"index"?: 0-based series (default 0), "fill"?: "RRGGBB"|"auto" (the chart's accent colour, clears No fill)|null|"none", "line"?: number (pt)|"auto" (the automatic width, clears No line)|null|"none", "markers"?: bool, "smooth"?: bool, "labels"?: bool, "format"?: string|null (null: use the chart default)} (markers and smoothing: line or scatter; fill and line: unavailable for pie or doughnut)"#)
        .when(has_chart),
    ]
}

/// Whether the DOCX chart series supports markers and smoothing.
pub fn has_line_markers(kind: ChartType) -> bool {
    matches!(kind, ChartType::Line | ChartType::Scatter)
}

/// Which axis a command addresses.
struct Side(usize);

impl Side {
    fn pick<'a>(&self, cat: &'a mut ChartAxis, val: &'a mut ChartAxis) -> &'a mut ChartAxis {
        if self.0 == 0 { cat } else { val }
    }
}

fn side(v: &Value) -> Result<Side, CmdError> {
    match v.get("side") {
        None | Some(Value::Null) => Ok(Side(1)),
        Some(Value::String(id)) => match id.to_ascii_lowercase().as_str() {
            "category" | "cat" | "x" => Ok(Side(0)),
            "value" | "val" | "y" => Ok(Side(1)),
            other => Err(CmdError::Params(format!("`side`: category|value, not `{other}`"))),
        },
        Some(other) => Err(CmdError::Params(format!("`side`: category|value, not `{other}`"))),
    }
}

/// The axis fields a command sets (all optional; `None` fields are left alone).
struct AxisSet {
    title: Option<Option<String>>,
    /// `None`: key absent or not a number, leave the bound alone; `Some(None)`: `null`, back to
    /// Auto; `Some(Some(x))`: set it.
    min: Option<Option<f64>>,
    max: Option<Option<f64>>,
    fmt: Option<String>,
    gridlines: Option<bool>,
    labels: Option<bool>,
    line: Option<bool>,
}

fn axis_of(v: &Value) -> Result<AxisSet, CmdError> {
    let title = v.get("title").map(|t| match t {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    });
    // Absent: leave the bound; `null`: Auto; a finite number: set it; anything else is an error.
    let number_field = |v: &Value, key: &str| -> Result<Option<Option<f64>>, CmdError> {
        match v.get(key) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(x) => x
                .as_f64()
                .filter(|f| f.is_finite())
                .map(|f| Some(Some(f)))
                .ok_or_else(|| CmdError::Params(format!("`{key}`: a number, or null for Auto, not `{x}`"))),
        }
    };
    let set = AxisSet {
        title,
        min: number_field(v, "min")?,
        max: number_field(v, "max")?,
        fmt: match v.get("format") {
            None | Some(Value::Null) => None,
            Some(Value::String(code)) => Some(code.clone()),
            Some(other) => return Err(CmdError::Params(format!("`format`: a number format string, not `{other}`"))),
        },
        gridlines: p::bool(v, "gridlines"),
        labels: p::bool(v, "labels").or_else(|| p::bool(v, "tickLabels")),
        line: p::bool(v, "line"),
    };
    Ok(set)
}

/// The selected chart's model, when it has one.
pub fn selected_chart(s: &Session) -> Option<Arc<ChartSpec>> {
    match selected(s) {
        Some((_, InlineObject::Graphic { graphic, .. })) => graphic.chart.clone(),
        _ => None,
    }
}

fn has_chart(s: &Session) -> Option<&'static str> {
    match selected(s) {
        Some((_, InlineObject::Graphic { graphic, .. })) if graphic.chart.is_some() => None,
        Some((_, InlineObject::Graphic { graphic, .. })) if graphic.kind == GraphicKind::Chart => {
            Some("this chart was made in another program: WordCraft shows it but can't edit it")
        }
        _ => Some("select a chart first"),
    }
}

/// The graphic for `spec` drawn `w` × `h` points in the theme's colours.
pub fn chart_graphic(spec: ChartSpec, theme: &[Rgb], w: f32, h: f32) -> Graphic {
    let spec = spec.sanitized();
    let items = wordcraft_docx::chart_items(&spec, theme, w, h);
    Graphic { kind: GraphicKind::Chart, items, w, h, source: None, chart: Some(Arc::new(spec)), smart_art: None }
}

/// `type` of the params, if given.
fn chart_type(v: &Value) -> Result<Option<ChartType>, CmdError> {
    match p::str(v, "type") {
        Some(id) => ChartType::from_id(id).map(Some).ok_or_else(|| CmdError::Params(format!("unknown chart type `{id}`: {TYPES}"))),
        None if v.get("type").is_some_and(|t| !t.is_null()) => Err(CmdError::Params(format!("`type`: {TYPES}"))),
        None => Ok(None),
    }
}

fn insert(s: &mut Session, v: &Value) -> CmdResult {
    let kind = chart_type(v)?;
    // No type and no data: Insert › Chart's picker, as the ribbon button does.
    if kind.is_none() && v.get("data").is_none() {
        s.push_ui_request(json!({"open": "insertChart"}));
        return sel_result(s);
    }
    let kind = kind.unwrap_or_default();
    let mut spec = ChartSpec::sample(kind);
    if let Some(d) = v.get("data") {
        spec.categories = d.get("categories").map(categories).transpose()?.unwrap_or_default();
        spec.series = d
            .get("series")
            .map(series_list)
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .map(|(name, values)| ChartSeries::new(kind, name, values))
            .collect();
        if spec.series.is_empty() {
            return Err(CmdError::Params(format!("`data.series` needs at least one series: {DATA}")));
        }
    }
    spec.title = p::str(v, "title").map(str::to_string);
    match p::str(v, "legend") {
        Some(id) if id.eq_ignore_ascii_case("none") => spec.legend = None,
        Some(id) => spec.legend = Some(LegendPos::from_id(id).ok_or_else(|| CmdError::Params("`legend`: right|left|top|bottom|none".into()))?),
        None => {}
    }
    spec.data_labels = p::bool(v, "dataLabels").unwrap_or(false);
    // Fitted to the text width, as Word sizes a new chart.
    let max_w = s.doc.sections().first().map(|(_, sp)| sp.text_width()).unwrap_or(468.0).max(36.0);
    let w = p::f32(v, "width").unwrap_or(DEFAULT_W).clamp(36.0, 2000.0).min(max_w);
    let h = p::f32(v, "height").unwrap_or(DEFAULT_H).clamp(36.0, 2000.0);
    let graphic = chart_graphic(spec, &s.doc.settings.theme_colors, w, h);
    let out = json!({"chart": graphic.chart.as_deref(), "width": w, "height": h});
    let props = s.typing_props();
    let at = delete_selection(s)?;
    let obj = InlineObject::Graphic { w, h, alt: String::new(), float: Float::default(), graphic: Arc::new(graphic) };
    let end = s.doc.insert_object(&at, obj, &props)?;
    s.sel = Selection { anchor: at, focus: end };
    Ok(out)
}

/// Change the selected chart's model with `f`, then draw it again at its size.
fn edit(s: &mut Session, f: impl Fn(&mut ChartSpec) -> Result<(), CmdError>) -> CmdResult {
    edit_bound(s, &Value::Null, f)
}

/// The binding a form captures when it opens on the chart at `pos`: the document it opened in,
/// the chart's position, the paragraph's structural revision (`Paragraph::rev`, bumped by every
/// mutation of the paragraph, including inserting, deleting or moving an object in it) and the
/// chart model's revision (a hash of its serialised form). `None` when no editable chart sits at
/// `pos`. A submission carrying this binding edits only that chart, and only while the binding
/// still holds: the content hash alone cannot tell the opening chart from another chart with an
/// identical model moved into its position, so the paragraph revision refuses after any
/// structural change even when the model at the position is unchanged.
pub fn chart_binding(s: &Session, pos: &wordcraft_doc::Pos) -> Option<Value> {
    let para = s.doc.para_at(pos)?;
    let InlineObject::Graphic { graphic, .. } = para.object_at(pos.off)? else { return None };
    let spec = graphic.chart.as_deref()?;
    Some(json!({
        "chart": super::pos_json(pos),
        "chart_revision": chart_revision_of(spec),
        "chart_para_rev": para.rev,
        "chart_document": s.document_id(),
    }))
}

/// Like [`edit`], but a submission that carries the binding its form opened on edits only that
/// chart, and only while the binding still holds. A selection moved elsewhere, or an intervening
/// edit, move or replacement of the opening chart, refuses instead of editing the wrong chart or
/// overwriting the edit. A supplied `chart` that is unreadable or does not match refuses too: it
/// never falls back to the selected chart. Commands without a `chart` keep addressing the
/// selected chart.
fn edit_bound(s: &mut Session, v: &Value, f: impl Fn(&mut ChartSpec) -> Result<(), CmdError>) -> CmdResult {
    if v.get("chart").is_some() {
        let bound = super::parse_pos(v.get("chart").expect("checked above"))
            .ok_or_else(|| CmdError::Params("`chart`: a chart position (the binding a form opened with)".into()))?;
        let revision =
            v.get("chart_revision").and_then(Value::as_u64).ok_or_else(|| CmdError::Params("`chart_revision` is required with `chart`".into()))?;
        let para_rev =
            v.get("chart_para_rev").and_then(Value::as_u64).ok_or_else(|| CmdError::Params("`chart_para_rev` is required with `chart`".into()))?;
        let document =
            v.get("chart_document").and_then(Value::as_u64).ok_or_else(|| CmdError::Params("`chart_document` is required with `chart`".into()))?;
        if s.document_id() != document {
            return Err(CmdError::Disabled("the form opened on another document; reopen the form".into()));
        }
        let Some(para) = s.doc.para_at(&bound) else { return Err(CmdError::Disabled("the chart the form opened on is gone".into())) };
        if para.rev != para_rev {
            return Err(CmdError::Disabled("the chart's paragraph changed since the form opened; reopen the form".into()));
        }
        let Some(InlineObject::Graphic { graphic, .. }) = para.object_at(bound.off) else {
            return Err(CmdError::Disabled("the chart the form opened on is gone".into()));
        };
        let Some(spec) = graphic.chart.as_deref() else { return Err(CmdError::Disabled("this chart can't be edited".into())) };
        if chart_revision_of(spec) != revision {
            return Err(CmdError::Disabled("the chart changed since the form opened; reopen the form".into()));
        }
        let (w, h) = match para.object_at(bound.off) {
            Some(InlineObject::Graphic { w, h, .. }) => (*w, *h),
            _ => return Err(CmdError::Disabled("the chart the form opened on is gone".into())),
        };
        let mut spec = spec.clone();
        f(&mut spec)?;
        let next = Arc::new(chart_graphic(spec, &s.doc.settings.theme_colors, w, h));
        let out = json!({"chart": next.chart.as_deref()});
        let para = s.doc.para_mut(bound.story, &bound.path)?;
        if let Some(InlineObject::Graphic { graphic, .. }) = para.object_at_mut(bound.off) {
            *graphic = next;
        }
        para.touch();
        return Ok(out);
    }
    let (pos, obj) = selected(s).ok_or_else(|| CmdError::Disabled("select a chart first".into()))?;
    let InlineObject::Graphic { w, h, graphic, .. } = obj else { return Err(CmdError::Disabled("select a chart first".into())) };
    let mut spec = graphic.chart.as_deref().cloned().ok_or_else(|| CmdError::Disabled("this chart can't be edited".into()))?;
    f(&mut spec)?;
    let next = Arc::new(chart_graphic(spec, &s.doc.settings.theme_colors, w, h));
    let out = json!({"chart": next.chart.as_deref()});
    let para = s.doc.para_mut(pos.story, &pos.path)?;
    if let Some(InlineObject::Graphic { graphic, .. }) = para.object_at_mut(pos.off) {
        *graphic = next;
    }
    para.touch();
    Ok(out)
}

/// The revision of the chart at `pos`: its model, serialised, as a fingerprint. Any change to
/// the chart moves it, so a form's opening revision goes stale on any intervening edit.
pub fn chart_revision(s: &Session, pos: &wordcraft_doc::Pos) -> Option<u64> {
    let para = s.doc.para_at(pos)?;
    let InlineObject::Graphic { graphic, .. } = para.object_at(pos.off)? else { return None };
    graphic.chart.as_deref().map(chart_revision_of)
}

/// The revision of a chart model: a stable hash of its serialised form.
fn chart_revision_of(spec: &ChartSpec) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    serde_json::to_string(spec).map(|text| text.hash(&mut hasher)).unwrap_or(());
    hasher.finish()
}

/// Draw the chart of `o` again at its current size (after a resize, or when it opens), if it
/// has a model. It keeps the chart as read (its `source`): the chart itself is unchanged, and
/// saving writes that back with the look WordCraft doesn't model.
pub fn redraw(o: &mut InlineObject, theme: &[Rgb]) {
    if let InlineObject::Graphic { w, h, graphic, .. } = o
        && let Some(spec) = graphic.chart.as_deref()
    {
        let source = graphic.source.clone();
        *graphic = Arc::new(Graphic { source, ..chart_graphic(spec.clone(), theme, *w, *h) });
    }
}

/// Category labels from JSON: strings, or numbers written as text.
fn categories(v: &Value) -> Result<Vec<String>, CmdError> {
    let a = v.as_array().ok_or_else(|| CmdError::Params("`categories`: an array of strings".into()))?;
    Ok(a.iter().take(MAX_POINTS).map(cell_text).collect())
}

fn cell_text(v: &Value) -> String {
    match v {
        Value::String(t) => wordcraft_doc::chart::clean_text(t),
        Value::Null => String::new(),
        other => wordcraft_doc::chart::clean_text(&other.to_string()),
    }
}

/// Series names and values from JSON: `[{"name", "values": [number|null|numeric string]}]`.
fn series_list(v: &Value) -> Result<Vec<(String, Vec<Option<f64>>)>, CmdError> {
    let a = v.as_array().ok_or_else(|| CmdError::Params(format!("`series`: {DATA}")))?;
    a.iter()
        .take(MAX_SERIES)
        .map(|s| {
            let name = s.get("name").map(cell_text).unwrap_or_default();
            let values = match s.get("values") {
                Some(Value::Array(vals)) => vals.iter().take(MAX_POINTS).map(number).collect(),
                None | Some(Value::Null) => Vec::new(),
                Some(_) => return Err(CmdError::Params("`values`: an array of numbers (null for none)".into())),
            };
            Ok((name, values))
        })
        .collect()
}

/// A value: a number, or text that reads as one; anything else (or not finite) is no value.
fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(t) => t.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|x| x.is_finite())
}
