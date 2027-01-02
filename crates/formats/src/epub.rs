//! EPUB 3 export (reflowable), packaged by `craft-epub`.
//!
//! The document's flow is split into one content document per chapter: a new one starts at each
//! top-level Heading 1 and at each page break, without the blank paragraphs before its text. Lists, tables, quotes, code and character
//! formatting are written by the HTML writer (`craft-html`) and its markup turned into XHTML
//! ([`xhtml`]). Body paragraphs and headings are written here, with the alignment, indents and
//! space their style gives them (a novel's first-line indents are usually its style's, which the
//! HTML writer leaves to the page's style sheet) as classes in the book's style sheet.
//!
//! Fonts, line spacing and the body's text size are the reader's to choose, so they are left out,
//! as is what belongs to a page: headers, footers, page numbers and column widths. Comments are
//! left out too. Footnotes and endnotes go to the end of their chapter, linked both ways, and a
//! text box's text follows the paragraph the box is anchored to.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use craft_epub::{Book, Metadata, Nav, NavItem, Resource};
use craft_flow::{FBlock, Flow, FlowOpts, Fmt, Img, Inline, Kind, Para, base64_decode};
use craft_html::doc::{esc, export_flow, inlines_html};
use craft_wordmodel::numbering::{Counters, Numbering};
use craft_wordmodel::para::InlineObject;
use craft_wordmodel::props::Align;
use craft_wordmodel::walk::each_para_mut;
use craft_wordmodel::{Block, Rgb, symbol_fonts};
use wordcraft_doc::Document;
use wordcraft_geom::picture;

use crate::to_shared;

/// The book's style sheet; the paragraphs' own classes follow it.
const STYLE: &str = "body { margin: 5%; }\n\
    p { margin: 0; }\n\
    h1, h2, h3, h4, h5, h6 { line-height: 1.2; margin: 1.2em 0 0.6em; break-after: avoid; }\n\
    img { max-width: 100%; height: auto; }\n\
    table { margin: 0.75em 0; }\n\
    blockquote { margin: 0.75em 2em; }\n\
    pre { white-space: pre-wrap; }\n\
    .notes { margin-top: 2em; font-size: 0.9em; }\n";

/// Memory one picture may take while it is decoded to be written as PNG.
const DECODE_BUDGET: u64 = 256 << 20;

/// Quality of a cropped JPEG, which is encoded again.
const JPEG_QUALITY: u8 = 92;

/// Text size (points) of a document that names none.
const DEFAULT_SIZE: f32 = 11.0;

/// Bytes of body text (some 20,000 words) from which a book of one chapter looks like a mistake.
const LONG: usize = 120_000;

const XHTML: &str = "application/xhtml+xml";

