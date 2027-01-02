//! EPUB import (EPUB 2 and 3, reflowable). `craft-epub` reads the package and `craft-html` each
//! content document.
//!
//! What belongs to the book and not to one of its files is worked out here, on the markup before
//! the HTML reader sees it ([`Book::markup`]):
//!
//! - linked style sheets are put in the page, as most books keep their indents, alignment and
//!   italics there;
//! - links between files, and to any element's `id`, become links to bookmarks;
//! - what `epub:type` or an ARIA role marks as a footnote or endnote becomes one, at its reference.
//!
//! Each file starts a new page, as in a reading system. A file that can't be read leaves a
//! highlighted line saying so in its place, so a book is never silently shorter than it was. So does
//! a picture that can't be shown, by its alt text or else a line with its file's name.
//! Encrypted books are refused. A fixed-layout book opens as flowing text.

use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use craft_epub::Epub;
use craft_flow::{FBlock, Flow, Fmt, Inline, Kind, Para};
use craft_html::{Lexer, Options, Tag, Token, unescape_attr};
use craft_wordmodel::Rgb;
use wordcraft_doc::Document;

/// Style sheet text one book's pages may be given in all: a sheet is read again for each page.
const MAX_CSS: usize = 64 << 20;

/// Elements HTML closes by themselves.
const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

/// Bookmarks that stand for a note until its text is put there.
const NOTE: &str = "wordcraft-note-";

/// How a [`no_picture`] line starts.
const NO_PICTURE: &str = "[This picture could not be shown: ";

pub fn import(bytes: &[u8]) -> Result<Document, String> {
    let mut epub = Epub::open(bytes).map_err(|e| format!("EPUB: {e}"))?;
    if epub.encryption().map_err(|e| format!("EPUB: {e}"))?.iter().any(|e| !e.is_font_obfuscation()) {
        return Err("This EPUB is encrypted (copy protected), so it can't be opened.".into());
    }
    let package = epub.package.clone();
    let mut flow = Flow::default();
    flow.meta.title = package.title.clone();
    flow.meta.author = package.creators.join("; ");

    let mut book = Book::read(epub, package.spine.iter().map(|s| (s.path.as_deref(), s.idref.as_str())));
    book.index();
    let mut any = false;
    for k in 0..book.pages.len() {
        let read = book.page(k);
        any |= read.is_some();
        let mut blocks = read.unwrap_or_else(|| vec![book.missing(k)]);
        if !flow.blocks.is_empty()
            && let Some(FBlock::Para(p)) = blocks.first_mut()
        {
            p.page_break = true;
        }
        flow.blocks.append(&mut blocks);
    }
    if !any {
        return Err("EPUB: none of the book's text can be read.".into());
    }

    craft_flow::begin_import();
    let mut doc = craft_flow::to_doc(&flow);
    if let Some(lang) = package.language {
        Arc::make_mut(&mut doc.styles).default_chr.lang = Some(lang);
    }
    crate::from_shared(doc)
}

/// A content document.
struct Page {
    /// Its archive path, or its id in the reading order when the package lists no file for it.
    path: String,
    /// `None` when the archive has no such file or it is damaged.
    source: Option<String>,
    /// The file is a picture: `source` only shows it.
    picture: bool,
    /// The page's own bookmark, for links to the file.
    name: String,
    /// Bookmarks of the ids something links to.
    ids: HashMap<String, String>,
    /// Notes put at their references, as the bytes of `source` their elements take up.
    notes: Vec<Range<usize>>,
}

/// A note's element: its page, whole and content bytes, and whether it is an endnote.
#[derive(Clone)]
struct Note {
    page: usize,
    whole: Range<usize>,
    content: Range<usize>,
    endnote: bool,
    /// Its bookmark, when more than its reference links to it: they lead to where the reference is.
    bookmark: Option<String>,
}

struct Book<'a> {
    epub: RefCell<Epub<'a>>,
    pages: Vec<Page>,
    by_path: HashMap<String, usize>,
    /// Notes by page and id, removed as their first reference takes them.
    notes: HashMap<(usize, String), Note>,
    sheets: HashMap<String, Option<Arc<str>>>,
    css_left: usize,
    lists: u32,
    /// The alt texts given to pictures without one, which are shown when the picture can't be.
    stand_ins: HashSet<String>,
}

