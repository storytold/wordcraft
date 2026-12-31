//! Author colours (#3362): the colour the user chooses for a named author's tracked changes and
//! comments, used wherever Track Changes Options colour "by author". A per-user preference, like
//! the other Track Changes Options (`Prefs::markup`), so it applies to every document that author
//! worked on.

use serde_json::{Value, json};
use wordcraft_doc::{Document, Rgb};
use wordcraft_layout::display::MarkupOptions;

use crate::cmd::accessibility::contrast_ratio;
use crate::{CmdError, CmdResult, Session, p};

/// The least contrast with white paper an author's colour may have: below it, text in that colour
/// can't be told from the page (WCAG's floor for large text and for marks that aren't text).
pub const AUTHOR_COLOR_MIN_CONTRAST: f64 = 3.0;

/// How many authors can have a colour of their own: more than any document's reviewers, and a
/// bound on what a script can put in the saved preferences.
pub const MAX_AUTHOR_COLORS: usize = 256;

/// Whether an author's changes and comments could be read on the page in `color`.
pub fn author_color_readable(color: Rgb) -> bool {
    contrast_ratio(color, Rgb::WHITE) >= AUTHOR_COLOR_MIN_CONTRAST
}

/// The authors a colour can be chosen for: those of the document's tracked changes, then of its
/// comments, then `me` (who is about to make changes), then anyone who already has a colour; each once.
pub fn color_authors(doc: &Document, m: &MarkupOptions, me: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let names = doc.revisions.iter().map(|r| r.author.as_str()).chain(doc.comments.values().map(|c| c.author.as_str()));
    names.chain([me]).chain(m.author_colors.keys().map(String::as_str)).filter(|a| seen.insert(*a)).map(str::to_string).collect()
}

