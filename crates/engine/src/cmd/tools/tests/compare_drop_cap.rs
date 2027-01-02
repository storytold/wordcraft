//! A drop cap is saved as a framed first-letter paragraph, so these resolve revisions on the XML.

use super::*;

fn doc(text: &str, cap: bool) -> Document {
    let mut d = Document::from_text(text);
    if cap && let Some(Block::Para(p)) = d.body.first_mut().map(Arc::make_mut) {
        p.props.drop_cap = Some(3);
        p.touch();
    }
    d
}

fn xml_of(d: &Document) -> String {
    let bytes = wordcraft_docx::write(d).unwrap();
    let mut zip = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 100, max_total_bytes: 1 << 20 }).unwrap();
    String::from_utf8(zip.read("word/document.xml", 1 << 20).unwrap().unwrap()).unwrap()
}

fn compare(original: &Document, revised: &Document, cmd: &str) -> (Session, String) {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("wc-dropcap-{}-{n}.docx", std::process::id()));
    crate::io::save_path(&path, revised).unwrap();
    let mut s = Session::new(original.clone());
    s.run(cmd, &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);
    let xml = xml_of(&s.doc);
    (s, xml)
}

/// `xml` without its `<tag …>…</tag>` elements, and what those held.
fn cut(xml: &str, tag: &str) -> (String, String) {
    let (mut kept, mut cut, mut rest) = (String::new(), String::new(), xml);
    while let Some((before, after)) = rest.split_once(&format!("<{tag} ")) {
        let (inside, after) = after.split_once(&format!("</{tag}>")).unwrap();
        kept.push_str(before);
        cut.push_str(inside);
        rest = after;
    }
    kept.push_str(rest);
    (kept, cut)
}

fn text(xml: &str) -> String {
    let runs = xml.split('<').filter(|s| ["w:t>", "w:t ", "w:delText>", "w:delText "].iter().any(|t| s.starts_with(t)));
    runs.filter_map(|s| s.split_once('>')).map(|(_, t)| t).collect()
}

/// The paragraphs left once `gone` revisions are resolved; a framed drop cap starts with `^`.
fn resolve(xml: &str, gone: &str) -> Vec<String> {
    let (mut out, mut joined) = (Vec::new(), String::new());
    for para in xml.split("</w:p>").filter(|p| p.contains("<w:p>") || p.contains("<w:p ")) {
        let (props, runs) = para.split_once("</w:pPr>").unwrap_or(("", para));
        joined.push_str(&text(&cut(runs, gone).0));
        if !props.contains(&format!("<{gone} ")) {
            let frame = if props.contains("w:dropCap=") { "^" } else { "" };
            out.push(format!("{frame}{}", std::mem::take(&mut joined)));
        }
    }
    out.extend(Some(joined).filter(|t| !t.is_empty()));
    out
}

fn assert_resolves(xml: &str, original: &Document, revised: &Document) {
    assert_eq!(resolve(xml, "w:del"), resolve(&xml_of(revised), "w:del"), "accept: {xml}");
    assert_eq!(resolve(xml, "w:ins"), resolve(&xml_of(original), "w:del"), "reject: {xml}");
}

#[test]
fn a_drop_cap_on_one_side_resolves_in_the_saved_file() {
    let (title, plain, capped) = (doc("SOME TITLE", false), doc("Drop caps are nice", false), doc("Drop caps are nice", true));
    assert_eq!(resolve(&xml_of(&capped), "w:del"), ["^D", "rop caps are nice"]);
    for (a, b) in [(&title, &capped), (&capped, &title)] {
        for cmd in ["review.compare", "review.combine"] {
            let (s, xml) = compare(a, b, cmd);
            assert_resolves(&xml, a, b);
            for (resolve_all, want) in [("review.acceptAll", b), ("review.rejectAll", a)] {
                let mut s = Session::new(s.doc.clone());
                s.run(resolve_all, &json!({})).unwrap();
                assert_eq!(xml_of(&s.doc).contains("w:dropCap="), xml_of(want).contains("w:dropCap="), "{cmd} {resolve_all}");
                assert_eq!(s.doc.plain_text(StoryRef::Body), want.plain_text(StoryRef::Body), "{cmd} {resolve_all}");
            }
        }
    }
    // Unchanged text keeps the formatting change.
    for (a, b) in [(&plain, &capped), (&capped, &plain)] {
        let xml = compare(a, b, "review.compare").1;
        assert!(xml.contains("<w:pPrChange ") && !xml.contains("<w:ins ") && !xml.contains("<w:del "), "{xml}");
    }
}