/// Write `doc` as an EPUB 3 package.
///
/// The package's modification date is the document's last save (`core.modified`), or else its
/// creation: this crate has no clock, so a caller with one stamps a document that has neither.
pub fn export(doc: &Document) -> Result<Vec<u8>, String> {
    let mut shared = to_shared(doc)?;
    let base = shared.styles.resolve_char(None, &Default::default()).size;
    let base = if base.is_finite() && base > 0.0 { base } else { DEFAULT_SIZE };
    apply_styles(&mut shared);
    crop_pictures(&mut shared);
    let mut flow = flow(&shared);

    let lang = shared.styles.default_chr.lang.as_deref().unwrap_or("en").replace('_', "-");
    let title = title(&flow);
    let chapters = chapters(std::mem::take(&mut flow.blocks));
    let mut writer = Writer { base, ..Writer::default() };
    for (k, blocks) in chapters.iter().enumerate() {
        writer.find_anchors(blocks, k);
    }
    let bodies: Vec<String> = chapters.into_iter().enumerate().map(|(k, blocks)| writer.chapter(blocks, k)).collect();

    let core = &shared.core;
    let mut style = STYLE.to_string();
    for (css, n) in &writer.classes {
        let _ = writeln!(style, ".p{n} {{ {css} }}");
    }
    let mut resources = vec![Resource::new("css", "style.css", "text/css", style.into_bytes())];
    let mut spine = Vec::new();
    for (k, body) in bodies.iter().enumerate() {
        // A chapter is named by its first heading in the navigation.
        let href = file_name(k);
        let name = writer.nav.iter().find(|n| n.href.split('#').next() == Some(href.as_str())).map_or(title.as_str(), |n| n.label.as_str());
        let head = "<link rel=\"stylesheet\" type=\"text/css\" href=\"style.css\"/>";
        let page = craft_epub::xhtml(&lang, name, head, "", body).into_bytes();
        let properties = if body.contains("<math ") { "mathml" } else { "" };
        let id = format!("chapter{}", k + 1);
        resources.push(Resource::new(id.clone(), href, XHTML, page).with_properties(properties));
        spine.push(id);
    }
    for (k, (path, media_type, data)) in writer.images.iter().enumerate() {
        resources.push(Resource::new(format!("img{}", k + 1), path.clone(), *media_type, data.as_slice()).stored());
    }

    let split = |s: &str, at: &[char]| -> Vec<String> { s.split(at).map(|x| valid_xml(x.trim())).filter(|x| !x.is_empty()).collect() };
    // The same document keeps its identifier from one export to the next: its title, author and
    // creation date stay. Without a creation date, its text tells it from other documents.
    let seed = if core.created.is_empty() { bodies.concat() } else { core.created.clone() };
    // The settings may ask for the author to be left out: of the identifier too, which a guessed
    // name could be checked against.
    let author = if shared.settings.remove_personal_info { "" } else { core.creator.as_str() };
    let book = Book {
        metadata: Metadata {
            identifier: craft_epub::urn_uuid(&format!("{title}\n{author}\n{seed}")),
            title,
            language: lang.clone(),
            creators: split(author, &[';']),
            subjects: split(&core.keywords, &[',', ';']),
            description: Some(valid_xml(&core.description)),
            modified: [&core.modified, &core.created]
                .into_iter()
                .find_map(|d| craft_epub::w3cdtf(d))
                .unwrap_or_else(|| "1970-01-01T00:00:00Z".into()),
            generator: Some("WordCraft".into()),
        },
        resources,
        spine,
        nav: Nav { heading: craft_epub::contents_title(&lang).into(), items: std::mem::take(&mut writer.nav), ..Nav::default() },
        // Older reading systems have no other table of contents.
        ncx: true,
        ..Book::default()
    };
    craft_epub::write(&book).map_err(|e| e.to_string())
}

/// The text as the book has it, lists numbered.
fn flow(shared: &craft_wordmodel::Document) -> Flow {
    let opts = FlowOpts { notes: true, boxes: true, lists: true, highlights: true, numbering: true, numbered_headings: true, ..Default::default() };
    let mut flow = craft_flow::from_doc_with(shared, opts);
    number_paragraphs(&mut flow.blocks, &shared.numbering, &mut Counters::default());
    flow
}

/// Whether `doc` is long and its book is one chapter all the same, as when the chapters' titles have a style of the
/// author's own that isn't a heading.
pub fn is_one_long_chapter(doc: &Document) -> bool {
    let text: usize = doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.text.len()).sum();
    if text < LONG {
        return false;
    }
    let Ok(mut shared) = to_shared(doc) else { return false };
    apply_styles(&mut shared);
    chapters(flow(&shared).blocks).len() == 1
}

fn file_name(chapter: usize) -> String {
    format!("chapter{}.xhtml", chapter + 1)
}

/// `s` without the characters XML 1.0 doesn't allow (§2.2).
fn valid_xml(s: &str) -> String {
    s.chars().filter(|c| matches!(c, '\t' | '\n' | '\r') || (*c >= ' ' && !matches!(c, '\u{FFFE}' | '\u{FFFF}'))).collect()
}

