//! A Markdown file edited in the formatted view and saved keeps its YAML front matter and its
//! comments as they were (#9455). Synthetic notes, written for these tests.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use wordcraft_doc::{Document, Pos, StoryRef};
use wordcraft_engine::{Selection, Session};

const FRONT: &str = "---\ntitle: Study notes\nlang: pl-PL\ntags: [notes, example]\ncustom:\n  status: draft\n---\n\n";
const NOTE: &str = "<!-- Keep this editorial note,\n     over two lines. -->\n";
const LAST: &str = "<!-- the end -->";

/// The issue's example, with a comment between blocks and one at the end.
fn notes() -> String {
    format!("{FRONT}{NOTE}\n# Notes\n\nA paragraph to edit.\n\n<!-- between -->\n\nAnother paragraph.\n\n{LAST}\n")
}

struct Scratch(PathBuf);
impl Scratch {
    fn new(text: impl AsRef<[u8]>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("wordcraft-md-kept-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("notes.md"), text).unwrap();
        Self(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join("notes.md")
    }
    fn open(&self) -> Session {
        let mut s = Session::new(Document::from_text(""));
        s.run("file.open", &json!({"path": self.file().to_string_lossy()})).unwrap();
        s
    }
    fn read(&self) -> String {
        std::fs::read_to_string(self.file()).unwrap()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn body_text(s: &Session) -> String {
    s.doc.para_paths(StoryRef::Body).iter().filter_map(|p| s.doc.para(StoryRef::Body, p)).map(|p| p.plain_text()).collect::<Vec<_>>().join("\n")
}

/// Puts the caret at the start of the paragraph holding `text`.
fn caret_at(s: &mut Session, text: &str) {
    let path =
        s.doc.para_paths(StoryRef::Body).into_iter().find(|p| s.doc.para(StoryRef::Body, p).is_some_and(|p| p.plain_text().contains(text))).unwrap();
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path, off: 0 });
}

fn save(s: &mut Session) {
    s.run("file.save", &json!({})).unwrap();
}

#[test]
fn front_matter_is_not_document_text() {
    let file = Scratch::new(notes());
    let s = file.open();
    let text = body_text(&s);
    assert!(!text.contains("title") && !text.contains("status"), "{text}");
    assert!(text.starts_with("Notes"), "{text}");
}

#[test]
fn an_edited_file_keeps_its_front_matter_and_comments_where_they_were() {
    let file = Scratch::new(notes());
    let mut s = file.open();
    caret_at(&mut s, "A paragraph to edit.");
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    save(&mut s);
    let written = file.read();
    assert!(written.contains("Edited. "), "the edit is saved: {written}");
    assert!(written.starts_with(FRONT), "front matter first, as it was: {written}");
    let order = [NOTE, "# Notes", "Edited. ", "<!-- between -->", "Another paragraph.", LAST];
    let at: Vec<usize> = order.iter().map(|part| written.find(part).unwrap_or_else(|| panic!("{part:?} kept: {written}"))).collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "each where it was: {written}");

    // Opened again, it reads as the edited document, and a second edit keeps them too.
    let mut s = file.open();
    assert!(body_text(&s).contains("Edited. A paragraph"), "{}", body_text(&s));
    caret_at(&mut s, "Another paragraph.");
    s.run("text.insert", &json!({"text": "Again. "})).unwrap();
    save(&mut s);
    let again = file.read();
    assert!(again.starts_with(FRONT) && again.contains(NOTE) && again.contains("<!-- between -->") && again.contains(LAST), "{again}");
    assert!(again.find("<!-- between -->") < again.find("Again. "), "{again}");
}

#[test]
fn comments_stay_beside_an_edited_block() {
    // The comment's neighbours are edited, inserted before and removed after.
    let file = Scratch::new("First.\n\n<!-- c -->\n\nSecond.\n\nThird.\n");
    let mut s = file.open();
    caret_at(&mut s, "First.");
    s.run("text.insert", &json!({"text": "Zero."})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    save(&mut s);
    let written = file.read();
    assert!(!written.starts_with("---"), "no front matter is made up: {written}");
    let (zero, first, c, second) =
        (written.find("Zero.").unwrap(), written.find("First.").unwrap(), written.find("<!-- c -->").unwrap(), written.find("Second.").unwrap());
    assert!(zero < first && first < c && c < second, "{written}");
}

#[test]
fn a_rule_at_the_start_is_still_a_rule() {
    // `---` then a blank line is a rule, not front matter.
    let file = Scratch::new("---\n\nText.\n\n---\n");
    let s = file.open();
    assert!(body_text(&s).contains("Text."));
    // Unclosed, it is not front matter either.
    let file = Scratch::new("---\ntitle: Unclosed\n");
    let s = file.open();
    assert!(body_text(&s).contains("Unclosed"), "{}", body_text(&s));
}

#[test]
fn front_matter_closed_at_the_end_of_the_file_stays_front_matter() {
    // The closing `---` has no line break after it.
    let file = Scratch::new("---\ntitle: Keep\n---");
    let mut s = file.open();
    caret_at(&mut s, "");
    s.run("text.insert", &json!({"text": "One"})).unwrap();
    save(&mut s);
    let written = file.read();
    assert!(written.starts_with("---\ntitle: Keep\n---\n"), "{written}");
    let s = file.open();
    let text = body_text(&s);
    assert!(text.contains("One") && !text.contains("title"), "{text}");
}

#[test]
fn a_comment_after_a_line_that_only_looks_like_a_fence_is_kept() {
    // A backtick in its info string makes it a paragraph, not the start of a code block.
    let file = Scratch::new("```not`a-fence\n\n<!-- keep -->\n\nPara.\n");
    let mut s = file.open();
    caret_at(&mut s, "Para.");
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    save(&mut s);
    let written = file.read();
    assert!(written.contains("Edited. ") && written.contains("<!-- keep -->"), "{written}");
}

#[test]
fn a_comment_on_the_first_line_after_a_byte_order_mark_is_kept_with_the_mark() {
    let file = Scratch::new("\u{FEFF}<!-- top -->\n\nPara.\n");
    let mut s = file.open();
    caret_at(&mut s, "Para.");
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    save(&mut s);
    let written = file.read();
    assert!(written.starts_with('\u{FEFF}') && written.contains("<!-- top -->") && written.contains("Edited. "), "{written:?}");
}

#[test]
fn a_fence_on_the_first_line_after_a_byte_order_mark_opens_code() {
    // A comment inside the code is code, not a comment to put back beside it.
    let file = Scratch::new("\u{FEFF}```\n<!-- code -->\n```\n\nPara.\n");
    let mut s = file.open();
    caret_at(&mut s, "Para.");
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    save(&mut s);
    let written = file.read();
    assert!(written.contains("Edited. ") && written.matches("<!-- code -->").count() == 1, "{written:?}");
}

#[test]
fn front_matter_is_kept_when_the_file_text_is_not() {
    // Not UTF-8, or longer than the view takes: the file's text is not kept to write back, but
    // its front matter is.
    let legacy = b"---\ntitle: Legacy\n---\n\nCaf\xe9 au lait.\n".to_vec();
    let long = format!("---\ntitle: Long\n---\n\n{}", "A line of the long file.\n\n".repeat(2 * 1024 * 1024 / 20)).into_bytes();
    for (text, front) in [(legacy, "---\ntitle: Legacy\n---\n"), (long, "---\ntitle: Long\n---\n")] {
        let file = Scratch::new(&text);
        let mut s = file.open();
        assert!(!body_text(&s).contains("title"), "front matter is not document text");
        caret_at(&mut s, "");
        s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
        save(&mut s);
        let written = file.read();
        assert!(written.starts_with(front) && written.contains("Edited. "), "{}", written.chars().take(200).collect::<String>());
    }
}

#[test]
fn front_matter_longer_than_the_view_takes_is_kept() {
    // Its closing line is past the head of the file that is read for the view.
    let front = format!("---\nnotes: |\n{}---\n", "  A long line of notes for other tools.\n".repeat(2 * 1024 * 1024 / 30));
    let file = Scratch::new(format!("{front}\nBody.\n"));
    let mut s = file.open();
    assert!(!body_text(&s).contains("notes"), "front matter is not document text");
    caret_at(&mut s, "Body.");
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    save(&mut s);
    let written = file.read();
    assert!(written.starts_with(&front) && written.contains("Edited. "), "{}", written.chars().take(200).collect::<String>());
}

#[test]
fn a_comment_stays_put_after_a_body_that_starts_like_front_matter() {
    // After the front matter, `---`, a line and `---` are a rule and a heading, not more of it.
    let file = Scratch::new("---\ntitle: Real\n---\n\n---\nHeading\n---\n\n<!-- keep -->\n\nEnd.\n");
    let mut s = file.open();
    caret_at(&mut s, "End.");
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    save(&mut s);
    let written = file.read();
    let (heading, keep, end) = (written.find("Heading").unwrap(), written.find("<!-- keep -->").unwrap(), written.find("Edited. End.").unwrap());
    assert!(heading < keep && keep < end, "{written}");
}

#[test]
fn a_line_that_only_starts_like_the_closing_one_at_the_end_of_the_head_does_not_close_it() {
    // The head read for the view (two bytes past its limit) ends just after the `---` of
    // `---suffix`, inside the front matter.
    let start = "---\nnotes: \"";
    let pad = "A long line of notes for other tools.\n".repeat(2 * 1024 * 1024 / 30);
    let pad = &pad[..2 * 1024 * 1024 - 2 - start.len()];
    let front = format!("{start}{pad}\n---suffix\nend\"\n---\n");
    let file = Scratch::new(format!("{front}\nBody.\n"));
    let mut s = file.open();
    assert!(!body_text(&s).contains("suffix"), "front matter is not document text");
    caret_at(&mut s, "Body.");
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    save(&mut s);
    let written = file.read();
    assert!(written.starts_with(&front) && written.contains("Edited. "), "{}", written.chars().take(200).collect::<String>());
}

#[test]
fn a_utf8_file_longer_than_the_view_takes_keeps_its_byte_order_mark() {
    let front = "\u{FEFF}---\ntitle: Marked\n---\n";
    let file = Scratch::new(format!("{front}\n{}", "A line of the long file.\n\n".repeat(2 * 1024 * 1024 / 20)));
    let mut s = file.open();
    caret_at(&mut s, "");
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    save(&mut s);
    let written = file.read();
    assert!(written.starts_with(front) && written.contains("Edited. "), "{:?}", written.chars().take(200).collect::<String>());
}

#[test]
fn front_matter_longer_than_the_view_takes_is_kept_in_a_utf16_file() {
    let front = format!("---\nnotes: |\n{}---\n", "  A long line of notes for other tools.\n".repeat(2 * 1024 * 1024 / 60));
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(format!("{front}\nBody.\n").encode_utf16().flat_map(u16::to_le_bytes));
    let file = Scratch::new(bytes);
    let mut s = file.open();
    assert!(!body_text(&s).contains("notes"), "front matter is not document text");
    caret_at(&mut s, "Body.");
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    save(&mut s);
    let written = file.read();
    let written = written.trim_start_matches('\u{FEFF}');
    assert!(written.starts_with(&front) && written.contains("Edited. "), "{}", written.chars().take(200).collect::<String>());
}

#[test]
fn front_matter_is_kept_in_a_utf16_file_without_a_byte_order_mark() {
    // The reader takes these bytes for UTF-16 by their zero bytes, though they are valid UTF-8 too.
    let long = format!("---\nnotes: |\n{}---\n", "  A long line of notes for other tools.\n".repeat(2 * 1024 * 1024 / 60));
    for front in ["---\ntitle: Wide\n---\n".to_string(), long] {
        let bytes: Vec<u8> = format!("{front}\nBody.\n").encode_utf16().flat_map(u16::to_le_bytes).collect();
        let file = Scratch::new(bytes);
        let mut s = file.open();
        assert!(body_text(&s).starts_with("Body."), "front matter is not document text");
        caret_at(&mut s, "Body.");
        s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
        save(&mut s);
        let written = file.read();
        assert!(written.starts_with(&front) && written.contains("Edited. "), "{}", written.chars().take(200).collect::<String>());
    }
}