/// A page's markup for the HTML reader and the notes it refers to.
#[derive(Default)]
struct Markup {
    html: String,
    /// Each with the mark its reference had.
    notes: Vec<(Note, String)>,
}

impl<'a> Book<'a> {
    /// `spine` gives each part's path, `None` when the package lists no file for it, and id.
    fn read<'p>(mut epub: Epub<'a>, spine: impl Iterator<Item = (Option<&'p str>, &'p str)>) -> Self {
        let mut pages: Vec<Page> = Vec::new();
        let mut by_path = HashMap::new();
        let mut unlisted = HashSet::new();
        for (path, id) in spine {
            let name = format!("page{}", pages.len() + 1);
            let Some(path) = path else {
                if unlisted.insert(id) {
                    pages.push(Page { path: id.into(), source: None, picture: false, name, ids: HashMap::new(), notes: Vec::new() });
                }
                continue;
            };
            // A file the spine lists again is read once: a small file could otherwise make a huge book.
            if by_path.contains_key(path) {
                continue;
            }
            by_path.insert(path.to_string(), pages.len());
            let media_type = epub.package.manifest.iter().find(|i| i.path == path).map_or("", |i| i.media_type.as_str());
            let picture = media_type.starts_with("image/") && media_type != "image/svg+xml";
            let source = if picture {
                let file = path.rsplit('/').next().unwrap_or(path).replace('%', "%25").replace('#', "%23").replace('?', "%3F");
                Some(format!("<img src=\"{}\">", craft_html::escape_dq(&file)))
            } else {
                epub.read(path).ok().flatten().map(|b| craft_html::doc::decode(&b).to_string())
            };
            pages.push(Page { path: path.into(), source, picture, name, ids: HashMap::new(), notes: Vec::new() });
        }
        Book {
            epub: RefCell::new(epub),
            pages,
            by_path,
            notes: HashMap::new(),
            sheets: HashMap::new(),
            css_left: MAX_CSS,
            lists: 0,
            stand_ins: HashSet::new(),
        }
    }

    /// Find the notes and what links lead to, over the whole book, before any page is written.
    fn index(&mut self) {
        let mut links: Vec<(usize, String)> = Vec::new();
        let mut references: HashSet<(usize, String)> = HashSet::new();
        let mut notes = HashMap::new();
        for (k, page) in self.pages.iter().enumerate() {
            let Some(source) = &page.source else { continue };
            // The note being read, its element's name and how many of that name are open in it.
            let mut open: Option<(String, String, usize, Note)> = None;
            let mut svg = 0usize;
            let mut lexer = Lexer::with(source, options());
            loop {
                let from = lexer.pos();
                let Some(token) = lexer.next() else { break };
                match token {
                    // Only its pictures are kept.
                    Token::Start(tag) if tag.name == "svg" => svg += usize::from(!tag.self_close),
                    Token::End(name) if name == "svg" => svg = svg.saturating_sub(1),
                    _ if svg > 0 => {}
                    Token::Start(tag) => {
                        if let Some((_, name, depth, _)) = &mut open {
                            *depth += usize::from(*name == tag.name && !tag.self_close);
                        } else if let (Some(endnote), Some(id), false) = (note_kind(&tag), tag.attr("id"), tag.self_close) {
                            let at = lexer.pos();
                            open = Some((id, tag.name.clone(), 1, Note { page: k, whole: from..at, content: at..at, endnote, bookmark: None }));
                        }
                        if tag.name == "a"
                            && let Some((page, Some(id))) = tag.attr("href").and_then(|h| self.target(k, &h))
                        {
                            // A note can't hold a note: one that only a note refers to stays where it is.
                            if is_reference(&tag) && open.is_none() {
                                references.insert((page, id.clone()));
                            }
                            links.push((page, id));
                        }
                    }
                    Token::End(name) => {
                        let Some((_, open_name, depth, note)) = &mut open else { continue };
                        *depth -= usize::from(name == *open_name);
                        if *depth == 0 {
                            note.content.end = from;
                            note.whole.end = lexer.pos();
                            if let Some((id, _, _, note)) = open.take() {
                                notes.entry((k, id)).or_insert(note);
                            }
                        }
                    }
                    Token::Text(_) => {}
                }
            }
        }
        // A note nothing refers to as one stays where it is.
        notes.retain(|key, _| references.contains(key));
        for note in notes.values() {
            if let Some(page) = self.pages.get_mut(note.page) {
                page.notes.push(note.whole.clone());
            }
        }
        for (k, id) in links {
            let Some(page) = self.pages.get_mut(k) else { continue };
            let name = format!("{}_{}", page.name, page.ids.len() + 1);
            match page.ids.entry(id) {
                Entry::Vacant(entry) => drop(entry.insert(name)),
                // A second link to it.
                Entry::Occupied(entry) => {
                    if let Some(note) = notes.get_mut(&(k, entry.key().clone())) {
                        note.bookmark = Some(entry.get().clone());
                    }
                }
            }
        }
        self.notes = notes;
    }

    /// The page and id `href` in page `from` leads to; `None` when it leaves the book's pages.
    fn target(&self, from: usize, href: &str) -> Option<(usize, Option<String>)> {
        let href = href.trim();
        let (file, id) = href.split_once('#').map_or((href, None), |(f, id)| (f, Some(id)));
        let page = if file.is_empty() {
            from
        } else if has_scheme(file) {
            return None;
        } else {
            let dir = craft_epub::dir_of(&self.pages.get(from)?.path);
            *self.by_path.get(&craft_epub::resolve(dir, file))?
        };
        Some((page, id.filter(|id| !id.is_empty()).map(percent_decode)))
    }

    /// A line that says page `k` is missing.
    fn missing(&self, k: usize) -> FBlock {
        let path = self.pages.get(k).map_or("", |p| p.path.as_str());
        let warning = Fmt { italic: true, background: Some(Rgb(255, 255, 0)), ..Fmt::default() };
        let text = format!("[Part of this book is missing: “{path}” could not be read from the EPUB file.]");
        FBlock::Para(Para { inlines: vec![Inline::Text(text, warning)], ..Para::default() })
    }

    /// Page `k`'s blocks, its notes in them; `None` when it can't be read.
    fn page(&mut self, k: usize) -> Option<Vec<FBlock>> {
        let page = self.pages.get_mut(k)?;
        let source = page.source.take()?;
        let picture = page.picture;
        let lifted = !page.notes.is_empty();
        let markup = self.markup(k, &source, 0..source.len());
        let sheet = self.style(k, &source);
        let mut blocks = self.blocks(k, &sheet, &markup.html);
        let notes = markup.notes.into_iter().map(|(note, mark)| Some(self.note(k, &source, &sheet, note, &mark))).collect::<Vec<_>>();
        put_notes(&mut blocks, &mut { notes });
        // A picture that couldn't be read leaves nothing.
        let mut shown = !picture;
        each_para(&mut blocks, &mut |p| shown |= p.inlines.iter().any(|i| matches!(i, Inline::Image(..))));
        if !shown {
            return None;
        }
        // The line that set the notes off, now that they are gone.
        while lifted && matches!(blocks.last(), Some(FBlock::Para(p)) if p.kind == Kind::Rule) {
            blocks.pop();
        }
        // A later page's notes are read from this page's source.
        if let Some(page) = self.pages.get_mut(k) {
            page.source = Some(source);
        }
        Some(blocks)
    }

    /// `note` as the flow holds one, without the mark it starts with (its number is Word's).
    fn note(&mut self, k: usize, source: &str, sheet: &str, note: Note, mark: &str) -> Inline {
        let other = if note.page == k { None } else { self.pages.get(note.page).and_then(|p| p.source.clone()) };
        let (source, sheet) = match &other {
            Some(s) => (s.as_str(), self.style(note.page, s)),
            None => (source, sheet.to_string()),
        };
        let html = self.markup(note.page, source, note.content).html;
        let mut blocks = self.blocks(note.page, &sheet, &html);
        if let Some(FBlock::Para(p)) = blocks.first_mut() {
            drop_mark(&mut p.inlines, mark);
        }
        Inline::Note { endnote: note.endnote, custom: String::new(), blocks, fmt: Fmt::default() }
    }

    fn blocks(&mut self, k: usize, sheet: &str, html: &str) -> Vec<FBlock> {
        let Some(page) = self.pages.get(k) else { return Vec::new() };
        let images = |src: &str| self.epub.borrow_mut().read_href(&page.path, src).ok().flatten().map(Arc::new);
        let mut blocks = craft_html::doc::parse_with(&format!("{sheet}{html}"), &images).blocks;
        // Each page numbers its lists from the same id: a list ending one isn't the next one's.
        let first = self.lists;
        each_para(&mut blocks, &mut |p| {
            if let Some(list) = &mut p.list {
                list.list = list.list.saturating_add(first);
                self.lists = self.lists.max(list.list.saturating_add(1));
            }
            // The picture is there, so its alt text stays as the book has it: none.
            for i in &mut p.inlines {
                if let Inline::Image(img) = i
                    && self.stand_ins.contains(&img.alt)
                {
                    img.alt.clear();
                }
            }
        });
        blocks
    }

    /// The style sheets `source`, page `k`, links to and holds, as one `style` element.
    fn style(&mut self, k: usize, source: &str) -> String {
        let mut css = String::new();
        let mut lexer = Lexer::with(source, options());
        while let Some(token) = lexer.next() {
            let Token::Start(tag) = token else { continue };
            match tag.name.as_str() {
                "body" => break,
                "style" if !tag.self_close => {
                    let own = lexer.raw_content("style");
                    if let Some(left) = self.css_left.checked_sub(own.len()) {
                        self.css_left = left;
                        css.push_str(own);
                    }
                }
                "link" if tag.attr("rel").is_some_and(|r| r.trim().eq_ignore_ascii_case("stylesheet")) => {
                    let Some(sheet) = tag.attr("href").and_then(|href| self.sheet(k, &href)) else { continue };
                    if let Some(left) = self.css_left.checked_sub(sheet.len()) {
                        self.css_left = left;
                        css.push_str(&sheet);
                    }
                }
                _ => {}
            }
            css.push('\n');
        }
        // A sheet can't end the element it is put in.
        format!("<style>{}</style>", css.replace("</", "< /"))
    }

    fn sheet(&mut self, k: usize, href: &str) -> Option<Arc<str>> {
        let path = craft_epub::resolve(craft_epub::dir_of(&self.pages.get(k)?.path), href);
        let read = || self.epub.borrow_mut().read(&path).ok().flatten().map(|b| craft_html::doc::decode(&b).to_string().into());
        self.sheets.entry(path.clone()).or_insert_with(read).clone()
    }

    /// Part of page `k` as markup the HTML reader takes: see the module's documentation.
    fn markup(&mut self, k: usize, source: &str, part: Range<usize>) -> Markup {
        let mut out = Markup::default();
        let whole = part.start == 0 && part.end == source.len();
        // Bookmarks go before the next text or picture, not between a table's or list's parts.
        let mut pending: Vec<String> = self.pages.get(k).filter(|_| whole).map(|p| p.name.clone()).into_iter().collect();
        let mut lifted = self.pages.get(k).filter(|_| whole).map(|p| p.notes.clone()).unwrap_or_default();
        lifted.sort_by_key(|r| r.start);
        let mut lifted = lifted.into_iter().peekable();
        let mut svg = 0usize;
        let mut lexer = Lexer::with(source, options());
        lexer.set_pos(part.start);
        loop {
            let from = lexer.pos();
            if from >= part.end {
                break;
            }
            if let Some(note) = lifted.next_if(|r| r.start <= from) {
                lexer.set_pos(note.end.max(from));
                continue;
            }
            let Some(token) = lexer.next() else { break };
            match token {
                Token::Text(_) if svg > 0 => {}
                Token::Text(t) => {
                    if !t.trim().is_empty() {
                        anchors(&mut pending, &mut out.html);
                    }
                    out.html.push_str(t);
                }
                Token::End(name) if name == "svg" => svg = svg.saturating_sub(1),
                Token::End(name) if svg == 0 => {
                    let _ = write!(out.html, "</{name}>");
                }
                Token::End(_) => {}
                Token::Start(tag) => {
                    if let Some(name) = tag.attr("id").or_else(|| tag.attr("name")).and_then(|id| self.pages.get(k)?.ids.get(&id).cloned()) {
                        pending.push(name);
                    }
                    match tag.name.as_str() {
                        // Already read by `style`.
                        "style" if !tag.self_close => drop(lexer.raw_content("style")),
                        "style" | "link" => {}
                        "svg" => svg += usize::from(!tag.self_close),
                        // How most books show their cover.
                        "image" if svg > 0 => {
                            if let Some(src) = tag.attr("xlink:href").or_else(|| tag.attr("href")) {
                                anchors(&mut pending, &mut out.html);
                                let alt = no_picture(&src);
                                self.stand_ins.insert(alt.clone());
                                let _ = write!(out.html, "<img src=\"{}\" alt=\"{}\">", craft_html::escape_dq(&src), craft_html::escape_dq(&alt));
                            }
                        }
                        _ if svg > 0 => {}
                        "a" => {
                            let target = tag.attr("href").and_then(|href| Some((self.target(k, &href)?, href)));
                            if is_reference(&tag)
                                && whole
                                && let Some(((page, Some(id)), _)) = &target
                                && let Some(note) = self.notes.remove(&(*page, id.clone()))
                            {
                                pending.extend(note.bookmark.clone());
                                anchors(&mut pending, &mut out.html);
                                let _ = write!(out.html, "<a id=\"{NOTE}{}\"></a>", out.notes.len());
                                // The reference's own mark goes: the note has its number.
                                let mut mark = String::new();
                                while !tag.self_close
                                    && let Some(token) = lexer.next()
                                {
                                    match token {
                                        Token::Text(t) => mark.push_str(t),
                                        Token::End(name) if name == "a" => break,
                                        _ => {}
                                    }
                                }
                                out.notes.push((note, mark));
                                continue;
                            }
                            let href = match &target {
                                Some(((page, id), _)) => self.pages.get(*page).map(|p| {
                                    let name = id.as_ref().and_then(|id| p.ids.get(id)).unwrap_or(&p.name);
                                    format!("#{name}")
                                }),
                                // A file that isn't one of the book's pages can't be followed from a document.
                                None => tag.attr("href").filter(|h| has_scheme(h)),
                            };
                            // Links lead to its bookmark, not to a name of its own.
                            start_tag(&tag, &["href", "id", "name"], href.map(|h| ("href", h)), &mut out.html);
                        }
                        "img" if tag.attr("alt").is_none_or(|alt| alt.trim().is_empty()) => {
                            anchors(&mut pending, &mut out.html);
                            let alt = tag.attr("src").map(|src| no_picture(&src));
                            self.stand_ins.extend(alt.clone());
                            start_tag(&tag, &["alt"], alt.map(|alt| ("alt", alt)), &mut out.html);
                        }
                        name => {
                            if matches!(name, "img" | "math") {
                                anchors(&mut pending, &mut out.html);
                            }
                            start_tag(&tag, &[], None, &mut out.html);
                        }
                    }
                }
            }
        }
        anchors(&mut pending, &mut out.html);
        out
    }
}

