//! Drop Cap menu changes keep the effective options of each selected paragraph (#4144).

use serde_json::json;
use wordcraft_doc::props::ParaProps;
use wordcraft_doc::styles::Style;
use wordcraft_doc::{Document, Path, Pos, StoryRef};
use wordcraft_engine::Session;

fn inherited_caps() -> Session {
    let mut doc = Document::from_text("Inherited\nChild\nPlain\nOutside");
    let styles = std::sync::Arc::make_mut(&mut doc.styles);
    styles.upsert(Style {
        id: "ChapterOpening".into(),
        name: "Chapter Opening".into(),
        para: ParaProps {
            drop_cap: Some(5),
            drop_cap_margin: Some(true),
            drop_cap_distance: Some(9.0),
            drop_cap_font: Some("Liberation Mono".into()),
            ..Default::default()
        },
        ..Default::default()
    });
    styles.upsert(Style {
        id: "ChapterChild".into(),
        name: "Chapter Child".into(),
        based_on: Some("ChapterOpening".into()),
        para: ParaProps { drop_cap: Some(4), ..Default::default() },
        ..Default::default()
    });
    for (block, style) in [(0, "ChapterOpening"), (1, "ChapterChild"), (3, "ChapterOpening")] {
        let p = doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
        p.props.style = Some(style.into());
        if block == 1 {
            p.props.drop_cap_distance = Some(2.0);
        }
    }
    Session::new(doc)
}

fn cap(s: &Session, block: usize) -> (u8, bool, f32, Option<String>) {
    let p = s.doc.para_at(&Pos::body(block, 0)).unwrap();
    let rp = s.doc.styles.resolve_para(&p.props);
    (rp.drop_cap, rp.drop_cap_margin, rp.drop_cap_distance, rp.drop_cap_font)
}

#[test]
fn drop_cap_keep_preserves_inherited_options_across_position_changes() {
    let mut s = inherited_caps();
    s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(2, 5)})).unwrap();
    let before = s.doc.clone();
    let selection = s.sel.clone();
    let depth = s.undo_depth();
    let caps = [cap(&s, 0), cap(&s, 1), cap(&s, 2), cap(&s, 3)];
    assert_eq!(caps[0], (5, true, 9.0, Some("Liberation Mono".into())));
    assert_eq!(caps[1], (4, true, 2.0, Some("Liberation Mono".into())));
    s.run("insert.dropCap", &json!({"position": "dropped", "keep": true})).unwrap();
    for (i, old) in caps.iter().take(2).enumerate() {
        assert_eq!(cap(&s, i), (old.0, false, old.2, old.3.clone()));
    }
    assert_eq!(cap(&s, 2), (3, false, 0.0, None));
    assert_eq!(cap(&s, 3), caps[3]);
    assert_eq!(s.sel, selection);
    assert_eq!(s.undo_depth(), depth + 1);
    assert_eq!(s.doc.styles, before.styles);
    let dropped = s.doc.clone();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc, before);
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.doc, dropped);
    s.run("insert.dropCap", &json!({"position": "margin", "keep": true})).unwrap();
    assert_eq!(cap(&s, 0), caps[0]);
    assert_eq!(cap(&s, 1), caps[1]);
}

#[test]
fn drop_cap_keep_explicit_options_override_inherited_values() {
    let mut s = inherited_caps();
    s.run("insert.dropCap", &json!({"position": "dropped", "keep": true, "lines": 2, "distance": 0, "font": " "})).unwrap();
    assert_eq!(cap(&s, 0), (2, false, 0.0, None));
    s.run("insert.dropCap", &json!({"position": "margin", "keep": true})).unwrap();
    assert_eq!(cap(&s, 0), (2, true, 0.0, None));
    assert_eq!(cap(&s, 3), (5, true, 9.0, Some("Liberation Mono".into())));
}