/// `review.authorColor`: with `author` and `color`, choose that author's colour or give it back to
/// the automatic ones; always answer with every author and their choice.
pub(super) fn author_color(s: &mut Session, v: &Value) -> CmdResult {
    let (author, color) = (p::str(v, "author"), p::str(v, "color"));
    match (author, color) {
        (None, None) => {}
        (Some(author), Some(color)) => {
            let mut m = s.prefs.markup.clone();
            if color == "auto" {
                m.author_colors.remove(author);
            } else {
                let rgb = Rgb::parse(color).ok_or_else(|| CmdError::Params("`color`: \"auto\" or RRGGBB".into()))?;
                if !author_color_readable(rgb) {
                    return Err(CmdError::Failed(format!(
                        "review.authorColor: {} is too light to read on the page (contrast {:.1}:1 with white, at least {AUTHOR_COLOR_MIN_CONTRAST}:1 is needed); choose a darker colour",
                        rgb.hex(),
                        contrast_ratio(rgb, Rgb::WHITE),
                    )));
                }
                if !m.author_colors.contains_key(author) && m.author_colors.len() >= MAX_AUTHOR_COLORS {
                    return Err(CmdError::Failed(format!(
                        "review.authorColor: {MAX_AUTHOR_COLORS} authors already have a colour of their own; set one back to \"auto\" first"
                    )));
                }
                m.author_colors.insert(author.to_string(), rgb);
            }
            if m != s.prefs.markup {
                s.prefs.markup = m;
                s.relayout();
            }
        }
        _ => return Err(CmdError::Params("`author` and `color` go together; give neither to list the authors".into())),
    }
    let m = &s.prefs.markup;
    let authors: Vec<Value> = color_authors(&s.doc, m, &s.author)
        .into_iter()
        .map(|a| {
            let color = m.author_colors.get(&a).map_or_else(|| "auto".to_string(), |c| c.hex());
            json!({"author": a, "color": color})
        })
        .collect();
    Ok(json!({"authors": authors}))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::{Document, Rgb};
    use wordcraft_layout::Placed;
    use wordcraft_layout::display::{DisplayOptions, Draw, page_display};

    use crate::Session;

    /// "base" with a tracked insertion by Ana ("ana ") and one by Ben ("ben ").
    fn two_authors() -> Session {
        let mut s = Session::new(Document::new());
        s.view.proofing = false;
        s.run("document.setText", &json!({"text": "base"})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        for who in ["Ana", "Ben"] {
            s.author = who.into();
            s.run("caret.docStart", &json!({})).unwrap();
            s.run("text.insert", &json!({"text": format!("{} ", who.to_lowercase())})).unwrap();
        }
        s
    }

    /// The colour the first page draws the text containing `word` in.
    fn color_of(s: &mut Session, word: &str) -> Rgb {
        let l = s.layout();
        let opts = DisplayOptions { revisions: s.prefs.markup.clone(), ..Default::default() };
        page_display(&s.doc, &l.pages[0], &opts)
            .iter()
            .find_map(|d| if let Draw::Glyphs { text, color, .. } = d { text.contains(word).then_some(*color) } else { None })
            .unwrap_or_else(|| panic!("no text with {word:?} is drawn"))
    }

    /// #3362: a colour chosen for one author recolours that author's changes and nobody else's,
    /// "auto" gives the author's automatic colour back, and a fixed insertion colour still wins.
    #[test]
    fn an_authors_chosen_colour_marks_only_their_changes() {
        let mut s = two_authors();
        let (ana, ben) = (color_of(&mut s, "ana"), color_of(&mut s, "ben"));
        let chosen = Rgb(0x80, 0x00, 0x20);
        assert!(chosen != ana && chosen != ben);
        let r = s.run("review.authorColor", &json!({"author": "Ben", "color": chosen.hex()})).unwrap();
        assert_eq!((color_of(&mut s, "ana"), color_of(&mut s, "ben")), (ana, chosen));
        let listed = |r: &serde_json::Value, who: &str| {
            r["authors"].as_array().unwrap().iter().find(|a| a["author"] == who).map(|a| a["color"].as_str().unwrap().to_string())
        };
        assert_eq!((listed(&r, "Ana"), listed(&r, "Ben")), (Some("auto".into()), Some(chosen.hex())));

        // A fixed colour for insertions is not by author, so nobody's own colour shows.
        let fixed = Rgb(0x00, 0x40, 0x80);
        s.run("review.trackingOptions", &json!({"insertColor": fixed.hex()})).unwrap();
        assert_eq!((color_of(&mut s, "ana"), color_of(&mut s, "ben")), (fixed, fixed));
        s.run("review.trackingOptions", &json!({"insertColor": "byAuthor"})).unwrap();
        assert_eq!(color_of(&mut s, "ben"), chosen, "the author's colour outlives a change of the other options");

        let r = s.run("review.authorColor", &json!({"author": "Ben", "color": "auto"})).unwrap();
        assert_eq!((color_of(&mut s, "ben"), listed(&r, "Ben")), (ben, Some("auto".into())));
    }

    /// A colour that can't be read on the page is refused with the reason and changes nothing;
    /// so are half a request and a colour that isn't one.
    #[test]
    fn an_unreadable_author_colour_is_refused() {
        let mut s = two_authors();
        let before = (s.prefs.markup.clone(), color_of(&mut s, "ben"));
        for bad in [json!({"author": "Ben", "color": "FFFF00"}), json!({"author": "Ben", "color": "FFFFFF"})] {
            let err = s.run("review.authorColor", &bad).unwrap_err().to_string();
            assert!(err.contains("too light"), "{err}");
        }
        assert!(s.run("review.authorColor", &json!({"author": "Ben"})).is_err());
        assert!(s.run("review.authorColor", &json!({"color": "800020"})).is_err());
        assert!(s.run("review.authorColor", &json!({"author": "Ben", "color": "maroon"})).is_err());
        assert_eq!((s.prefs.markup.clone(), color_of(&mut s, "ben")), before);
    }

    /// Print Markup: the balloon of a comment is striped in its author's chosen colour.
    #[test]
    fn a_printed_comment_balloon_takes_its_authors_chosen_colour() {
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": "A sentence to comment on."})).unwrap();
        s.author = "Ben".into();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 2}, "focus": {"block": 0, "off": 10}})).unwrap();
        s.run("review.newComment", &json!({"text": "Why?"})).unwrap();
        let chosen = Rgb(0x80, 0x00, 0x20);
        let fills = |s: &Session| {
            let l = s.export_layout_with(true);
            l.pages[0].items.iter().filter(|i| matches!(i, Placed::Fill { color, .. } if *color == chosen)).count()
        };
        assert_eq!(fills(&s), 0);
        s.run("review.authorColor", &json!({"author": "Ben", "color": chosen.hex()})).unwrap();
        assert!(fills(&s) > 0, "the balloon's stripe is in the chosen colour");
    }

    /// Print Markup: a reply's author line takes the colour chosen for whoever wrote the reply, and
    /// the comment it answers keeps its own author's.
    #[test]
    fn a_printed_reply_names_its_author_in_their_chosen_colour() {
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": "A sentence to comment on."})).unwrap();
        s.author = "Ben".into();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 2}, "focus": {"block": 0, "off": 10}})).unwrap();
        s.run("review.newComment", &json!({"text": "Why?"})).unwrap();
        let id = *s.doc.comments.keys().next().unwrap();
        s.author = "Ana".into();
        s.run("review.reply", &json!({"id": id, "text": "Because."})).unwrap();
        // The author line is the text drawn just before what its author wrote.
        let name_color = |s: &Session, wrote: &str| {
            let l = s.export_layout_with(true);
            let drawn = page_display(&s.doc, &l.pages[0], &DisplayOptions::default());
            let texts: Vec<(&str, Rgb)> =
                drawn.iter().filter_map(|d| if let Draw::Glyphs { text, color, .. } = d { Some((&**text, *color)) } else { None }).collect();
            let at = texts.iter().position(|(text, _)| text.contains(wrote)).unwrap_or_else(|| panic!("{wrote:?} is not drawn"));
            texts[at.checked_sub(1).expect("an author line comes first")].1
        };
        let ben = name_color(&s, "Why?");
        let chosen = Rgb(0x80, 0x00, 0x20);
        assert!(chosen != ben);
        s.run("review.authorColor", &json!({"author": "Ana", "color": chosen.hex()})).unwrap();
        assert_eq!((name_color(&s, "Why?"), name_color(&s, "Because.")), (ben, chosen));
    }
}
