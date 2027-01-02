//! Arabic text in an inserted chart (#4199, #11919): its title, legend, axis and data labels are
//! drawn right to left, whatever the chart's type.

use serde_json::json;
use wordcraft_layout::display::{Draw, page_display};

use crate::Session;

/// Every glyph run drawn on the first page, opening figures and rotated groups.
fn glyph_runs(draws: Vec<Draw>, out: &mut Vec<Draw>) {
    for d in draws {
        match d {
            Draw::Figure { draws, .. } => glyph_runs(draws, out),
            Draw::Rotated { items, .. } => glyph_runs(items, out),
            Draw::Glyphs { .. } => out.push(d),
            _ => {}
        }
    }
}

#[test]
fn arabic_chart_text_is_drawn_right_to_left_in_every_chart_type() {
    let (title, series) = ("المخطط الدائري", "المبيعات");
    let categories = ["شمال", "شرق", "جنوب", "غرب"];
    for kind in ["pie", "doughnut", "column", "columnStacked", "bar", "barStacked", "line", "area", "scatter"] {
        let mut s = Session::new(wordcraft_doc::Document::new());
        let data = json!({"categories": categories, "series": [{"name": series, "values": [38, 24, 21, 17]}]});
        s.run("insert.chart", &json!({"type": kind, "title": title, "legend": "right", "dataLabels": true, "data": data}))
            .unwrap_or_else(|e| panic!("{kind}: {e}"));
        let layout = s.layout();
        let mut runs = Vec::new();
        glyph_runs(page_display(&s.doc, &layout.pages[0], &Default::default()), &mut runs);
        let mut drawn = String::new();
        let mut letters = 0;
        for run in &runs {
            let Draw::Glyphs { text, glyphs, ranges, .. } = run else { continue };
            drawn.push_str(text);
            drawn.push('\n');
            // The first glyph of each Arabic letter, in logical order: each stands left of the
            // letter before it.
            let mut xs: Vec<(usize, f32)> = Vec::new();
            for (g, r) in glyphs.iter().zip(ranges) {
                let arabic = text.get(r.clone()).and_then(|t| t.chars().next()).is_some_and(|c| ('\u{600}'..='\u{6ff}').contains(&c));
                if arabic && xs.last().is_none_or(|(at, _)| *at != r.start) {
                    xs.push((r.start, g.1));
                }
            }
            letters += xs.len();
            assert!(xs.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 > w[1].1), "{kind}: {text:?} is drawn left to right: {xs:?}");
        }
        // The chart's own words were among the runs checked: its title, and its legend or axis.
        assert!(drawn.contains(title), "{kind}: the title is drawn: {drawn:?}");
        let labels = if matches!(kind, "pie" | "doughnut") { &categories[..] } else { &[series][..] };
        for label in labels {
            assert!(drawn.contains(label), "{kind}: {label} is drawn: {drawn:?}");
        }
        assert!(letters > title.chars().count(), "{kind}: {letters} Arabic letters checked");
    }
}

/// The letters of an Arabic chart title join into contextual initial/medial/final forms rather
/// than isolated glyphs (runs against `wordcraft-engine`'s normal font discovery so an Arabic
/// fallback face is exercised rather than the fixed 16-font layout test set).
#[test]
fn arabic_chart_text_is_drawn_with_joined_letters() {
    let title = "ببب";
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.chart", &json!({"type": "pie", "title": title})).unwrap();
    let layout = s.layout();
    let mut runs = Vec::new();
    glyph_runs(page_display(&s.doc, &layout.pages[0], &Default::default()), &mut runs);
    let (face, glyphs) = runs
        .iter()
        .find_map(|run| match run {
            Draw::Glyphs { face, text, glyphs, .. } if text == title => Some((*face, glyphs)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("chart title run {title:?} not found: {runs:?}"));
    if !face.covers('ب') {
        eprintln!("skipped: no font with Arabic letters installed");
        return;
    }
    let drawn: Vec<u32> = glyphs.iter().map(|g| g.0).collect();
    let isolated: Vec<u32> = wordcraft_fonts::shape_run(face.get(), "ب", &[], |c| c, true).iter().map(|g| g.gid).collect();
    assert!(!drawn.contains(&0), "{drawn:?}");
    assert_ne!(drawn, isolated.repeat(3), "initial, medial and final forms, not three isolated letters");
}
