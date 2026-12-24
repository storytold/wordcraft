use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::props::PropChange;
use wordcraft_doc::styles::{PartFormat, Style, StyleKind, StyleSheet, TablePart};
use wordcraft_doc::table::Table;
use wordcraft_doc::{Block, CharProps, Document, ParaProps, Paragraph, PartKind, Path, StoryRef, para_block};

use crate::Session;

/// The example in #10039, reused from the issue.
const ISSUE: &str = "Esta es la guía del curso para los estudiantes de la primera semana. El trabajo que se entrega no es de la clase anterior, y las lecturas son para el lunes.";
// Prose written for these tests.
const SPANISH: &str = "Los vecinos del barrio se reunieron en la plaza para hablar de las obras de la calle, que llevan meses sin terminar y que no dejan pasar a los coches por la mañana.";
const ENGLISH: &str = "The committee met on Tuesday to review the budget for the coming year, and most of the members agreed that the library should get more money than it did in the past.";
const FRENCH: &str = "Les habitants du quartier se sont réunis sur la place pour parler des travaux de la rue, qui durent depuis des mois et qui empêchent les voitures de passer le matin.";
const GERMAN: &str = "Die Nachbarn haben sich auf dem Platz getroffen, um über die Arbeiten an der Straße zu sprechen, die schon seit Monaten dauern und die Autos am Morgen nicht durchlassen.";
const PORTUGUESE: &str = "Os moradores do bairro não gostaram das obras na rua, porque elas já duram muitos meses e os carros não conseguem passar com a mesma facilidade de antes.";
const CATALAN: &str = "Els veïns del barri es van reunir a la plaça per parlar de les obres del carrer, que fa mesos que duren i que no deixen passar els cotxes al matí.";
/// Sixteen Spanish words, the fewest the check answers for; without "hoy", fifteen.
const SIXTEEN: &str = "La casa de los abuelos está en el centro del pueblo y es muy bonita hoy.";

fn tips(doc: &Document) -> Vec<Value> {
    super::super::check(doc).into_iter().filter(|i| i["rule"] == "textLanguage").collect()
}

fn lang(tag: &str) -> CharProps {
    CharProps { lang: Some(tag.into()), ..Default::default() }
}

/// A document (default language US English) whose body is `paras`.
fn doc_of(paras: Vec<Paragraph>) -> Document {
    let mut doc = Document::from_text("");
    doc.core.title = "T".into();
    doc.body = paras.into_iter().map(para_block).collect();
    doc
}

fn one(text: &str, props: CharProps) -> Document {
    doc_of(vec![Paragraph::with_text(text, props)])
}

/// A paragraph made of `parts`, each with its own formatting.
fn runs(parts: &[(&str, CharProps)]) -> Paragraph {
    let mut p = Paragraph::new();
    for (text, props) in parts {
        p.insert_text(p.text.len(), text, props).unwrap();
    }
    p
}

/// `doc` with no language in its defaults or styles.
fn without_languages(mut doc: Document) -> Document {
    let styles = Arc::make_mut(&mut doc.styles);
    styles.default_chr.lang = None;
    for s in &mut styles.styles {
        s.chr.lang = None;
    }
    doc
}

/// `text` with its accented letters written as a letter and a combining accent (the canonical
/// decomposition, for the letters in this file's prose).
fn decomposed(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let (base, mark) = match c {
            'á' => ('a', '\u{301}'),
            'é' => ('e', '\u{301}'),
            'í' => ('i', '\u{301}'),
            'ó' => ('o', '\u{301}'),
            'ú' => ('u', '\u{301}'),
            'à' => ('a', '\u{300}'),
            'ê' => ('e', '\u{302}'),
            'ã' => ('a', '\u{303}'),
            'ñ' => ('n', '\u{303}'),
            'ü' => ('u', '\u{308}'),
            'ï' => ('i', '\u{308}'),
            'ç' => ('c', '\u{327}'),
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push(base);
        out.push(mark);
    }
    out
}