/// What the HTML reader leaves out is left out here too, or a reference in it would take its note along.
fn options() -> Options<'static> {
    Options { drop: &["script", "title", "noscript", "template", "textarea"], ..Options::default() }
}

/// Is one of `tag`'s `epub:type` or `role` values in `names`?
fn has_type(tag: &Tag<'_>, names: &[&str]) -> bool {
    ["epub:type", "role"].iter().filter_map(|a| tag.attr(a)).any(|v| v.split_ascii_whitespace().any(|t| names.contains(&t)))
}

/// Whether `tag` is a note's element and, if so, an endnote's.
fn note_kind(tag: &Tag<'_>) -> Option<bool> {
    let endnote = has_type(tag, &["endnote", "rearnote", "doc-endnote"]);
    (endnote || has_type(tag, &["footnote", "doc-footnote"])).then_some(endnote)
}

fn is_reference(tag: &Tag<'_>) -> bool {
    has_type(tag, &["noteref", "doc-noteref"])
}

/// `id` with its `%XX` escapes decoded; as written when that isn't text.
fn percent_decode(id: &str) -> String {
    let mut out = Vec::with_capacity(id.len());
    let mut rest = id.as_bytes();
    while let Some((&c, after)) = rest.split_first() {
        let byte = after
            .get(..2)
            .filter(|h| c == b'%' && h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(byte.unwrap_or(c));
        rest = after.get(if byte.is_some() { 2 } else { 0 }..).unwrap_or_default();
    }
    String::from_utf8(out).unwrap_or_else(|_| id.to_string())
}

/// Does `href` start with a scheme (`https:`, `mailto:`)?
fn has_scheme(href: &str) -> bool {
    href.split_once(':')
        .is_some_and(|(s, _)| s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)))
}

