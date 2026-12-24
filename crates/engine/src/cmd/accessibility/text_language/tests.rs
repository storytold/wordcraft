use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::table::Table;
use wordcraft_doc::{Block, CharProps, Document, Paragraph, PartKind, Path, StoryRef, para_block};

use crate::Session;

/// The example in #10039.
const ISSUE: &str = "Esta es la guía del curso para los estudiantes de la primera semana. El trabajo que se entrega no es de la clase anterior, y las lecturas son para el lunes.";
// Prose written for these tests.
const SPANISH: &str = "Los vecinos del barrio se reunieron en la plaza para hablar de las obras de la calle, que llevan meses sin terminar y que no dejan pasar a los coches por la mañana.";
const ENGLISH: &str = "The committee met on Tuesday to review the budget for the coming year, and most of the members agreed that the library should get more money than it did in the past.";
const FRENCH: &str = "Les habitants du quartier se sont réunis sur la place pour parler des travaux de la rue, qui durent depuis des mois et qui empêchent les voitures de passer le matin.";
const GERMAN: &str = "Die Nachbarn haben sich auf dem Platz getroffen, um über die Arbeiten an der Straße zu sprechen, die schon seit Monaten dauern und die Autos am Morgen nicht durchlassen.";
const PORTUGUESE: &str = "Os moradores do bairro não gostaram das obras na rua, porque elas já duram muitos meses e os carros não conseguem passar com a mesma facilidade de antes.";
const CATALAN: &str = "Els veïns del barri es van reunir a la plaça per parlar de les obres del carrer, que fa mesos que duren i que no deixen passar els cotxes al matí.";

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