#[test]
fn the_issue_example_gets_a_tip_per_paragraph_that_selects_it() {
    let mut doc = Document::from_text(&[ISSUE; 4].join("\n"));
    doc.core.title = "Guía del curso".into();
    let mut s = Session::new(doc);
    let before = s.doc.clone();
    let report = s.run("file.accessibility", &json!({})).unwrap();
    assert_eq!(s.doc, before, "checking changes nothing");
    assert_eq!(report["ok"], false);
    let found = report["issues"].as_array().unwrap();
    assert_eq!(found.len(), 4, "only the four tips: {report}");
    for (i, tip) in found.iter().enumerate() {
        assert_eq!((tip["kind"].as_str(), tip["rule"].as_str()), (Some("tip"), Some("textLanguage")));
        let issue = tip["issue"].as_str().unwrap();
        assert!(issue.contains("English") && !issue.contains("Spanish"), "names the proofing language, never a guess: {issue}");
        assert!(tip["fix"].as_str().unwrap().contains("Review › Language"));
        assert!(tip.get("action").is_none(), "no one-click fix");
        assert_eq!(tip["pos"], json!({"story": "body", "path": [i], "off": 0}));
        assert_eq!(tip["select"]["anchor"], tip["pos"]);
        assert_eq!(tip["select"]["focus"], json!({"story": "body", "path": [i], "off": ISSUE.len()}));
        s.run("select.range", &tip["select"]).unwrap();
        assert_eq!(s.selected_text(), ISSUE, "the byte offsets select the whole accented paragraph");
    }

    let spanish = one(ISSUE, lang("es-ES"));
    assert!(tips(&spanish).is_empty(), "the same text with its own language");
}

#[test]
fn every_language_is_found_under_another_tag_and_not_under_its_own() {
    let texts = [("en", ENGLISH), ("es", SPANISH), ("fr", FRENCH), ("de", GERMAN), ("pt", PORTUGUESE)];
    let own = ["en-GB", "es-MX", "fr-CA", "de-AT", "pt-PT"];
    let names = ["English", "Spanish", "French", "German", "Portuguese"];
    for (i, (code, text)) in texts.iter().enumerate() {
        assert!(tips(&one(text, lang(own[i]))).is_empty(), "{code} tagged {}", own[i]);
        for (j, (other, _)) in texts.iter().enumerate().filter(|(j, _)| *j != i) {
            let found = tips(&one(text, lang(other)));
            assert_eq!(found.len(), 1, "{code} text tagged {other}");
            assert!(found[0]["issue"].as_str().unwrap().contains(names[j]), "{code} text tagged {other}: {}", found[0]["issue"]);
        }
    }
}

#[test]
fn regional_variants_count_as_one_language_even_inside_a_word() {
    // English text tagged US and UK English in turn, split inside a word: no conflict.
    let (a, b) = ENGLISH.split_at(30);
    assert!(tips(&doc_of(vec![runs(&[(a, lang("en-US")), (b, lang("en-GB"))])])).is_empty());
    // The same split under two Spanish variants is one Spanish paragraph, and English text in it is found.
    let found = tips(&doc_of(vec![runs(&[(a, lang("es-ES")), (b, lang("es-MX"))])]));
    assert_eq!(found.len(), 1);
    assert!(found[0]["issue"].as_str().unwrap().contains("Spanish"));
}

#[test]
fn the_language_comes_from_styles_and_defaults_with_direct_formatting_last() {
    // Document default.
    let mut doc = one(ENGLISH, CharProps::default());
    Arc::make_mut(&mut doc.styles).default_chr.lang = Some("es-ES".into());
    assert_eq!(tips(&doc).len(), 1, "English under a Spanish document default");

    // A paragraph style's language beats the document default.
    let mut doc = one(SPANISH, CharProps::default());
    let styles = Arc::make_mut(&mut doc.styles);
    styles.styles.iter_mut().find(|s| s.id == "Normal").unwrap().chr.lang = Some("es-ES".into());
    assert!(tips(&doc).is_empty(), "Spanish text under a Spanish Normal style");

    // A character style beats the paragraph style, and direct formatting beats both.
    Arc::make_mut(&mut doc.styles).styles.push(Style {
        id: "Quoted".into(),
        name: "Quoted".into(),
        kind: StyleKind::Character,
        chr: lang("en-US"),
        ..Default::default()
    });
    let quoted = CharProps { style: Some("Quoted".into()), ..Default::default() };
    doc.body = vec![para_block(Paragraph::with_text(SPANISH, quoted.clone()))];
    assert_eq!(tips(&doc).len(), 1, "Spanish text in an English character style");
    doc.body = vec![para_block(Paragraph::with_text(SPANISH, CharProps { lang: Some("es-ES".into()), ..quoted }))];
    assert!(tips(&doc).is_empty(), "Spanish set directly over the English character style");
}