fn anchors(pending: &mut Vec<String>, html: &mut String) {
    for name in pending.drain(..) {
        let _ = write!(html, "<a id=\"{name}\"></a>");
    }
}

/// What stands for a picture without alt text that can't be shown.
fn no_picture(src: &str) -> String {
    let src = src.trim();
    if src.starts_with("data:") {
        return format!("{NO_PICTURE}it is part of the page]");
    }
    let name: String = percent_decode(src.rsplit('/').next().unwrap_or(src)).chars().take(80).collect();
    format!("{NO_PICTURE}“{name}”]")
}

/// `tag` in HTML syntax, without the attributes in `drop` and with `add`: an element XHTML closes in its start tag gets
/// an end tag.
fn start_tag(tag: &Tag<'_>, drop: &[&str], add: Option<(&str, String)>, html: &mut String) {
    let _ = write!(html, "<{}", tag.name);
    for (name, value) in &tag.attrs {
        if !drop.contains(name) {
            let _ = write!(html, " {name}=\"{}\"", craft_html::escape_dq(&unescape_attr(value)));
        }
    }
    if let Some((name, value)) = add {
        let _ = write!(html, " {name}=\"{}\"", craft_html::escape_dq(&value));
    }
    html.push('>');
    if tag.self_close && !VOID.contains(&tag.name.as_str()) {
        let _ = write!(html, "</{}>", tag.name);
    }
}