#[test]
fn the_issue_example_gets_a_tip_per_paragraph_that_selects_it() {
    let mut doc = Document::from_text(&[ISSUE; 4].join("\n"));
    doc.core.title = "Guía del curso".into();
    let mut s = Session::new(doc);
    let report = s.run("file.accessibility", &json!({})).unwrap();
    assert_eq!(report["ok"], false);
    let found: Vec<&Value> = report["issues"].as_array().unwrap().iter().filter(|i| i["rule"] == "textLanguage").collect();
    assert_eq!(found.len(), 4, "{report}");
    for (i, tip) in found.iter().enumerate() {
        assert_eq!(tip["kind"], "tip");
        let issue = tip["issue"].as_str().unwrap();
        assert!(issue.contains("English") && !issue.contains("Spanish"), "names the proofing language, never a guess: {issue}");
        assert!(tip["fix"].as_str().unwrap().contains("Review › Language"));
        assert!(tip.get("action").is_none(), "no one-click fix");
        assert_eq!(tip["pos"], json!({"story": "body", "path": [i], "off": 0}));
        assert_eq!(tip["select"]["anchor"], tip["pos"]);
        // A byte offset: the text has accented letters, so it's past the character count.
        assert_eq!(tip["select"]["focus"], json!({"story": "body", "path": [i], "off": ISSUE.len()}));
        assert!(ISSUE.len() > ISSUE.chars().count());
        s.run("select.range", &tip["select"]).unwrap();
        assert_eq!(s.selected_text(), ISSUE);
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
    let p = runs(&[(a, lang("es-ES")), (b, lang("es-MX"))]);
    let doc = doc_of(vec![p]);
    let found = tips(&doc);
    assert_eq!(found.len(), 1);
    assert!(found[0]["issue"].as_str().unwrap().contains("Spanish"));
    assert_eq!(found[0]["select"]["focus"]["off"], ENGLISH.len());
}

#[test]
fn the_language_comes_from_styles_and_defaults_with_direct_formatting_last() {
    // Document default.
    let mut doc = one(ENGLISH, CharProps::default());
    Arc::make_mut(&mut doc.styles).default_chr.lang = Some("es-ES".into());
    assert_eq!(tips(&doc).len(), 1, "English under a Spanish document default");
    assert!(tips(&one(SPANISH, CharProps::default())).len() == 1, "Spanish under the US English default");

    // The Normal style's language beats the document default.
    let mut doc = one(SPANISH, CharProps::default());
    let styles = Arc::make_mut(&mut doc.styles);
    styles.styles.iter_mut().find(|s| s.id == "Normal").unwrap().chr.lang = Some("es-ES".into());
    assert!(tips(&doc).is_empty(), "Spanish text under a Spanish Normal style");

    // Direct formatting beats the style.
    doc.body = vec![para_block(Paragraph::with_text(SPANISH, lang("en-US")))];
    assert_eq!(tips(&doc).len(), 1, "Spanish text with English set on it directly");
}

#[test]
fn missing_mixed_malformed_and_unsupported_languages_are_skipped() {
    // No language anywhere.
    let mut doc = one(SPANISH, CharProps::default());
    let styles = Arc::make_mut(&mut doc.styles);
    styles.default_chr.lang = None;
    for s in &mut styles.styles {
        s.chr.lang = None;
    }
    assert!(tips(&doc).is_empty(), "no language set");
    doc.body = vec![para_block(Paragraph::with_text(SPANISH, lang("en-US")))];
    assert_eq!(tips(&doc).len(), 1, "the editing language is never a fallback, but a set one counts");

    // Two primary languages in one paragraph.
    let (a, b) = SPANISH.split_at(60);
    assert!(tips(&doc_of(vec![runs(&[(a, lang("en-US")), (b, lang("es-ES"))])])).is_empty(), "mixed");
    assert_eq!(tips(&doc_of(vec![runs(&[(a, lang("en-US")), (b, lang("en-GB"))])])).len(), 1, "one language, two regions");

    for tag in ["it-IT", "ca-ES", "x-none", "en-", "e", "", "en US"] {
        assert!(tips(&one(SPANISH, lang(tag))).is_empty(), "{tag:?}");
    }
    assert_eq!(tips(&one(SPANISH, lang("EN_us"))).len(), 1, "a well-formed tag in another case and separator");
}

#[test]
fn text_the_check_cannot_judge_is_skipped() {
    let (a, rest) = SPANISH.split_at(20);
    let (b, c) = rest.split_at(10);
    let with_middle =
        |middle: CharProps| doc_of(vec![runs(&[(a, lang("en-US")), (b, CharProps { lang: Some("en-US".into()), ..middle }), (c, lang("en-US"))])]);
    assert_eq!(tips(&with_middle(CharProps::default())).len(), 1, "the plain paragraph has a tip");

    let cases: [(&str, CharProps); 9] = [
        ("hyperlink", CharProps { link: Some("https://example.org".into()), ..Default::default() }),
        ("hidden", CharProps { hidden: Some(true), ..Default::default() }),
        ("no proofing", CharProps { no_proof: Some(true), ..Default::default() }),
        ("tracked insertion", CharProps { ins: Some(0), ..Default::default() }),
        ("tracked deletion", CharProps { del: Some(0), ..Default::default() }),
        ("symbol font", CharProps { font: Some("Symbol".into()), ..Default::default() }),
        ("symbol character", CharProps { sym_font: Some("Wingdings".into()), ..Default::default() }),
        ("right to left", CharProps { rtl: Some(true), ..Default::default() }),
        ("complex script", CharProps { cs: Some(true), ..Default::default() }),
    ];
    let mut tipped: Vec<&str> = cases.into_iter().filter(|(_, props)| !tips(&with_middle(props.clone())).is_empty()).map(|(what, _)| what).collect();

    // A field: its result is generated text.
    let mut doc = one(SPANISH, lang("en-US"));
    let field = InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
    doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().insert_object(20, field, &lang("en-US")).unwrap();
    if !tips(&doc).is_empty() {
        tipped.push("field");
    }
    assert!(tipped.is_empty(), "tips on text that should be skipped: {tipped:?}");
}

#[test]
fn bibliography_paragraphs_are_skipped_through_the_style_chain() {
    let mut doc = one(SPANISH, lang("en-US"));
    let styles = Arc::make_mut(&mut doc.styles);
    let normal = styles.styles.iter().find(|s| s.id == "Normal").unwrap().clone();
    let bibliography = wordcraft_doc::styles::Style {
        id: "Bibliography".into(),
        name: "Bibliography".into(),
        based_on: Some("Normal".into()),
        builtin: false,
        ..normal.clone()
    };
    let own = wordcraft_doc::styles::Style {
        id: "Sources".into(),
        name: "Sources".into(),
        based_on: Some("Bibliography".into()),
        builtin: false,
        ..normal.clone()
    };
    let other =
        wordcraft_doc::styles::Style { id: "Notes2".into(), name: "Notes2".into(), based_on: Some("Normal".into()), builtin: false, ..normal };
    styles.styles.extend([bibliography, own, other]);
    for (style, expected) in [("Bibliography", 0), ("Sources", 0), ("Notes2", 1)] {
        let mut p = Paragraph::with_text(SPANISH, lang("en-US"));
        p.props.style = Some(style.into());
        doc.body = vec![para_block(p)];
        assert_eq!(tips(&doc).len(), expected, "{style}");
    }
}

#[test]
fn table_cells_are_checked_unless_their_table_style_sets_a_language() {
    let mut doc = one("Before the table.", CharProps::default());
    let mut table = Table::new(1, 1, 200.0);
    table.props.style = Some("TableGrid".into());
    doc.body.push(Arc::new(Block::Table(table)));
    let cell = Path(vec![1, 0, 0, 0]);
    let p = doc.para_mut(StoryRef::Body, &cell).unwrap();
    p.insert_text(0, SPANISH, &CharProps::default()).unwrap();
    let found = tips(&doc);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["pos"]["path"], json!([1, 0, 0, 0]));

    let styles = Arc::make_mut(&mut doc.styles);
    styles.styles.iter_mut().find(|s| s.id == "TableGrid").unwrap().chr.lang = Some("es-ES".into());
    assert!(tips(&doc).is_empty(), "the table style's language isn't resolved here");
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
    let stories: Vec<&Value> = found.iter().map(|t| &t["pos"]["story"]).collect();
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(stories.contains(&&json!(StoryRef::Part(header))) && stories.contains(&&json!(StoryRef::Part(note))), "{stories:?}");
    assert!(!stories.contains(&&json!("body")), "the body paragraph, with its note mark, is English");
    for tip in found {
        s.run("select.range", &tip["select"]).unwrap();
        let text = s.selected_text();
        assert!(text.trim() == FRENCH || text.trim().ends_with(GERMAN), "{text:?}");
    }
}