#[test]
fn missing_mixed_malformed_and_unsupported_languages_are_skipped() {
    let bare = without_languages(one(SPANISH, CharProps::default()));
    assert!(tips(&bare).is_empty(), "no language set");
    let mut set = bare.clone();
    set.body = vec![para_block(Paragraph::with_text(SPANISH, lang("en-US")))];
    assert_eq!(tips(&set).len(), 1, "the editing language is never a fallback, but a set one counts");

    // Two languages, neither the text's, in either order (a reader of only the first or the last
    // run would report), and a run with no language at all.
    let (a, b) = SPANISH.split_at(60);
    let mut mixed = Vec::new();
    for (first, second) in
        [(lang("en-US"), lang("de-DE")), (lang("de-DE"), lang("en-US")), (lang("en-US"), CharProps::default()), (CharProps::default(), lang("en-US"))]
    {
        let mut doc = bare.clone();
        doc.body = vec![para_block(runs(&[(a, first.clone()), (b, second.clone())]))];
        if !tips(&doc).is_empty() {
            mixed.push(format!("{:?}+{:?}", first.lang, second.lang));
        }
    }
    assert!(mixed.is_empty(), "mixed or partly missing languages reported: {mixed:?}");

    let mut wrong = Vec::new();
    for tag in ["it-IT", "ca-ES", "x-none", "en-", "e", "", "en US", "en-x", "en-1", "en-US-GB", "en-Latn-Cyrl"] {
        if !tips(&one(SPANISH, lang(tag))).is_empty() {
            wrong.push(format!("tip under {tag:?}"));
        }
    }
    for tag in ["EN_us", "en-Latn-US", "en-001", "de-CH-1996", "en-US-x-local"] {
        if tips(&one(SPANISH, lang(tag))).len() != 1 {
            wrong.push(format!("no tip under {tag:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn text_the_check_cannot_judge_is_skipped_even_on_a_space() {
    // Spanish text tagged English in four runs: words, `middle` words, the space after them, words.
    let space_at = SPANISH.find(" en ").unwrap();
    let (x, y) = SPANISH.split_at(space_at);
    let with = |middle: CharProps, space: CharProps| {
        let en = |p: CharProps| CharProps { lang: p.lang.clone().or(Some("en-US".into())), ..p };
        doc_of(vec![runs(&[(&x[..20], lang("en-US")), (&x[20..], en(middle)), (" ", en(space)), (&y[1..], lang("en-US"))])])
    };
    assert_eq!(tips(&with(CharProps::default(), CharProps::default())).len(), 1, "the plain paragraph has a tip");
    assert_eq!(tips(&with(CharProps::default(), lang("fr-FR"))).len(), 1, "a space tagged French is no second language");

    let cases: [(&str, CharProps); 10] = [
        ("hyperlink", CharProps { link: Some("https://example.org".into()), ..Default::default() }),
        ("hidden", CharProps { hidden: Some(true), ..Default::default() }),
        ("no proofing", CharProps { no_proof: Some(true), ..Default::default() }),
        ("tracked insertion", CharProps { ins: Some(0), ..Default::default() }),
        ("tracked deletion", CharProps { del: Some(0), ..Default::default() }),
        ("tracked formatting", CharProps { fmt_change: PropChange::boxed(0, CharProps::default()), ..Default::default() }),
        ("symbol font", CharProps { font: Some("Symbol".into()), ..Default::default() }),
        ("symbol character", CharProps { sym_font: Some("Wingdings".into()), ..Default::default() }),
        ("right to left", CharProps { rtl: Some(true), ..Default::default() }),
        ("complex script", CharProps { cs: Some(true), ..Default::default() }),
    ];
    let mut tipped: Vec<String> = Vec::new();
    for (what, props) in &cases {
        if !tips(&with(props.clone(), CharProps::default())).is_empty() {
            tipped.push(what.to_string());
        }
        // A space in a symbol font changes no word; the rest change what is read.
        if !what.starts_with("symbol") && !tips(&with(CharProps::default(), props.clone())).is_empty() {
            tipped.push(format!("{what} on a space"));
        }
    }

    // Objects whose text isn't the paragraph's: fields (simple, or begin and end marks around a
    // result) and ruby.
    let field = InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
    let start = InlineObject::FieldStart { instr: "REF x".into(), locked: false, dirty: false };
    let ruby = InlineObject::Ruby {
        base: "casa".into(),
        ruby: "ca-sa".into(),
        align: Default::default(),
        size: 6.0,
        raise: 10.0,
        base_size: 12.0,
        lang: String::new(),
        props: Box::default(),
    };
    let objects: [(&str, Vec<(usize, InlineObject)>); 4] = [
        ("field", vec![(20, field)]),
        ("field begin", vec![(20, start.clone())]),
        ("field end", vec![(20, InlineObject::FieldEnd)]),
        ("ruby", vec![(20, ruby)]),
    ];
    for (what, objects) in objects {
        let mut doc = one(SPANISH, lang("en-US"));
        for (off, obj) in objects {
            doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().insert_object(off, obj, &lang("en-US")).unwrap();
        }
        if !tips(&doc).is_empty() {
            tipped.push(what.into());
        }
    }
    assert!(tipped.is_empty(), "tips on text that should be skipped: {tipped:?}");
}

#[test]
fn tracked_changes_to_a_paragraph_skip_it() {
    let plain = || Paragraph::with_text(SPANISH, lang("en-US"));
    assert_eq!(tips(&doc_of(vec![plain()])).len(), 1, "the plain paragraph has a tip");
    let mut tipped = Vec::new();
    let cases: [(&str, fn(&mut Paragraph)); 3] = [
        ("inserted paragraph mark", |p| p.mark.ins = Some(0)),
        ("deleted paragraph mark", |p| p.mark.del = Some(0)),
        ("paragraph formatting change", |p| {
            p.props.fmt_change = PropChange::boxed(0, ParaProps { style: Some("Heading1".into()), ..Default::default() })
        }),
    ];
    for (what, change) in cases {
        let mut p = plain();
        change(&mut p);
        if !tips(&doc_of(vec![p])).is_empty() {
            tipped.push(what);
        }
    }
    // A tracked change to the table's properties, which may change its style.
    let (mut doc, cell) = in_table(Some("TableGrid"), false, SPANISH, &|_| {});
    assert_eq!(tips(&doc).len(), 1, "a plain cell has a tip");
    let Some(Block::Table(t)) = doc.body.get_mut(1).map(Arc::make_mut) else { panic!("no table") };
    t.props.fmt_change = PropChange::boxed(0, Default::default());
    if tips(&doc).iter().any(|t| t["where"] == json!(cell.0)) {
        tipped.push("table formatting change");
    }
    assert!(tipped.is_empty(), "tips on tracked paragraphs: {tipped:?}");
}

/// A paragraph of `text`, with a range field's start mark at its end or its end mark at its
/// start.
fn marked(text: &str, start: bool, end: bool) -> Paragraph {
    let mut p = Paragraph::with_text(text, CharProps::default());
    if start {
        p.insert_object(
            p.text.len(),
            InlineObject::FieldStart { instr: "ADDIN BIBLIOGRAPHY".into(), locked: false, dirty: false },
            &CharProps::default(),
        )
        .unwrap();
    }
    if end {
        p.insert_object(0, InlineObject::FieldEnd, &CharProps::default()).unwrap();
    }
    p
}

#[test]
fn text_in_a_field_result_across_paragraphs_is_skipped() {
    let s = || marked(SPANISH, false, false);
    let open = || marked("Sources", true, false);
    let close = || marked("End", false, true);
    let wheres = |doc: &Document| tips(doc).iter().map(|t| t["where"].clone()).collect::<Vec<_>>();

    // Before, inside and after one field; then inside a field in a field.
    let doc = doc_of(vec![s(), open(), s(), s(), close(), s(), open(), open(), s(), close(), s(), close(), s()]);
    assert_eq!(wheres(&doc), vec![json!([0]), json!([5]), json!([12])], "only text outside the fields");

    // A field inside a table cell, with text after the table.
    let mut doc = doc_of(vec![s()]);
    let mut table = Table::new(1, 1, 200.0);
    table.rows[0].cells[0].blocks = vec![para_block(open()), para_block(s()), para_block(close())];
    doc.body.push(Arc::new(Block::Table(table)));
    doc.body.push(para_block(s()));
    assert_eq!(wheres(&doc), vec![json!([0]), json!([2])], "the cell's field result is skipped, the text after the table isn't");

    // A start or end mark without its partner silences nothing else.
    assert_eq!(wheres(&doc_of(vec![s(), open(), s(), s()])), vec![json!([0]), json!([2]), json!([3])], "an unmatched start");
    assert_eq!(wheres(&doc_of(vec![s(), close(), s()])), vec![json!([0]), json!([2])], "an unmatched end");
}

#[test]
fn bibliography_paragraphs_are_skipped_through_the_style_chain() {
    let mut doc = one(SPANISH, lang("en-US"));
    let styles = Arc::make_mut(&mut doc.styles);
    let normal = styles.styles.iter().find(|s| s.id == "Normal").unwrap().clone();
    let style = |id: &str, name: &str, based_on: &str| Style {
        id: id.into(),
        name: name.into(),
        based_on: Some(based_on.into()),
        builtin: false,
        ..normal.clone()
    };
    // The built-in id, a style named Bibliography under another id, one based on that, a control.
    styles.styles.extend([
        style("Bibliography", "Bibliography", "Normal"),
        style("Refs1", "bibliography", "Normal"),
        style("Sources", "Sources", "Refs1"),
        style("Notes2", "Notes2", "Normal"),
    ]);
    for (style, expected) in [("Bibliography", 0), ("Refs1", 0), ("Sources", 0), ("Notes2", 1)] {
        let mut p = Paragraph::with_text(SPANISH, lang("en-US"));
        p.props.style = Some(style.into());
        doc.body = vec![para_block(p)];
        assert_eq!(tips(&doc).len(), expected, "{style}");
    }
}

type Setup = Box<dyn Fn(&mut StyleSheet)>;

/// A document whose second block is a table in style `style` (or an unstyled table in such a
/// table, when `nested`) with `text` in its cell, styles changed by `setup`, and that cell's path.
fn in_table(style: Option<&str>, nested: bool, text: &str, setup: &dyn Fn(&mut StyleSheet)) -> (Document, Path) {
    let mut doc = one("Before the table.", CharProps::default());
    let mut table = Table::new(1, 1, 200.0);
    table.props.style = style.map(str::to_string);
    let content = vec![para_block(Paragraph::with_text(text, CharProps::default()))];
    let cell = if nested {
        let mut inner = Table::new(1, 1, 100.0);
        inner.props.style = None;
        inner.rows[0].cells[0].blocks = content;
        table.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(inner))];
        Path(vec![1, 0, 0, 0, 0, 0, 0])
    } else {
        table.rows[0].cells[0].blocks = content;
        Path(vec![1, 0, 0, 0])
    };
    doc.body.push(Arc::new(Block::Table(table)));
    setup(Arc::make_mut(&mut doc.styles));
    (doc, cell)
}

fn set_part(styles: &mut StyleSheet, id: &str, part: TablePart, chr: CharProps) {
    let st = styles.styles.iter_mut().find(|s| s.id == id).unwrap();
    st.set_table_part(part, PartFormat { chr, ..Default::default() });
}

#[test]
fn table_style_formatting_counts_like_formatting_on_the_text() {
    let (doc, cell) = in_table(Some("TableGrid"), false, SPANISH, &|_| {});
    let found = tips(&doc);
    assert_eq!(found.len(), 1, "a plain cell is checked");
    assert_eq!(found[0]["pos"]["path"], json!(cell.0));
    let (doc, cell) = in_table(Some("TableGrid"), true, SPANISH, &|_| {});
    assert_eq!(tips(&doc).first().map(|t| t["pos"]["path"].clone()), Some(json!(cell.0)), "a plain nested cell is checked");

    let hidden = || CharProps { hidden: Some(true), ..Default::default() };
    let part = |p: TablePart, chr: CharProps| -> Setup { Box::new(move |s| set_part(s, "TableGrid", p, chr.clone())) };
    let cases: Vec<(&str, &str, bool, Setup)> = vec![
        ("whole table hidden", "TableGrid", false, part(TablePart::WholeTable, hidden())),
        ("first row hidden", "TableGrid", false, part(TablePart::FirstRow, hidden())),
        ("no proofing", "TableGrid", false, part(TablePart::WholeTable, CharProps { no_proof: Some(true), ..Default::default() })),
        ("right to left in a band", "TableGrid", false, part(TablePart::Band1Horz, CharProps { rtl: Some(true), ..Default::default() })),
        ("complex script", "TableGrid", false, part(TablePart::WholeTable, CharProps { cs: Some(true), ..Default::default() })),
        ("symbol font", "TableGrid", false, part(TablePart::WholeTable, CharProps { font: Some("Symbol".into()), ..Default::default() })),
        (
            "first column hidden in the base style",
            "MyGrid",
            false,
            Box::new(move |s: &mut StyleSheet| {
                let base = s.styles.iter().find(|st| st.id == "TableGrid").unwrap().clone();
                s.styles.push(Style {
                    id: "MyGrid".into(),
                    name: "My Grid".into(),
                    based_on: Some("TableGrid".into()),
                    builtin: false,
                    table: None,
                    chr: CharProps::default(),
                    ..base
                });
                set_part(s, "TableGrid", TablePart::FirstCol, hidden());
            }),
        ),
        ("a part's own language", "TableGrid", false, part(TablePart::FirstRow, lang("fr-FR"))),
    ];
    let mut tipped = Vec::new();
    for (what, style, nested, setup) in &cases {
        let (doc, _) = in_table(Some(style), *nested, SPANISH, setup.as_ref());
        if !tips(&doc).is_empty() {
            tipped.push(*what);
        }
    }
    assert!(tipped.is_empty(), "table style formatting ignored: {tipped:?}");

    // With no other language set, the whole table's is the text's.
    let spanish_table = |s: &mut StyleSheet| {
        set_part(s, "TableGrid", TablePart::WholeTable, lang("es-ES"));
        for st in &mut s.styles {
            st.chr.lang = st.chr.lang.take().filter(|_| st.kind == StyleKind::Table);
        }
        s.default_chr.lang = None;
    };
    let (doc, _) = in_table(Some("TableGrid"), false, ENGLISH, &spanish_table);
    let found = tips(&doc);
    assert_eq!(found.len(), 1, "English in a Spanish table");
    assert!(found[0]["issue"].as_str().unwrap().contains("Spanish"));
    let (doc, _) = in_table(Some("TableGrid"), false, SPANISH, &spanish_table);
    assert!(tips(&doc).is_empty(), "Spanish in a Spanish table");

    // A table in a table takes nothing from the outer table's style, as in layout and proofing:
    // an unstyled inner table under a Spanish or hidden outer one has the document's English.
    let outer = |chr: CharProps| {
        move |s: &mut StyleSheet| {
            set_part(s, "TableGrid", TablePart::WholeTable, chr.clone());
            for st in s.styles.iter_mut().filter(|st| st.kind == StyleKind::Paragraph) {
                st.chr.lang = None;
            }
            s.default_chr.lang = Some("en-US".into());
        }
    };
    let (doc, _) = in_table(Some("TableGrid"), true, ENGLISH, &outer(lang("es-ES")));
    assert!(tips(&doc).is_empty(), "English in an unstyled table inside a Spanish one: {:?}", tips(&doc));
    let (doc, _) = in_table(Some("TableGrid"), true, SPANISH, &outer(lang("es-ES")));
    let found = tips(&doc);
    assert_eq!(found.len(), 1, "Spanish in an unstyled table inside a Spanish one");
    assert!(found[0]["issue"].as_str().unwrap().contains("English"));
    let (doc, _) = in_table(Some("TableGrid"), true, SPANISH, &outer(hidden()));
    assert_eq!(tips(&doc).len(), 1, "an outer table's hidden text doesn't hide a nested table's");

    // Each table's own style, one after the other: hidden, then plain.
    let (mut doc, _) = in_table(Some("Hidden"), false, SPANISH, &|s: &mut StyleSheet| {
        let base = s.styles.iter().find(|st| st.id == "TableGrid").unwrap().clone();
        s.styles.push(Style { id: "Hidden".into(), name: "Hidden".into(), builtin: false, ..base });
        set_part(s, "Hidden", TablePart::WholeTable, hidden());
    });
    let mut plain = Table::new(1, 1, 200.0);
    plain.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text(SPANISH, CharProps::default()))];
    doc.body.push(Arc::new(Block::Table(plain)));
    let found = tips(&doc);
    assert_eq!(found.iter().map(|t| t["where"].clone()).collect::<Vec<_>>(), vec![json!([2, 0, 0, 0])], "only the plain table's cell");
}

