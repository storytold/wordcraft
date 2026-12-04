//! Print Markup for the text formats: HTML, Markdown and plain text copies end with the
//! document's comments, numbered in document order, each with its author, the text it comments
//! on, what it says and its replies (like the notes at the end of a printed document).

use std::collections::{BTreeMap, HashMap, HashSet};

use wordcraft_doc::para::{InlineObject, OBJ};
use wordcraft_doc::{Document, StoryRef};

/// Longest quoted anchor text (characters).
const MAX_QUOTE: usize = 200;
const MAX_COMMENTS: usize = 5_000;
const MAX_REPLIES: usize = 200;
const MAX_PARENT_CHAIN: usize = 64;

/// One comment as written out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub author: String,
    /// The text it comments on (shortened), or empty.
    pub quote: String,
    pub text: String,
    /// (author, text) of each reply, oldest first.
    pub replies: Vec<(String, String)>,
}

fn root(doc: &Document, id: u32) -> u32 {
    let mut cur = id;
    for _ in 0..MAX_PARENT_CHAIN {
        match doc.comments.get(&cur).and_then(|c| c.parent) {
            Some(p) if p != cur && doc.comments.contains_key(&p) => cur = p,
            _ => break,
        }
    }
    cur
}

fn author(a: &str) -> String {
    if a.trim().is_empty() { "Author".to_string() } else { a.trim().to_string() }
}