/// What the text says on one line, as a label, without the marks of its notes.
fn label(p: &Para) -> String {
    let note = |i: &Inline| matches!(i, Inline::Text(_, f) if f.link.as_deref().is_some_and(|l| l.starts_with("#fn")));
    let text = Para { inlines: p.inlines.iter().filter(|i| !note(i)).cloned().collect(), ..Para::default() }.text();
    valid_xml(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The document's title property, else its first Title or Heading 1.
fn title(flow: &Flow) -> String {
    let named = valid_xml(flow.meta.title.trim());
    if !named.is_empty() {
        return named;
    }
    let heading = |b: &FBlock| match b {
        FBlock::Para(p) if matches!(p.kind, Kind::Title | Kind::Heading(1)) => Some(label(p)).filter(|t| !t.is_empty()),
        _ => None,
    };
    flow.blocks.iter().find_map(heading).unwrap_or_else(|| "Untitled".into())
}

/// Put what paragraphs' styles give them on the paragraphs themselves, in notes, text boxes and
/// table cells too: a flow says only what a paragraph sets directly.
fn apply_styles(doc: &mut craft_wordmodel::Document) {
    let mut body = std::mem::take(&mut doc.body);
    let mut parts = std::mem::take(&mut doc.parts);
    for block in &mut body {
        // Only the body's own paragraphs start pages.
        let own = matches!(**block, Block::Para(_));
        each_para_mut(Arc::make_mut(block), 0, &mut |p| {
            if own {
                p.props.page_break_before = Some(doc.styles.resolve_para(&p.props).page_break_before);
            }
            apply_style(doc, p, true);
        });
    }
    for block in parts.values_mut().flat_map(|part| &mut part.blocks) {
        // The style sheet gives notes their text size.
        each_para_mut(Arc::make_mut(block), 0, &mut |p| apply_style(doc, p, false));
    }
    doc.body = body;
    doc.parts = parts;
}

fn apply_style(doc: &craft_wordmodel::Document, p: &mut craft_wordmodel::Paragraph, size: bool) {
    let kind = craft_flow::para_kind(doc, p).0;
    let r = doc.styles.resolve_para(&p.props);
    p.props.align = Some(r.align);
    if kind != Kind::Normal {
        // A heading, quote or code block has the book's style sheet.
        return;
    }
    p.props.indent_left = Some(r.indent_left);
    p.props.indent_right = Some(r.indent_right);
    p.props.indent_first = Some(r.indent_first);
    p.props.space_before = Some(r.space_before);
    p.props.space_after = Some(r.space_after);
    let style = p.props.style.clone();
    for run in &mut p.runs {
        let c = doc.styles.resolve_char(style.as_deref(), &run.props);
        run.props.bold = Some(c.bold);
        run.props.italic = Some(c.italic);
        if size {
            run.props.size = Some(c.size);
        }
    }
}

/// Cut each cropped picture's file down to what the document shows of it. A package's pictures can
/// be taken out of it, so what was cropped away mustn't be in one.
fn crop_pictures(doc: &mut craft_wordmodel::Document) {
    fn cropped(o: &InlineObject) -> bool {
        match o {
            InlineObject::Image { crop, .. } => sides(*crop) != [0.0; 4],
            InlineObject::Group { children, .. } => children.iter().any(|c| cropped(&c.obj)),
            _ => false,
        }
    }
    fn cut_in(o: &mut InlineObject, cut: &mut dyn FnMut(&mut String, [f32; 4])) {
        match o {
            InlineObject::Image { media, crop, .. } if sides(*crop) != [0.0; 4] => cut(media, sides(std::mem::take(crop))),
            InlineObject::Group { children, .. } => children.iter_mut().for_each(|c| cut_in(&mut c.obj, cut)),
            _ => {}
        }
    }
    let mut files = craft_wordmodel::Document::default();
    files.media = std::mem::take(&mut doc.media);
    let mut done: HashMap<(String, [u32; 4]), String> = HashMap::new();
    doc.objects_mut(&cropped, &mut |o| {
        cut_in(o, &mut |media, crop| {
            let key = (media.clone(), crop.map(f32::to_bits));
            *media = done
                .entry(key)
                .or_insert_with(|| {
                    // One that can't be cut is an empty file, so its alt text stands for it: never
                    // the whole picture.
                    let (data, ext) = files.media.get(media.as_str()).and_then(|m| cut_picture(m, crop)).unwrap_or_default();
                    files.add_media(data, ext)
                })
                .clone();
        });
    });
    doc.media = files.media;
}

/// The sides of a crop as the document is drawn with them: a negative one crops nothing.
fn sides(crop: [f32; 4]) -> [f32; 4] {
    crop.map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 })
}