#[test]
fn two_drop_caps_are_shown_whole_only_when_the_first_letter_would_change() {
    let original = doc("Drop caps are nice", true);
    for revised in ["Some caps are nice", "Dream caps are nice"] {
        let revised = doc(revised, true);
        assert_resolves(&compare(&original, &revised, "review.compare").1, &original, &revised);
    }
    let revised = doc("Drop caps are fine", true);
    let xml = compare(&original, &revised, "review.compare").1;
    assert_resolves(&xml, &original, &revised);
    assert_eq!((text(&cut(&xml, "w:del").1), text(&cut(&xml, "w:ins").1)), ("nice".into(), "fine".into()), "{xml}");
}

#[test]
fn plain_revised_text_keeps_the_drop_cap() {
    for (revised, deleted) in [("Drop caps are fine", "nice"), ("Some title", "Drop caps are nice")] {
        let mut s = Session::new(doc("Drop caps are nice", true));
        s.run("review.compare", &json!({"text": revised})).unwrap();
        let xml = xml_of(&s.doc);
        assert_eq!(resolve(&xml, "w:del"), resolve(&xml_of(&doc(revised, true)), "w:del"), "accept: {xml}");
        assert_eq!(resolve(&xml, "w:ins"), ["^D", "rop caps are nice"], "reject: {xml}");
        assert_eq!(text(&cut(&xml, "w:del").1), deleted, "{xml}");
    }
}

#[test]
fn plain_revised_text_shown_whole_keeps_the_original_run_formatting() {
    let mut original = doc("Drop caps are nice", true);
    if let Some(Block::Para(p)) = original.body.first_mut().map(Arc::make_mut) {
        p.format(5, 9, &|c| c.bold = Some(true)).unwrap();
    }
    let mut s = Session::new(original);
    s.run("review.compare", &json!({"text": "Some caps are nice"})).unwrap();
    s.run("review.acceptAll", &json!({})).unwrap();
    let p = s.doc.body.first().and_then(|b| b.as_para()).unwrap();
    assert_eq!(p.text, "Some caps are nice");
    assert_eq!((p.props_of_char(0).bold, p.props_of_char(5).bold, p.props_of_char(10).bold), (None, Some(true), None));
    assert!(p.props.drop_cap.is_some());
}

#[test]
fn a_drop_cap_paragraph_shown_whole_keeps_the_original_pending_deletions() {
    let mut original = doc("Drop old caps nice", true);
    original.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    if let Some(Block::Para(p)) = original.body.first_mut().map(Arc::make_mut) {
        p.format(5, 9, &|c| c.del = Some(0)).unwrap();
    }
    let revised = doc("Drop old caps fine", false);
    let (s, xml) = compare(&original, &revised, "review.combine");
    let mut s = Session::new(s.doc.clone());
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Drop caps fine", "{xml}");
}

#[test]
fn a_bookmark_in_a_drop_cap_paragraph_is_not_doubled() {
    let bookmarked = |text: &str, cap: bool| {
        let mut d = doc(text, cap);
        if let Some(Block::Para(p)) = d.body.first_mut().map(Arc::make_mut) {
            p.insert_object(p.len(), InlineObject::BookmarkStart { name: "here".into() }, &Default::default()).unwrap();
            p.insert_object(p.len(), InlineObject::BookmarkEnd { name: "here".into() }, &Default::default()).unwrap();
        }
        d
    };
    let xml = compare(&bookmarked("Drop caps are nice", false), &bookmarked("Some title", true), "review.compare").1;
    assert_eq!(xml.matches("<w:bookmarkStart ").count(), 1, "{xml}");
}