#[test]
fn a_note_mark_or_drawing_in_the_paragraph_reads_as_a_space() {
    let mut s = Session::new(one(SPANISH, CharProps::default()));
    s.run("caret.set", &json!({"pos": {"story": "body", "path": [0], "off": 20}})).unwrap();
    s.run("references.footnote", &json!({"text": "Nota."})).unwrap();
    s.run("caret.set", &json!({"pos": {"story": "body", "path": [0], "off": 50}})).unwrap();
    s.run("insert.shape", &json!({"kind": "ellipse"})).unwrap();
    let body = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(body.objects.len(), 2);
    let found = tips(&s.doc);
    assert!(found.iter().any(|t| t["pos"]["story"] == "body"), "{found:?}");
}

#[test]
fn near_misses_short_and_other_scripts_stay_quiet() {
    let quiet = [
        // English about Spanish words, and English around a short Spanish saying.
        "In Spanish, the word for the is el before a masculine noun and la before a feminine one, so a learner who writes la problema has picked the wrong article for that word.",
        "\"Más vale tarde que nunca,\" my neighbour said when the bus finally arrived, and the rest of us laughed because we had been standing in the cold for almost an hour.",
        // Names with Spanish particles, a Spanish bibliography entry, and code with a Spanish
        // comment: each would get a tip without its own rule (capitals, citation marks, code).
        "María de los Santos, José del Río, Ana de la Peña, Luis de las Heras, Carmen de la Vega, Pablo del Monte, Rosa de los Ángeles y Juan de la Cruz.",
        "Pérez, Juan (2019). La historia de los pueblos del norte y de las ciudades que se fundaron en la costa durante el siglo pasado. Madrid: Editorial del Sur.",
        "let total = datos.len(); if total > 0 { enviar(datos); } // Aquí se guardan los datos de los clientes que no tienen una cuenta en el sistema y que se dan de alta por la tarde",
        // Catalan: close to Spanish, which the check doesn't name.
        CATALAN,
        // Fifteen Spanish words.
        "La casa de los abuelos está en el centro del pueblo y es muy bonita.",
        // Other scripts.
        "Οι κάτοικοι της γειτονιάς συναντήθηκαν στην πλατεία για να μιλήσουν για τα έργα στον δρόμο που κρατούν μήνες και δεν αφήνουν τα αυτοκίνητα να περάσουν.",
        "Жители района собрались на площади, чтобы поговорить о ремонте улицы, который длится уже несколько месяцев и мешает машинам проезжать по утрам.",
        "",
    ];
    let mut tipped: Vec<String> =
        quiet.iter().filter(|text| !tips(&one(text, lang("en-US"))).is_empty()).map(|t| t.chars().take(30).collect()).collect();
    for tag in ["es-ES", "pt-PT"] {
        if !tips(&one(CATALAN, lang(tag))).is_empty() {
            tipped.push(format!("Catalan tagged {tag}"));
        }
    }
    assert!(tipped.is_empty(), "{tipped:?}");
    assert!(tips(&Document::from_text("")).is_empty(), "an empty document");
}