/// The part of a picture `crop` leaves, encoded anew: a JPEG stays one, others become PNG.
fn cut_picture(data: &[u8], crop: [f32; 4]) -> Option<(Vec<u8>, &'static str)> {
    let whole = picture::decode(data, DECODE_BUDGET).ok()?;
    let [x, y, w, h] = craft_metafile::crop_window(crop);
    let span = |from: f64, part: f64, size: u32| {
        let at = ((from * f64::from(size)).round() as u32).min(size.saturating_sub(1));
        let end = (((from + part) * f64::from(size)).round() as u32).clamp(at + 1, size.max(at + 1));
        (at, end - at)
    };
    let ((x, w), (y, h)) = (span(x, w, whole.width()), span(y, h, whole.height()));
    let part = whole.crop_imm(x, y, w, h);
    if craft_flow::sniff_image(data) == Some("jpeg") {
        return picture::encode_jpeg(&part.to_rgb8(), w, h, JPEG_QUALITY).ok().map(|d| (d, "jpg"));
    }
    picture::encode_png(&part).ok().map(|d| (d, "png"))
}

/// Write each numbered heading's number into its text, as XHTML headings have none of their own,
/// and give each other list paragraph its own number to start from: a list that goes on in another
/// chapter, or after a paragraph that isn't in it, is a new `ol` there.
/// Table cells' paragraphs count in the document's order, as they do on the page.
fn number_paragraphs(blocks: &mut [FBlock], numbering: &Numbering, counters: &mut Counters) {
    for block in blocks {
        let p = match block {
            FBlock::Para(p) => p,
            FBlock::Table(table) => {
                // The HTML writer leaves out a cell that the one above it covers: one that continues a merge from a cell
                // in the same columns. Any other it writes, whatever the cell says.
                let mut above: Vec<(usize, u32)> = Vec::new();
                for row in &mut table.rows {
                    let mut at = 0usize;
                    let mut places = Vec::with_capacity(row.len());
                    for cell in row {
                        let place = (at, cell.colspan.clamp(1, 63));
                        at = at.saturating_add(place.1 as usize);
                        places.push(place);
                        if !cell.covered || cell.vmerge_restart || above.binary_search(&place).is_err() {
                            number_paragraphs(&mut cell.blocks, numbering, counters);
                        }
                    }
                    above = places;
                }
                continue;
            }
        };
        let Some(li) = &mut p.list else { continue };
        let Some((label, level)) = counters.next_label(numbering, li.num, li.level) else { continue };
        if !matches!(p.kind, Kind::Heading(_) | Kind::Title) {
            if let Some(n) = counters.values(numbering, li.num).and_then(|v| v.get(usize::from(li.level)).copied()) {
                li.start = n;
            }
            continue;
        }
        p.list = None;
        // A bullet may be a glyph of a symbol font.
        let label = level.chr.font.as_deref().map_or(label.clone(), |font| symbol_fonts::map_text(font, &label));
        if !label.is_empty() {
            p.inlines.insert(0, Inline::Text(format!("{label} "), Fmt::default()));
        }
    }
}

/// Whether a reader sees anything of `block`.
fn shows(block: &FBlock) -> bool {
    match block {
        FBlock::Table(_) => true,
        FBlock::Para(p) => {
            p.kind == Kind::Rule
                || p.inlines.iter().any(|i| match i {
                    Inline::Text(t, _) => !t.trim().is_empty(),
                    Inline::Anchor(_) | Inline::AnchorEnd(_) | Inline::FieldStart(_) | Inline::FieldEnd => false,
                    _ => true,
                })
        }
    }
}