/// Drop the mark a note's text starts with, when it is the one its reference had (`mark`), as in
/// `1.` or `[1]`, or a sign (`*`), linked or raised. Another number, such as a line's, is text.
fn drop_mark(inlines: &mut Vec<Inline>, mark: &str) {
    let bare = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let Some(k) = inlines.iter().position(|i| matches!(i, Inline::Text(t, _) if !t.trim().is_empty())) else { return };
    let Some(Inline::Text(text, fmt)) = inlines.get(k) else { return };
    let own = bare(text);
    if (fmt.link.is_none() && !fmt.sup) || !(own.is_empty() || own == bare(mark)) {
        return;
    }
    inlines.remove(k);
    if let Some(Inline::Text(next, _)) = inlines.get_mut(k) {
        *next = next.trim_start_matches(['.', ')', ']', ':']).trim_start().to_string();
    }
}

/// Put each of `notes` where its bookmark ([`NOTE`]) is.
fn put_notes(blocks: &mut [FBlock], notes: &mut [Option<Inline>]) {
    each_para(blocks, &mut |p| {
        for i in &mut p.inlines {
            if let Inline::Anchor(name) = i
                && let Some(note) = name.strip_prefix(NOTE).and_then(|n| notes.get_mut(n.parse::<usize>().ok()?)?.take())
            {
                *i = note;
            }
        }
    });
}

fn each_para(blocks: &mut [FBlock], f: &mut dyn FnMut(&mut Para)) {
    for block in blocks {
        match block {
            FBlock::Para(p) => f(p),
            FBlock::Table(t) => t.rows.iter_mut().flatten().for_each(|c| each_para(&mut c.blocks, f)),
        }
    }
}

#[cfg(test)]
mod tests;