#[test]
fn headers_and_notes_get_tips_at_their_own_positions() {
    let mut s = Session::new(one(ENGLISH, CharProps::default()));
    let header = s.doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text(FRENCH, CharProps::default()))]);
    s.doc.last_section.headers.default = Some(header);
    s.run("caret.set", &json!({"pos": s.doc.end_of(StoryRef::Body)})).unwrap();
    let note = s.run("references.footnote", &json!({"text": GERMAN})).unwrap()["id"].as_u64().unwrap() as u32;

    let report = s.run("file.accessibility", &json!({})).unwrap();
    let found: Vec<&Value> = report["issues"].as_array().unwrap().iter().filter(|i| i["rule"] == "textLanguage").collect();
    assert_eq!(found.len(), 2, "{found:?}");
    let mut seen = Vec::new();
    for tip in found {
        s.run("select.range", &tip["select"]).unwrap();
        let text = s.selected_text();
        let story = tip["pos"]["story"].clone();
        if story == json!(StoryRef::Part(header)) {
            assert_eq!(text, FRENCH);
        } else {
            assert_eq!(story, json!(StoryRef::Part(note)), "the English body paragraph, with its note mark, has no tip");
            // The note's own mark and a space come before its text.
            assert!(text.ends_with(GERMAN) && text.len() <= GERMAN.len() + 4, "{text:?}");
        }
        seen.push(story);
    }
    assert_ne!(seen[0], seen[1]);
}