/// The blocks of each content document (see the module's documentation), at least one. Blank
/// paragraphs at its start are left out, but for those a link leads to.
fn chapters(blocks: Vec<FBlock>) -> Vec<Vec<FBlock>> {
    let mut out: Vec<Vec<FBlock>> = Vec::new();
    let mut now: Vec<FBlock> = Vec::new();
    let mut visible = false;
    for block in blocks {
        if visible && matches!(&block, FBlock::Para(p) if p.page_break || matches!(p.kind, Kind::Heading(1))) {
            out.push(std::mem::take(&mut now));
            visible = false;
        }
        visible |= shows(&block);
        if visible || matches!(&block, FBlock::Para(p) if p.inlines.iter().any(|i| matches!(i, Inline::Anchor(_)))) {
            now.push(block);
        }
    }
    match out.last_mut() {
        // Only blank paragraphs follow the last page break.
        Some(last) if !visible => last.append(&mut now),
        _ => out.push(now),
    }
    out
}

/// A footnote or endnote of the chapter being written.
struct Note {
    n: usize,
    mark: String,
    blocks: Vec<FBlock>,
}

#[derive(Default)]
struct Writer {
    /// The document's text size, points: the reader's own size stands for it.
    base: f32,
    /// Bookmarks: the file and id each is written as (the first of a name).
    anchors: HashMap<String, (String, String)>,
    /// The bookmarks' ids written so far.
    written: HashSet<String>,
    /// Paragraph CSS and its class's number.
    classes: BTreeMap<String, usize>,
    nav: Vec<NavItem>,
    headings: usize,
    notes: Vec<Note>,
    note_count: usize,
    /// Path, media type and bytes.
    images: Vec<(String, &'static str, Arc<Vec<u8>>)>,
    /// Pictures already looked at, by their bytes: their path, `None` for one no reader shows.
    image_paths: HashMap<Arc<Vec<u8>>, Option<String>>,
}

impl Writer {
    /// Note where each bookmark in `blocks` goes, so that a link before it can name its file.
    fn find_anchors(&mut self, blocks: &[FBlock], chapter: usize) {
        for block in blocks {
            match block {
                FBlock::Para(p) => p.inlines.iter().for_each(|i| self.find_inline_anchors(i, chapter)),
                FBlock::Table(t) => t.rows.iter().flatten().for_each(|c| self.find_anchors(&c.blocks, chapter)),
            }
        }
    }

    fn find_inline_anchors(&mut self, inline: &Inline, chapter: usize) {
        match inline {
            Inline::Anchor(name) => {
                let id = format!("a{}", self.anchors.len() + 1);
                self.anchors.entry(name.clone()).or_insert_with(|| (file_name(chapter), id));
            }
            Inline::Note { blocks, .. } | Inline::Shape { blocks, .. } => self.find_anchors(blocks, chapter),
            Inline::Group { members, .. } => members.iter().for_each(|m| self.find_inline_anchors(&m.inline, chapter)),
            _ => {}
        }
    }

    /// The body of a content document, its notes at the end.
    fn chapter(&mut self, blocks: Vec<FBlock>, chapter: usize) -> String {
        let mut out = String::new();
        let blocks = self.prepare(blocks);
        self.write(blocks, chapter, true, &mut out);
        let notes = std::mem::take(&mut self.notes);
        if !notes.is_empty() {
            out.push_str("<section class=\"notes\">\n<hr/>\n");
            for Note { n, mark, mut blocks } in notes {
                let back = Inline::Text(mark, Fmt { link: Some(format!("#fnref{n}").into()), ..Fmt::default() });
                let gap = Inline::Text(" ".into(), Fmt::default());
                match blocks.first_mut() {
                    Some(FBlock::Para(p)) => drop(p.inlines.splice(0..0, [back, gap])),
                    _ => blocks.insert(0, FBlock::Para(Para { inlines: vec![back], ..Para::default() })),
                }
                let _ = writeln!(out, "<aside epub:type=\"footnote\" role=\"doc-footnote\" id=\"fn{n}\">");
                self.write(blocks, chapter, false, &mut out);
                out.push_str("</aside>\n");
            }
            out.push_str("</section>\n");
        }
        if out.is_empty() { "<p>&#160;</p>\n".into() } else { out }
    }