fn text_of(doc: &Document, part: u32) -> String {
    doc.plain_text(StoryRef::Part(part)).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The document's top-level comments: those anchored in the body in document order, then the
/// rest; replies go under the comment they answer.
pub fn notes(doc: &Document) -> Vec<Note> {
    if doc.comments.is_empty() {
        return Vec::new();
    }
    // Anchor order and the text between each comment's start and end.
    let mut order: Vec<u32> = Vec::new();
    let mut seen = HashSet::new();
    let mut quotes: HashMap<u32, String> = HashMap::new();
    let mut open: Vec<u32> = Vec::new();
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        for (off, c) in p.text.char_indices() {
            if c == OBJ {
                match p.object_at(off) {
                    Some(InlineObject::CommentStart { id }) => {
                        if seen.insert(*id) {
                            order.push(*id);
                        }
                        if !open.contains(id) && open.len() < 64 {
                            open.push(*id);
                        }
                    }
                    Some(InlineObject::CommentEnd { id }) => open.retain(|x| x != id),
                    _ => {}
                }
                continue;
            }
            for id in &open {
                let q = quotes.entry(*id).or_default();
                if q.chars().count() <= MAX_QUOTE {
                    q.push(c);
                }
            }
        }
        for id in &open {
            quotes.entry(*id).or_default().push(' ');
        }
    }
    let mut ids: Vec<u32> = doc.comments.keys().copied().collect();
    ids.sort_by(|&a, &b| doc.comment_order(a, b));
    for id in &ids {
        if seen.insert(*id) {
            order.push(*id);
        }
    }
    let mut replies: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for id in &ids {
        let r = root(doc, *id);
        if r != *id {
            let v = replies.entry(r).or_default();
            if v.len() < MAX_REPLIES {
                v.push(*id);
            }
        }
    }
    let mut out = Vec::new();
    for id in order {
        let Some(c) = doc.comments.get(&id) else { continue };
        if root(doc, id) != id {
            continue;
        }
        let quote = quotes.get(&id).map(|q| q.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        let quote = if quote.chars().count() > MAX_QUOTE { format!("{}…", quote.chars().take(MAX_QUOTE).collect::<String>()) } else { quote };
        let replies =
            replies.get(&id).into_iter().flatten().filter_map(|r| doc.comments.get(r)).map(|r| (author(&r.author), text_of(doc, r.part))).collect();
        out.push(Note { author: author(&c.author), quote, text: text_of(doc, c.part), replies });
        if out.len() >= MAX_COMMENTS {
            break;
        }
    }
    out
}

/// `bytes` (a copy in format `ext`) with the comments written at its end.
pub fn append(ext: &str, doc: &Document, bytes: Vec<u8>) -> Vec<u8> {
    let notes = notes(doc);
    if notes.is_empty() {
        return bytes;
    }
    match ext {
        "html" | "htm" | "xhtml" => {
            let mut s = match String::from_utf8(bytes) {
                Ok(s) => s,
                Err(e) => return e.into_bytes(),
            };
            let at = s.rfind("</body>").unwrap_or(s.len());
            s.insert_str(at, &html(&notes));
            s.into_bytes()
        }
        "md" | "markdown" => {
            let mut s = bytes;
            s.extend_from_slice(markdown(&notes).as_bytes());
            s
        }
        "txt" | "text" => {
            let mut s = bytes;
            s.extend_from_slice(text(&notes).as_bytes());
            s
        }
        _ => bytes,
    }
}

fn html(notes: &[Note]) -> String {
    use crate::html::esc;
    let mut s = String::from("<section class=\"comments\">\n<h2>Comments</h2>\n<ol>\n");
    for (i, n) in notes.iter().enumerate() {
        s.push_str(&format!("<li id=\"comment-{}\"><p><strong>{}</strong>", i + 1, esc(&n.author)));
        if !n.quote.is_empty() {
            s.push_str(&format!(" on <q>{}</q>", esc(&n.quote)));
        }
        s.push_str(&format!(": {}</p>", esc(&n.text)));
        if !n.replies.is_empty() {
            s.push_str("<ul>");
            for (a, t) in &n.replies {
                s.push_str(&format!("<li><strong>{}</strong>: {}</li>", esc(a), esc(t)));
            }
            s.push_str("</ul>");
        }
        s.push_str("</li>\n");
    }
    s.push_str("</ol>\n</section>\n");
    s
}

fn markdown(notes: &[Note]) -> String {
    use crate::markdown::escape;
    let mut s = String::from("\n\n## Comments\n\n");
    for (i, n) in notes.iter().enumerate() {
        s.push_str(&format!("{}. **{}**", i + 1, escape(&n.author)));
        if !n.quote.is_empty() {
            s.push_str(&format!(" on “{}”", escape(&n.quote)));
        }
        s.push_str(&format!(": {}\n", escape(&n.text)));
        for (a, t) in &n.replies {
            s.push_str(&format!("    - **{}**: {}\n", escape(a), escape(t)));
        }
    }
    s
}

fn text(notes: &[Note]) -> String {
    let mut s = String::from("\r\n\r\nComments\r\n");
    for (i, n) in notes.iter().enumerate() {
        s.push_str(&format!("\r\n[{}] {}", i + 1, n.author));
        if !n.quote.is_empty() {
            s.push_str(&format!(" on “{}”", n.quote));
        }
        s.push_str(&format!(": {}\r\n", n.text));
        for (a, t) in &n.replies {
            s.push_str(&format!("    {a}: {t}\r\n"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::{Comment, Document, Paragraph, para_block};

    #[test]
    fn replies_are_ordered_oldest_first() {
        let mut doc = Document::new();
        doc.parts.insert(
            1,
            wordcraft_doc::Part { blocks: vec![para_block(Paragraph::with_text("Root comment", Default::default()))], ..Default::default() },
        );
        doc.comments.insert(1, Comment { author: "Alice".into(), date: "2026-10-15T10:00:00Z".into(), parent: None, part: 1, ..Default::default() });

        doc.parts.insert(
            3,
            wordcraft_doc::Part { blocks: vec![para_block(Paragraph::with_text("Second reply", Default::default()))], ..Default::default() },
        );
        doc.comments
            .insert(3, Comment { author: "Charlie".into(), date: "2026-10-15T10:30:00Z".into(), parent: Some(1), part: 3, ..Default::default() });

        doc.parts.insert(
            2,
            wordcraft_doc::Part { blocks: vec![para_block(Paragraph::with_text("First reply", Default::default()))], ..Default::default() },
        );
        doc.comments.insert(2, Comment { author: "Bob".into(), date: "2026-10-15T10:15:00Z".into(), parent: Some(1), part: 2, ..Default::default() });

        let n = notes(&doc);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].author, "Alice");
        assert_eq!(n[0].replies, vec![("Bob".to_string(), "First reply".to_string()), ("Charlie".to_string(), "Second reply".to_string()),]);
    }

    /// The reply ids, by their author names, of the one note a document with a top-level comment
    /// (id 0) and these (id, date) replies, inserted in the order given, gets.
    fn reply_ids(list: &[(u32, String)]) -> Vec<u32> {
        let mut doc = Document::new();
        doc.comments.insert(0, Comment { author: "Root".into(), date: "2026-10-01T09:00:00Z".into(), ..Default::default() });
        for (id, date) in list {
            doc.comments.insert(*id, Comment { author: id.to_string(), date: date.clone(), parent: Some(0), ..Default::default() });
        }
        let n = notes(&doc);
        assert_eq!(n.len(), 1);
        n[0].replies.iter().filter_map(|(a, _)| a.parse().ok()).collect()
    }

    #[test]
    fn replies_with_mixed_dates_have_one_order() {
        // 1 < 2 and 2 < 3 by id, but 3 < 1 by date: an order that ignores dates whenever one side
        // has none is not transitive here.
        let list = vec![(1, "2026-10-17T09:00:00Z".to_string()), (2, String::new()), (3, "2026-10-15T09:00:00Z".to_string())];
        let mut rev = list.clone();
        rev.reverse();
        let got = reply_ids(&list);
        assert_eq!(got.len(), 3);
        assert_eq!(reply_ids(&rev), got);
        let at = |id| got.iter().position(|&x| x == id);
        // Dated replies by date; the undated one before or after both, not between them.
        assert!(at(3) < at(1));
        assert!(at(2) < at(3) || at(2) > at(1));
    }

    #[test]
    fn replies_kept_under_the_cap_do_not_depend_on_input_order() {
        // More replies than the cap, a third undated, and dates running against the ids.
        let list: Vec<(u32, String)> = (1..=MAX_REPLIES as u32 + 50)
            .map(|id| {
                let m = 300 - id;
                (id, if id % 3 == 0 { String::new() } else { format!("2026-10-15T{:02}:{:02}:00Z", m / 60, m % 60) })
            })
            .collect();
        let mut rev = list.clone();
        rev.reverse();
        let kept = reply_ids(&list);
        assert_eq!(kept.len(), MAX_REPLIES);
        assert_eq!(reply_ids(&rev), kept);
        // The ones kept are the first in the order, listed in it.
        let mut doc = Document::new();
        for (id, date) in &list {
            doc.comments.insert(*id, Comment { date: date.clone(), ..Default::default() });
        }
        assert!(kept.windows(2).all(|w| doc.comment_order(w[0], w[1]).is_lt()));
        let dropped: Vec<u32> = list.iter().map(|(id, _)| *id).filter(|id| !kept.contains(id)).collect();
        assert_eq!(dropped.len(), 50);
        assert!(kept.iter().all(|&k| dropped.iter().all(|&x| doc.comment_order(k, x).is_lt())));
    }
}