#[test]
fn note_marks_and_drawings_in_the_paragraph_separate_words() {
    // At the fewest words, with a note mark and a drawing in place of two spaces: still 16 words.
    let mut s = Session::new(one(SIXTEEN, CharProps::default()));
    for word in ["pueblo", "casa"] {
        let at = SIXTEEN.find(word).unwrap() - 1;
        s.run("select.range", &json!({"anchor": {"story": "body", "path": [0], "off": at}, "focus": {"story": "body", "path": [0], "off": at + 1}}))
            .unwrap();
        s.run("text.delete", &json!({})).unwrap();
        if word == "pueblo" {
            s.run("references.footnote", &json!({"text": "Nota."})).unwrap();
        } else {
            s.run("insert.shape", &json!({"kind": "ellipse"})).unwrap();
        }
    }
    let body = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(body.objects.len(), 2);
    assert!(!body.text.contains(" pueblo") && !body.text.contains(" casa"), "{:?}", body.text);
    let found: Vec<Value> = tips(&s.doc).into_iter().filter(|t| t["pos"]["story"] == "body").collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["select"]["focus"]["off"], body.text.len());
}

#[test]
fn combining_accents_are_part_of_their_word() {
    // Fifteen words are too few however the accents are written; sixteen are enough.
    let fifteen = SIXTEEN.replace(" hoy", "");
    for (text, expected) in [(fifteen.as_str(), 0), (SIXTEEN, 1)] {
        let text = text.replace("bonita", "pequeña");
        assert_eq!(tips(&one(&text, CharProps::default())).len(), expected, "{text}");
        assert_eq!(tips(&one(&decomposed(&text), CharProps::default())).len(), expected, "{text}, combining accents");
    }
    for (text, tag) in [(SPANISH, "en-US"), (FRENCH, "de-DE"), (PORTUGUESE, "es-ES"), (GERMAN, "fr-FR"), (CATALAN, "en-US")] {
        assert_eq!(tips(&one(&decomposed(text), lang(tag))).len(), tips(&one(text, lang(tag))).len(), "{text}");
    }
}