    /// Write prepared blocks; with `nav`, headings go into the navigation.
    fn write(&mut self, blocks: Vec<FBlock>, chapter: usize, nav: bool, out: &mut String) {
        let mut shared: Vec<FBlock> = Vec::new();
        for block in blocks {
            match block {
                FBlock::Para(p) if p.list.is_none() && p.item.is_none() && matches!(p.kind, Kind::Normal | Kind::Heading(_) | Kind::Title) => {
                    self.write_shared(std::mem::take(&mut shared), out);
                    self.para(&p, chapter, nav, out);
                }
                other => shared.push(other),
            }
        }
        self.write_shared(shared, out);
    }

    /// Blocks the HTML writer lays out.
    fn write_shared(&self, blocks: Vec<FBlock>, out: &mut String) {
        if blocks.is_empty() {
            return;
        }
        let page = export_flow(&Flow { blocks, ..Flow::default() }, "");
        let body = page.split_once("<body>\n").and_then(|(_, b)| b.rsplit_once("</body>")).map_or("", |(b, _)| b);
        out.push_str(&xhtml(body, self.base));
    }

    fn para(&mut self, p: &Para, chapter: usize, nav: bool, out: &mut String) {
        let level = match p.kind {
            Kind::Heading(n) => Some(n.clamp(1, 6)),
            Kind::Title => Some(1),
            _ => None,
        };
        let mut attrs = String::new();
        let label = label(p);
        if let Some(level) = level.filter(|l| nav && *l <= 3 && !label.is_empty()) {
            self.headings += 1;
            let id = format!("h{}", self.headings);
            let _ = write!(attrs, " id=\"{id}\"");
            self.nav.push(NavItem { href: format!("{}#{id}", file_name(chapter)), label, level });
        }
        let css = self.css(p, level.is_some());
        if !css.is_empty() {
            let next = self.classes.len() + 1;
            let _ = write!(attrs, " class=\"p{}\"", self.classes.entry(css).or_insert(next));
        }
        if p.rtl {
            attrs.push_str(" dir=\"rtl\"");
        }
        let body = xhtml(&inlines_html(&p.inlines), self.base);
        let tag = level.map_or("p".to_string(), |n| format!("h{n}"));
        let _ = writeln!(out, "<{tag}{attrs}>{}</{tag}>", if body.is_empty() { "&#160;" } else { &body });
    }

    /// A paragraph's alignment and, but for a heading, its indents and space, in ems so that they
    /// follow the reader's text size.
    fn css(&self, p: &Para, heading: bool) -> String {
        let mut css: Vec<String> = Vec::new();
        match p.align {
            Some(Align::Center) => css.push("text-align: center;".into()),
            Some(Align::Right) => css.push("text-align: right;".into()),
            Some(Align::Justify | Align::Distribute) => css.push("text-align: justify;".into()),
            Some(Align::Left) | None => {}
        }
        if !heading {
            let s = &p.spacing;
            // A wide page's indents would leave a phone no room for text.
            let lengths = [
                ("text-indent", s.first, -8.0, 8.0),
                ("margin-top", s.before, 0.0, 12.0),
                ("margin-right", s.right, 0.0, 8.0),
                ("margin-bottom", s.after, 0.0, 12.0),
                ("margin-left", s.left, 0.0, 8.0),
            ];
            for (name, pt, min, max) in lengths {
                let em = pt.filter(|v| v.is_finite()).map_or(0.0, |v| (v / self.base).clamp(min, max));
                if em.abs() >= 0.005 {
                    css.push(format!("{name}: {}em;", number(em)));
                }
            }
        }
        css.join(" ")
    }

    /// `blocks` with what only this format does: links that name the chapter's file, notes and
    /// text boxes taken out of the line, pictures by their path in the package.
    fn prepare(&mut self, blocks: Vec<FBlock>) -> Vec<FBlock> {
        let mut out = Vec::with_capacity(blocks.len());
        for block in blocks {
            match block {
                FBlock::Para(mut p) => {
                    let heading = matches!(p.kind, Kind::Heading(_) | Kind::Title);
                    let mut boxes = Vec::new();
                    let mut inlines = Vec::with_capacity(p.inlines.len());
                    for i in std::mem::take(&mut p.inlines) {
                        self.inline(i, heading, &mut inlines, &mut boxes);
                    }
                    p.inlines = inlines;
                    // A box anchored in a list item stays in the item, so the list goes on after it.
                    let item = p.list.map(|l| l.level).or(p.item);
                    out.push(FBlock::Para(p));
                    out.extend(self.prepare(boxes).into_iter().map(|b| match b {
                        FBlock::Para(b) if b.list.is_none() => FBlock::Para(Para { item, ..b }),
                        b => b,
                    }));
                }
                FBlock::Table(mut t) => {
                    // The columns share the reader's page, whatever the document's page gave them.
                    t.widths.clear();
                    for cell in t.rows.iter_mut().flatten() {
                        cell.width = None;
                        cell.blocks = self.prepare(std::mem::take(&mut cell.blocks));
                    }
                    out.push(FBlock::Table(t));
                }
            }
        }
        out
    }