#[test]
fn tips_are_capped_and_long_paragraphs_skipped_before_other_findings_are_lost() {
    let doc = doc_of((0..super::MAX_TIPS + 5).map(|_| Paragraph::with_text(SPANISH, CharProps::default())).collect());
    let mut untitled = doc.clone();
    untitled.core.title.clear();
    let all = super::super::check(&untitled);
    let mut wrong = Vec::new();
    if all.iter().filter(|i| i["rule"] == "textLanguage").count() != super::MAX_TIPS {
        wrong.push("tip count");
    }
    assert!(all.iter().any(|i| i["rule"] == "docTitle"), "other tips still reported");

    // A paragraph just inside the size limit is checked; one just over it isn't.
    let sentence = format!("{SPANISH} ");
    let fits = super::MAX_TEXT_BYTES / sentence.len();
    assert_eq!(tips(&one(&sentence.repeat(fits), CharProps::default())).len(), 1);
    if !tips(&one(&sentence.repeat(fits + 1), CharProps::default())).is_empty() {
        wrong.push("text size");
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
    assert_eq!(tips(&split(super::MAX_RUNS)).len(), 1);
    if !tips(&split(super::MAX_RUNS + 1)).is_empty() {
        wrong.push("run count");
    }
    assert!(wrong.is_empty(), "limits not applied: {wrong:?}");
}

#[test]
fn checking_leaves_the_document_unchanged() {
    let mut s = Session::new(doc_of(vec![Paragraph::with_text(ISSUE, CharProps::default()), Paragraph::with_text(ENGLISH, lang("es-ES"))]));
    let before = s.doc.clone();
    let report = s.run("file.accessibility", &json!({})).unwrap();
    assert_eq!(report["issues"].as_array().unwrap().iter().filter(|i| i["rule"] == "textLanguage").count(), 2);
    assert_eq!(s.doc, before);
}
