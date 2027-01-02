//! Style markers (Home › Styles): which style each paragraph and piece of text has, and where
//! formatting was applied by hand, marked on the page itself. On screen only: never printed,
//! exported or saved. The front end draws the marks; this module numbers the styles, tells direct
//! formatting from the style's own, and reports both without a window.
//!
//! Behaviour from public help pages on the equivalent option of Word for Mac: numbers and colours
//! are assigned by the program, linked styles count as one, and marks stay off paper and PDF.

use std::collections::HashMap;

use serde_json::{Value, json};
use wordcraft_doc::props::{CharProps, ParaProps};
use wordcraft_doc::{Document, Paragraph, StoryRef, StyleKind, StyleSheet};

use crate::{CmdResult, CommandSpec, Session, p};

/// The style of a paragraph that names none.
const DEFAULT_STYLE: &str = "Normal";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("styles.markers", "Style Markers", "Home › Styles", |s, v| {
            s.view.style_markers = p::bool(v, "value").unwrap_or(!s.view.style_markers);
            Ok(json!({"value": s.view.style_markers}))
        })
        .params(r#"{"value"?: bool}"#)
        .pure(),
        // The markers' badges show the styles' names where they fit, or only the numbers.
        CommandSpec::new("styles.markerNames", "Style Names", "Home › Styles", |s, v| {
            s.view.style_marker_names = p::bool(v, "value").unwrap_or(!s.view.style_marker_names);
            Ok(json!({"value": s.view.style_marker_names}))
        })
        .params(r#"{"value"?: bool}"#)
        .pure(),
        CommandSpec::new("styles.directMarkers", "Direct Formatting Markers", "Home › Styles", |s, v| {
            s.view.direct_markers = p::bool(v, "value").unwrap_or(!s.view.direct_markers);
            Ok(json!({"value": s.view.direct_markers}))
        })
        .params(r#"{"value"?: bool}"#)
        .pure(),
        // What the markers show, for the whole document: the styles in use and how much is formatted by hand.
        CommandSpec::new("styles.markerList", "List Style Markers", "Home › Styles", report).pure(),
    ]
}

/// Each paragraph and character style's marker number, from 1 in style sheet order, so editing text
/// never renumbers a style. A linked character style has its paragraph style's number.
pub fn numbers(styles: &StyleSheet) -> HashMap<&str, usize> {
    let marked = |kind| matches!(kind, StyleKind::Paragraph | StyleKind::Character);
    let mut out = HashMap::new();
    let mut next = 1;
    for st in styles.styles.iter().filter(|st| marked(st.kind)) {
        if out.contains_key(st.id.as_str()) {
            continue;
        }
        out.insert(st.id.as_str(), next);
        if let Some(other) = st.linked.as_deref().and_then(|id| styles.get(id)).filter(|o| marked(o.kind) && o.kind != st.kind) {
            out.entry(other.id.as_str()).or_insert(next);
        }
        next += 1;
    }
    out
}

/// The id of the style a paragraph has.
pub fn para_style(props: &ParaProps) -> &str {
    props.style.as_deref().unwrap_or(DEFAULT_STYLE)
}

/// Whether the paragraph's own formatting changes how its style looks. Lists and tracked changes
/// don't count, as in the Style Inspector.
pub fn para_is_direct(styles: &StyleSheet, props: &ParaProps) -> bool {
    let plain = ParaProps { style: props.style.clone(), ..Default::default() };
    let own = ParaProps { numbering: None, num_change: None, fmt_change: None, ..props.clone() };
    own != plain && styles.resolve_para(&own) != styles.resolve_para(&plain)
}

/// Whether a run's own formatting changes how its styles look, in a paragraph of style `para`.
/// Links, language, proofing, direction and tracked changes don't count, as in the Style Inspector.
pub fn chars_are_direct(styles: &StyleSheet, para: &str, props: &CharProps) -> bool {
    let plain = CharProps { style: props.style.clone(), ..Default::default() };
    let own = CharProps { link: None, ins: None, del: None, fmt_change: None, lang: None, no_proof: None, rtl: None, ..props.clone() };
    own != plain && styles.resolve_char(Some(para), &own) != styles.resolve_char(Some(para), &plain)
}

/// The byte ranges of `para` that `key` gives a value, neighbouring runs of equal value joined. The
/// paragraph mark comes last: joined to the text before it, or, when that has another value (or there
/// is no text), as an empty range at the paragraph's end.
pub fn ranges<K: PartialEq>(para: &Paragraph, key: impl Fn(&CharProps) -> Option<K>) -> Vec<(std::ops::Range<usize>, K)> {
    let mut out: Vec<(std::ops::Range<usize>, K)> = Vec::new();
    let mark = (para.len()..para.len(), &para.mark);
    for (range, props) in para.run_ranges().filter(|(r, _)| !r.is_empty()).chain([mark]) {
        let Some(value) = key(props) else { continue };
        match out.last_mut() {
            Some((last, v)) if last.end == range.start && *v == value => last.end = range.end,
            _ => out.push((range, value)),
        }
    }
    out
}

/// Every paragraph of the document: the body, headers, footers, notes and text boxes.
fn paragraphs(doc: &Document) -> impl Iterator<Item = &Paragraph> {
    std::iter::once(StoryRef::Body)
        .chain(doc.parts.keys().map(|id| StoryRef::Part(*id)))
        .flat_map(move |story| doc.para_paths(story).into_iter().filter_map(move |path| doc.para(story, &path)))
}

/// The ids of the paragraph and character styles the document's text has, with how many paragraphs
/// or pieces of text have each.
pub fn in_use(doc: &Document) -> HashMap<String, usize> {
    let mut used: HashMap<String, usize> = HashMap::new();
    for para in paragraphs(doc) {
        *used.entry(para_style(&para.props).to_string()).or_default() += 1;
        for (_, id) in ranges(para, |c| c.style.clone()) {
            *used.entry(id).or_default() += 1;
        }
    }
    used
}

fn report(s: &mut Session, _: &Value) -> CmdResult {
    let styles = &s.doc.styles;
    let numbers = numbers(styles);
    let (mut direct, mut pieces) = (0, 0);
    for para in paragraphs(&s.doc) {
        let style = para_style(&para.props);
        direct += usize::from(para_is_direct(styles, &para.props));
        pieces += ranges(para, |c| chars_are_direct(styles, style, c).then_some(())).len();
    }
    let used = in_use(&s.doc);
    let mut list: Vec<(Option<usize>, String, usize)> = used.into_iter().map(|(id, uses)| (numbers.get(id.as_str()).copied(), id, uses)).collect();
    list.sort();
    let list: Vec<Value> = list
        .into_iter()
        .map(|(number, id, uses)| {
            let st = styles.get(&id);
            json!({"number": number, "style": id, "name": st.map_or(id.as_str(), |st| st.name.as_str()), "kind": st.map(|st| st.kind), "uses": uses})
        })
        .collect();
    Ok(json!({"styles": list, "direct": {"paragraphs": direct, "textRanges": pieces}}))
}