    fn inline(&mut self, inline: Inline, heading: bool, out: &mut Vec<Inline>, boxes: &mut Vec<FBlock>) {
        match inline {
            Inline::Text(t, f) => out.push(Inline::Text(t, self.fmt(f, heading))),
            Inline::Ruby { base, ruby, fmt } => out.push(Inline::Ruby { base, ruby, fmt: self.fmt(fmt, heading) }),
            Inline::Control { text, fmt, .. } => out.push(Inline::Text(text, self.fmt(fmt, heading))),
            Inline::Anchor(name) => {
                // Written once: an id is unique in its file.
                if let Some((_, id)) = self.anchors.get(&name)
                    && self.written.insert(id.clone())
                {
                    out.push(Inline::Anchor(id.clone()));
                }
            }
            Inline::Note { custom, blocks, .. } => {
                self.note_count += 1;
                let n = self.note_count;
                let mark = if custom.is_empty() { n.to_string() } else { custom };
                out.push(Inline::Anchor(format!("fnref{n}")));
                out.push(Inline::Text(mark.clone(), Fmt { sup: true, link: Some(format!("#fn{n}").into()), ..Fmt::default() }));
                let blocks = self.prepare(blocks);
                self.notes.push(Note { n, mark, blocks });
            }
            Inline::Image(img) => match self.image(&img) {
                // The HTML writer puts a picture's bytes in the page; it is given the picture's
                // path for them, which `xhtml` turns into the link to it.
                Some(path) => out.push(Inline::Image(Img { data: Arc::new(path.into_bytes()), ..img })),
                None => alt_text(&img.alt, out),
            },
            Inline::Figure(alt) => alt_text(&alt, out),
            Inline::Chart(chart) => alt_text(&chart.alt, out),
            Inline::Shape { blocks, .. } => boxes.extend(blocks),
            Inline::Group { members, .. } => members.into_iter().for_each(|m| self.inline(m.inline, heading, out, boxes)),
            other => out.push(other),
        }
    }

    /// Character formatting without what the reader chooses.
    fn fmt(&self, mut f: Fmt, heading: bool) -> Fmt {
        f.font = None;
        f.size = f.size.filter(|s| !heading && s.is_finite() && *s > 0.0 && (*s - self.base).abs() > 0.01);
        f.link = f.link.and_then(|l| self.link(&l));
        // Black text and white paper stated outright would stay so on a reader's dark page.
        f.color = f.color.filter(|c| *c != Rgb::BLACK && f.link.is_none());
        f.background = f.background.filter(|c| *c != Rgb::WHITE);
        f
    }

    /// Where a link goes in the book: a bookmark's file and id, or a web or mail address. Others
    /// (a file beside the document, a bookmark that isn't there) lead nowhere from a package.
    fn link(&self, target: &str) -> Option<Arc<str>> {
        if let Some(name) = target.strip_prefix('#') {
            return self.anchors.get(name).map(|(file, id)| format!("{file}#{id}").into());
        }
        let lower = target.trim().to_ascii_lowercase();
        let web = ["http://", "https://", "mailto:"].iter().any(|s| lower.starts_with(s));
        web.then(|| target.trim().replace(' ', "%20").into())
    }