#[test]
fn near_misses_stay_quiet_and_their_twins_do_not() {
    // Each pair: text one of the check's rules keeps quiet, then the same text without what
    // triggers that rule.
    let pairs = [
        // Capitals: names with Spanish particles.
        (
            "María de los Santos, José del Río, Ana de la Peña, Luis de las Heras, Carmen de la Vega, Pablo del Monte, Rosa de los Ángeles y Juan de la Cruz.",
            "maría de los santos, josé del río, ana de la peña, luis de las heras, carmen de la vega, pablo del monte, rosa de los ángeles y juan de la cruz.",
        ),
        // A citation's year.
        (
            "Pérez, Juan (2019). La historia de los pueblos del norte y de las ciudades que se fundaron en la costa durante el siglo pasado. Madrid: Editorial del Sur.",
            "Pérez, Juan. La historia de los pueblos del norte y de las ciudades que se fundaron en la costa durante el siglo pasado. Madrid: Editorial del Sur.",
        ),
        // Code around a Spanish comment.
        (
            "let total = datos.len(); if total > 0 { enviar(datos); } // Aquí se guardan los datos de los clientes que no tienen una cuenta en el sistema y que se dan de alta por la tarde",
            "Aquí se guardan los datos de los clientes que no tienen una cuenta en el sistema y que se dan de alta por la tarde.",
        ),
        // English about Spanish words, against English that only names a few.
        (
            "In Spanish, the word for the is el before a masculine noun and la before a feminine one, so a learner who writes la problema has picked the wrong article for that word.",
            "En español, la palabra para el artículo es el antes de un nombre masculino y la antes de uno femenino, así que quien escribe la problema se ha equivocado de artículo.",
        ),
        // Catalan, close to Spanish: no answer, while Spanish is found.
        (CATALAN, SPANISH),
    ];
    let mut wrong = Vec::new();
    for (quiet, twin) in pairs {
        if !tips(&one(quiet, lang("en-US"))).is_empty() {
            wrong.push(format!("tip: {}", quiet.chars().take(30).collect::<String>()));
        }
        if tips(&one(twin, lang("en-US"))).is_empty() {
            wrong.push(format!("no tip: {}", twin.chars().take(30).collect::<String>()));
        }
    }
    for tag in ["es-ES", "pt-PT"] {
        if !tips(&one(CATALAN, lang(tag))).is_empty() {
            wrong.push(format!("Catalan tagged {tag}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn language_tips_never_displace_other_findings_and_have_no_cap_of_their_own() {
    let doc = doc_of((0..40).map(|_| Paragraph::with_text(SPANISH, CharProps::default())).collect());
    assert_eq!(tips(&doc).len(), 40);

    // 21 Spanish paragraphs, then 480 runs of three empty paragraphs, and no title: 502 tips in
    // all, two more than the report holds. The other tips all stay; language tips fill the rest.
    let mut paras: Vec<Paragraph> = (0..21).map(|_| Paragraph::with_text(SPANISH, CharProps::default())).collect();
    for _ in 0..480 {
        paras.extend((0..3).map(|_| Paragraph::new()));
        paras.push(Paragraph::with_text("a", CharProps::default()));
    }
    let mut doc = doc_of(paras);
    doc.core.title.clear();
    let all = super::super::check(&doc);
    let count = |rule: &str| all.iter().filter(|i| i["rule"] == rule).count();
    assert_eq!(all.len(), super::super::MAX_ISSUES);
    assert_eq!((count("docTitle"), count("blankParagraphs")), (1, 480), "other findings kept");
    assert_eq!(count("textLanguage"), all.len() - 481, "language tips fill the rest");
}

#[test]
fn long_paragraphs_are_skipped_at_the_exact_limits() {
    // Exactly the byte limit is checked; one byte more isn't.
    let mut text = format!("{SPANISH} ").repeat(super::MAX_TEXT_BYTES / (SPANISH.len() + 1));
    text.push_str(&" ".repeat(super::MAX_TEXT_BYTES - text.len()));
    let mut wrong = Vec::new();
    if tips(&one(&text, CharProps::default())).len() != 1 {
        wrong.push("at the byte limit");
    }
    text.push(' ');
    if !tips(&one(&text, CharProps::default())).is_empty() {
        wrong.push("over the byte limit");
    }

    // Likewise the number of formatting runs.
    let words: Vec<&str> = SPANISH.split_inclusive(' ').collect();
    let split = |n: usize| {
        let mut p = Paragraph::new();
        for i in 0..n {
            let props = CharProps { bold: Some(i % 2 == 0), ..Default::default() };
            p.insert_text(p.text.len(), words[i % words.len()], &props).unwrap();
        }
        doc_of(vec![p])
    };
    if tips(&split(super::MAX_RUNS)).len() != 1 {
        wrong.push("at the run limit");
    }
    if !tips(&split(super::MAX_RUNS + 1)).is_empty() {
        wrong.push("over the run limit");
    }
    assert!(wrong.is_empty(), "limits not applied: {wrong:?}");
}