    /// The path `img` has in the package, added once. EPUB's own picture formats are kept as they
    /// are, others become PNG; `None` for one WordCraft doesn't decode. That includes SVG, which it
    /// doesn't draw either: a file with scripts or links to other sites never gets into a book.
    fn image(&mut self, img: &Img) -> Option<String> {
        if let Some(path) = self.image_paths.get(&img.data) {
            return path.clone();
        }
        // Decoded even when its file is kept: a header alone doesn't tell that a picture shows.
        let packed = picture::decode(&img.data, DECODE_BUDGET).ok().and_then(|decoded| {
            Some(match craft_flow::sniff_image(&img.data) {
                Some("png") => ("png", "image/png", img.data.clone()),
                Some("jpeg") => ("jpg", "image/jpeg", img.data.clone()),
                Some("gif") => ("gif", "image/gif", img.data.clone()),
                // WebP is a core type only since EPUB 3.3.
                _ => ("png", "image/png", Arc::new(picture::encode_png(&decoded).ok()?)),
            })
        });
        let path = packed.map(|(ext, media_type, data)| {
            let path = format!("images/img{}.{ext}", self.images.len() + 1);
            self.images.push((path.clone(), media_type, data));
            path
        });
        self.image_paths.insert(img.data.clone(), path.clone());
        path
    }
}

/// A picture or chart that can't be shown, as its alt text.
fn alt_text(alt: &str, out: &mut Vec<Inline>) {
    if !alt.trim().is_empty() {
        out.push(Inline::Text(format!("[{}]", alt.trim()), Fmt { italic: true, ..Fmt::default() }));
    }
}

fn number(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The HTML writer's markup as XHTML: elements without content closed, the one named entity it
/// writes as a number, pictures by the path given for their bytes ([`Writer::inline`]), note
/// references marked as such, and text sizes relative to `base`, the document's. The writer
/// escapes `<`, `>` and `"` in text and attribute values, so a `<` starts a tag and the next `>`
/// ends it.
fn xhtml(html: &str, base: f32) -> String {
    let mut out = String::with_capacity(html.len() + html.len() / 16);
    let mut rest = html;
    while let Some((text, tail)) = rest.split_once('<') {
        out.push_str(text);
        let (tag, after) = tail.split_once('>').unwrap_or((tail, ""));
        rest = after;
        out.push('<');
        match tag.split(' ').next().unwrap_or("") {
            "img" => out.push_str(&image_tag(tag)),
            "a" if tag.starts_with("a href=\"#fn") && !tag.starts_with("a href=\"#fnref") => {
                let _ = write!(out, "{tag} epub:type=\"noteref\" role=\"doc-noteref\"");
            }
            _ => out.push_str(&relative_size(tag, base)),
        }
        out.push_str(if matches!(tag.split(' ').next(), Some("br" | "hr" | "img")) { "/>" } else { ">" });
    }
    out.push_str(rest);
    valid_xml(&out.replace("&nbsp;", "&#160;"))
}

/// An `img` tag with the path its `data:` address holds as its address.
fn image_tag(tag: &str) -> String {
    let path = |data: &str| base64_decode(data).and_then(|b| String::from_utf8(b).ok()).map(|p| esc(&p));
    let parts = tag.split_once("src=\"data:").and_then(|(before, src)| {
        let (src, after) = src.split_once('"')?;
        let (_, data) = src.split_once(";base64,")?;
        Some(format!("{before}src=\"{}\"{after}", path(data)?))
    });
    parts.unwrap_or_else(|| tag.to_string())
}

/// `tag` with its `font-size` in points as a multiple of the reader's text size.
fn relative_size(tag: &str, base: f32) -> std::borrow::Cow<'_, str> {
    // The writer states a size only in a `style`, whose value, as any, has no quotation marks.
    let sized = tag.split_once(" style=\"").and_then(|(name, style)| {
        let (style, rest) = style.split_once('"')?;
        let (before, size) = style.split_once("font-size:")?;
        let (pt, after) = size.split_once("pt")?;
        let pt: f32 = pt.parse().ok()?;
        Some(format!("{name} style=\"{before}font-size:{}rem{after}\"{rest}", number((pt / base).clamp(0.5, 6.0))))
    });
    sized.map_or(tag.into(), Into::into)
}

#[cfg(test)]
mod tests;
