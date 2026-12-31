use std::sync::Arc;

use wordcraft_doc::para::InlineObject;
use wordcraft_doc::picfx::PicFx;
use wordcraft_doc::props::NumRef;
use wordcraft_doc::{Block, CharProps, Document, ListKind, Paragraph, Table, Watermark, para_block};
use wordcraft_layout::display::{DeleteMark, MarkupOptions};

use crate::*;
use wordcraft_layout::LayoutOptions;
use wordcraft_layout::display::DisplayOptions;

/// Verify preset lines and connectors emit the requested PDF line-cap operator.
#[test]
fn shape_line_caps_reach_pdf_content() {
    use wordcraft_doc::{
        connector::{LineCap as ShapeCap, ShapeExtra},
        para::{Anchor, Float, ShapeKind, Wrap},
    };
    for kind in [ShapeKind::Line, ShapeKind::StraightConnector] {
        for (cap, operator) in [(ShapeCap::Flat, None), (ShapeCap::Round, Some("1 J")), (ShapeCap::Square, Some("2 J"))] {
            let shape = InlineObject::Shape {
                kind,
                w: 40.0,
                h: 0.0,
                fill: None,
                stroke: Some(wordcraft_doc::props::Rgb::BLACK),
                stroke_width: 10.0,
                float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 100.0, y: 100.0, ..Default::default() },
                story: None,
                freeform: None,
                effects: Default::default(),
                extra: ShapeExtra { cap, ..Default::default() },
            };
            let mut p = Paragraph::new();
            p.insert_object(0, shape, &Default::default()).unwrap();
            let mut d = Document::new();
            d.body = vec![para_block(p)];
            let bytes = export(&d, &PdfOptions { compress: false, ..Default::default() }).unwrap();
            let raw = String::from_utf8_lossy(&bytes);
            // Content operators can share a line: PDF separates them by whitespace.
            let tokens: Vec<_> = raw.split_ascii_whitespace().collect();
            let has_operator = |op: &str| {
                let expected: Vec<_> = op.split_ascii_whitespace().collect();
                tokens.windows(2).any(|pair| pair == expected.as_slice())
            };
            if let Some(op) = operator {
                assert!(has_operator(op), "{kind:?} {cap:?}: missing PDF cap operator {op}");
            } else {
                assert!(!has_operator("1 J") && !has_operator("2 J"), "flat cap must remain butt");
            }
        }
    }
}

fn png() -> Vec<u8> {
    let img = image::RgbaImage::from_fn(16, 8, |x, y| image::Rgba([(x * 15) as u8, (y * 30) as u8, 200, 255]));

    wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img.clone()), image::ImageFormat::Png).unwrap()
}

/// Headings, a bold run, a hyperlink, an internal link, a list, a table and a picture.
fn sample() -> Document {
    let mut d = Document::new();
    d.core.title = "PDF Sample".into();
    d.core.creator = "Ada Writer".into();
    d.core.subject = "Testing".into();
    d.core.keywords = "pdf, export".into();
    d.core.created = "2024-05-06T07:08:09Z".into();
    let mut b = Vec::new();
    let mut h1 = Paragraph::with_text("Introduction", CharProps::default()).styled("Heading1");
    let n = h1.len();
    h1.insert_object(n, InlineObject::BookmarkStart { name: "intro".into() }, &CharProps::default()).unwrap();
    b.push(para_block(h1));
    let mut p = Paragraph::with_text("Hello WordCraft, ", CharProps::default());
    let n = p.len();
    p.insert_text(n, "bold words", &CharProps { bold: Some(true), ..Default::default() }).unwrap();
    let n = p.len();
    p.insert_text(n, " and a website", &CharProps { link: Some("https://example.com/".into()), ..Default::default() }).unwrap();
    let n = p.len();
    p.insert_text(n, " back to top", &CharProps { link: Some("#intro".into()), italic: Some(true), ..Default::default() }).unwrap();
    b.push(para_block(p));
    b.push(para_block(Paragraph::with_text("Details", CharProps::default()).styled("Heading2")));
    let list = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    for t in ["alpha item", "beta item"] {
        let mut q = Paragraph::with_text(t, CharProps::default()).styled("ListParagraph");
        q.props.numbering = Some(NumRef { num: list, level: 0 });
        b.push(para_block(q));
    }
    let mut t = Table::new(2, 2, 400.0);
    for (r, c, s) in [(0, 0, "Cell00"), (0, 1, "Cell01"), (1, 0, "Cell10"), (1, 1, "Cell11")] {
        t.rows[r].cells[c].blocks = vec![para_block(Paragraph::with_text(s, CharProps::default()))];
    }
    b.push(Arc::new(Block::Table(t)));
    let key = d.add_media(png(), "png");
    let mut ip = Paragraph::with_text("Figure: ", CharProps::default());
    let n = ip.len();
    ip.insert_object(
        n,
        InlineObject::Image {
            media: key,
            w: 80.0,
            h: 40.0,
            alt: "gradient".into(),
            float: Default::default(),
            crop: [0.1, 0.0, 0.0, 0.0],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    b.push(para_block(ip));
    let mut big = Paragraph::with_text("Second page", CharProps::default()).styled("Heading1");
    big.props.page_break_before = Some(true);
    b.push(para_block(big));
    b.push(para_block(Paragraph::with_text(
        "Dotted and wavy",
        CharProps { underline: Some(wordcraft_doc::props::Underline::Wave), ..Default::default() },
    )));
    d.body = b;
    d.settings.watermark = Some(Watermark::default());
    d.settings.page_color = Some(Rgb(0xFF, 0xFE, 0xF0));
    d
}

/// Extraction mode for reading text back from exported PDF pages in tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextExtractionMode {
    /// Full extraction respecting `/ActualText` marked-content sequences.
    Full,
    /// Raw ToUnicode CMap extraction ignoring `/ActualText` replacements.
    RawToUnicode,
    /// Glyphs inside an artifact marked-content sequence.
    Artifacts,
    /// Glyphs inside a marked-content sequence associated with the structure tree.
    Tagged,
}

/// Text of every page through hayro's interpreter (glyph → Unicode via ToUnicode / ActualText).
fn extract_text(bytes: &[u8]) -> Vec<String> {
    extract_text_mode(bytes, TextExtractionMode::Full)
}

/// Raw ToUnicode text of every page through hayro's interpreter, ignoring `/ActualText` spans.
fn extract_raw_tounicode_text(bytes: &[u8]) -> Vec<String> {
    extract_text_mode(bytes, TextExtractionMode::RawToUnicode)
}

/// Extracts text from PDF bytes under the given extraction mode.
fn extract_text_mode(bytes: &[u8], mode: TextExtractionMode) -> Vec<String> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    struct MarkedText {
        actual: Option<String>,
        artifact: bool,
        tagged: bool,
    }

    struct Ex {
        text: String,
        actual: Vec<Option<String>>,
        begun: usize,
        open: Vec<MarkedText>,
        mode: TextExtractionMode,
    }
    impl Device<'_> for Ex {
        /// Ignores soft mask state changes during text extraction.
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        /// Ignores blend mode updates during text extraction.
        fn set_blend_mode(&mut self, _: BlendMode) {}
        /// Ignores vector path drawing during text extraction.
        fn draw_path(&mut self, _: &kurbo::BezPath, _: kurbo::Affine, _: &Paint<'_>, _: &PathDrawMode) {}
        /// Ignores clip path additions during text extraction.
        fn push_clip_path(&mut self, _: &ClipPath) {}
        /// Ignores transparency group entry during text extraction.
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        /// Tracks opening of marked-content sequences for `/ActualText` resolution in full extraction mode.
        fn begin_marked_content(&mut self, tag: &[u8], mcid: Option<i32>) {
            self.open.push(MarkedText {
                actual: self.actual.get(self.begun).cloned().flatten(),
                artifact: tag == b"Artifact",
                tagged: mcid.is_some(),
            });
            self.begun += 1;
        }
        /// Closes marked-content sequences when exiting `/ActualText` scope.
        fn end_marked_content(&mut self) {
            self.open.pop();
        }
        /// Consumes `/ActualText` if an active span is open, or appends the glyph's Unicode mapping.
        fn draw_glyph(&mut self, g: &Glyph<'_>, _: kurbo::Affine, _: kurbo::Affine, _: &Paint<'_>, mode: &GlyphDrawMode) {
            if matches!(mode, GlyphDrawMode::Stroke(_)) {
                return;
            }
            let artifact = self.open.iter().any(|item| item.artifact);
            if (self.mode == TextExtractionMode::Artifacts && !artifact)
                || (self.mode == TextExtractionMode::Tagged && (artifact || !self.open.iter().any(|item| item.tagged)))
            {
                return;
            }
            if let Some(slot) = self.open.iter_mut().find_map(|item| item.actual.as_mut()) {
                if !slot.is_empty() {
                    self.text.push_str(&std::mem::take(slot));
                }
                return;
            }
            match g.as_unicode() {
                Some(hayro_cmap::BfString::Char(c)) => self.text.push(c),
                Some(hayro_cmap::BfString::String(s)) => self.text.push_str(&s),
                None => {
                    if self.mode != TextExtractionMode::RawToUnicode {
                        self.text.push('\u{FFFD}');
                    }
                }
            }
        }
        /// Ignores embedded image rendering during text extraction.
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        /// Ignores clip path popping during text extraction.
        fn pop_clip_path(&mut self) {}
        /// Ignores transparency group exit during text extraction.
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    pdf.pages()
        .iter()
        .map(|page| {
            let mut ctx =
                Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
            let actual = if mode == TextExtractionMode::RawToUnicode { Vec::new() } else { actual_texts(page) };
            let mut ex = Ex { text: String::new(), actual, begun: 0, open: Vec::new(), mode };
            interpret_page(page, &mut ctx, &mut ex);
            ex.text
        })
        .collect()
}

/// Extract text runs with their RGB fill colour from `bytes`.
fn extract_colored_text(bytes: &[u8]) -> Vec<(String, [u8; 3])> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    /// A testing device that records extracted text runs along with their RGB fill colour.
    struct Ex(Vec<(String, [u8; 3])>);
    impl Device<'_> for Ex {
        /// Ignore soft masks during text extraction.
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        /// Ignore blend modes during text extraction.
        fn set_blend_mode(&mut self, _: BlendMode) {}
        /// Ignore paths during text extraction.
        fn draw_path(&mut self, _: &kurbo::BezPath, _: kurbo::Affine, _: &Paint<'_>, _: &PathDrawMode) {}
        /// Ignore clip paths during text extraction.
        fn push_clip_path(&mut self, _: &ClipPath) {}
        /// Ignore transparency groups during text extraction.
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        /// Records glyph text with its non-stroking RGB color, merging adjacent glyphs of identical color.
        fn draw_glyph(&mut self, g: &Glyph<'_>, _: kurbo::Affine, _: kurbo::Affine, paint: &Paint<'_>, mode: &GlyphDrawMode) {
            if matches!(mode, GlyphDrawMode::Stroke(_)) {
                return;
            }
            let Paint::Color(color) = paint else { return };
            let rgba = color.to_rgba().to_rgba8();
            let rgb = [rgba[0], rgba[1], rgba[2]];
            let ch = match g.as_unicode() {
                Some(hayro_cmap::BfString::Char(c)) => c.to_string(),
                Some(hayro_cmap::BfString::String(s)) => s.to_string(),
                None => "\u{FFFD}".to_string(),
            };
            if let Some((last_text, last_rgb)) = self.0.last_mut()
                && *last_rgb == rgb
            {
                last_text.push_str(&ch);
                return;
            }
            self.0.push((ch, rgb));
        }
        /// Ignore images during text extraction.
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        /// Ignore clip path pop during text extraction.
        fn pop_clip_path(&mut self) {}
        /// Ignore transparency group pop during text extraction.
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut ex = Ex(Vec::new());
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut ex);
    }
    ex.0
}

/// Collapses repeated whitespace runs into single space characters for string assertions.
fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn exports_pages_text_and_structure() {
    let d = sample();
    let lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    assert!(lay.pages.len() >= 2);
    let bytes = export(&d, &PdfOptions::default()).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    let pdf = hayro_syntax::Pdf::new(bytes.clone()).expect("parse");
    assert_eq!(pdf.pages().len(), lay.pages.len());
    let text = extract_text(&bytes);
    let all = squash(&text.concat());
    for w in [
        "Introduction",
        "Hello WordCraft,",
        "bold words",
        "website",
        "Details",
        "alpha item",
        "beta item",
        "Cell00",
        "Cell11",
        "Second page",
        "DRAFT",
    ] {
        assert!(all.contains(w), "{w:?} missing from {all:?}");
    }
    assert!(squash(&text[0]).contains("Hello WordCraft, bold words and a website back to top"), "{:?}", text[0]);

    let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, ..Default::default() }).unwrap()).into_owned();
    assert!(raw.contains("/FontFile2") || raw.contains("/FontFile3"), "embedded fonts");
    assert!(raw.contains("/ToUnicode"));
    assert!(raw.contains("/URI (https://example.com/)") || raw.contains("/URI(https://example.com/)"), "URL link");
    assert!(raw.contains("/Subtype /Link") || raw.contains("/Subtype/Link"));
    assert!(raw.contains("/Outlines"), "outline");
    assert!(raw.contains("Introduction"));
    assert!(raw.contains("/StructTreeRoot"), "tagged");
    assert!(raw.contains("/Image"), "picture");
    assert!(raw.contains("PDF Sample"), "title");
    assert!(raw.contains("Ada Writer"), "author");
    assert!(raw.contains("D:20240506070809"), "creation date");
}

#[test]
fn page_selection_and_errors() {
    let d = sample();
    let one = export(&d, &PdfOptions { pages: Some(vec![1]), tagged: false, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(one.clone()).unwrap();
    assert_eq!(pdf.pages().len(), 1);
    assert!(squash(&extract_text(&one)[0]).contains("Second page"));
    assert_eq!(export(&d, &PdfOptions { pages: Some(vec![99]), ..Default::default() }), Err(PdfError::BadPage(100)));
    assert_eq!(export(&d, &PdfOptions { pages: Some(vec![]), ..Default::default() }), Err(PdfError::NoPages));
}

#[test]
fn hostile_documents_export() {
    let mut d = Document::from_text("x");
    d.last_section.page_w = f32::NAN;
    d.last_section.page_h = 1e9;
    d.media.insert("bad.png".into(), Arc::new(b"not an image".to_vec()));
    let mut p = Paragraph::with_text("pic ", CharProps::default());
    p.insert_object(
        4,
        InlineObject::Image {
            media: "bad.png".into(),
            w: f32::INFINITY,
            h: -3.0,
            alt: String::new(),
            float: Default::default(),
            crop: [f32::NAN; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    p.insert_object(
        0,
        InlineObject::Image {
            media: "missing".into(),
            w: 10.0,
            h: 10.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    d.body.push(para_block(p));
    let mut q =
        Paragraph::with_text("Unknown font 😀 עברית", CharProps { font: Some("No Such Font".into()), size: Some(2000.0), ..Default::default() });
    q.props.style = Some("Heading9".into());
    d.body.push(para_block(q));
    d.settings.watermark = Some(Watermark { text: "   ".into(), ..Default::default() });
    let _ = export(&d, &PdfOptions::default());
    d.settings.watermark = Some(Watermark { text: "😀".repeat(500), font: "Nope".into(), diagonal: false, ..Default::default() });
    let _ = export(&d, &PdfOptions { tagged: false, ..Default::default() });
    assert!(export(&Document::new(), &PdfOptions::default()).unwrap().starts_with(b"%PDF"));
}

#[test]
fn tracked_deletions_are_left_out_without_markup() {
    use wordcraft_doc::{Revision, RevisionKind};
    let mut d = Document::new();
    d.revisions.push(Revision { kind: RevisionKind::Delete, author: "Ada".into(), date: String::new(), move_name: None, date_utc: None });
    d.revisions.push(Revision { kind: RevisionKind::Insert, author: "Ada".into(), date: String::new(), move_name: None, date_utc: None });
    let mut p = Paragraph::with_text("Keep ", CharProps::default());
    let n = p.len();
    p.insert_text(n, "DELETEDTEXT ", &CharProps { del: Some(0), ..Default::default() }).unwrap();
    let n = p.len();
    p.insert_text(n, "INSERTED", &CharProps { ins: Some(1), ..Default::default() }).unwrap();
    d.body = vec![para_block(p)];
    // The default export shows the final text, as Word's "No Markup" does.
    let text = squash(&extract_text(&export(&d, &PdfOptions::default()).unwrap()).concat());
    assert_eq!(text, "Keep INSERTED");
    // With markup the deletion is still there (struck through).
    let text = squash(&extract_text(&export(&d, &PdfOptions { include_markup: true, ..Default::default() }).unwrap()).concat());
    assert_eq!(text, "Keep DELETEDTEXT INSERTED");
}

/// #5232: the Track Changes Options colours (blue insertions, red deletions) reach the PDF instead
/// of every revision taking its author's colour.
#[test]
fn markup_takes_the_track_changes_option_colours() {
    use wordcraft_doc::props::Rgb;
    use wordcraft_doc::{Revision, RevisionKind};
    let mut d = Document::new();
    d.revisions.push(Revision { kind: RevisionKind::Delete, author: "Ada".into(), date: String::new(), move_name: None, date_utc: None });
    d.revisions.push(Revision { kind: RevisionKind::Insert, author: "Ada".into(), date: String::new(), move_name: None, date_utc: None });
    let mut p = Paragraph::with_text("Keep ", CharProps::default());
    let n = p.len();
    p.insert_text(n, "Kansas ", &CharProps { del: Some(0), ..Default::default() }).unwrap();
    let n = p.len();
    p.insert_text(n, "Missouri", &CharProps { ins: Some(1), ..Default::default() }).unwrap();
    d.body = vec![para_block(p)];

    // By author: both revisions take Ada's colour (#B01E8F = [176, 30, 143]), no pure blue or red.
    let by_author_bytes = export(&d, &PdfOptions { include_markup: true, compress: false, ..Default::default() }).unwrap();
    let by_author_runs = extract_colored_text(&by_author_bytes);
    let kansas_author = by_author_runs.iter().find(|(s, _)| s.contains("Kansas")).map(|(_, c)| *c).expect("Kansas present");
    let missouri_author = by_author_runs.iter().find(|(s, _)| s.contains("Missouri")).map(|(_, c)| *c).expect("Missouri present");
    assert_eq!(kansas_author, missouri_author, "by-author colours must match for the same author");
    assert_ne!(kansas_author, [255, 0, 0], "by-author is not red");
    assert_ne!(missouri_author, [0, 0, 255], "by-author is not blue");

    // With explicit Track Changes colours: insertions are blue, deletions are red.
    let blue = Rgb(0, 0, 255);
    let red = Rgb(255, 0, 0);
    let coloured_opts = PdfOptions {
        include_markup: true,
        compress: false,
        revisions: MarkupOptions { insert_color: Some(blue), delete_color: Some(red), ..Default::default() },
        ..Default::default()
    };
    let coloured_bytes = export(&d, &coloured_opts).unwrap();
    let coloured_runs = extract_colored_text(&coloured_bytes);
    let kansas_color = coloured_runs.iter().find(|(s, _)| s.contains("Kansas")).map(|(_, c)| *c).expect("Kansas present");
    let missouri_color = coloured_runs.iter().find(|(s, _)| s.contains("Missouri")).map(|(_, c)| *c).expect("Missouri present");
    assert_eq!(kansas_color, [255, 0, 0], "deleted Kansas must be red");
    assert_eq!(missouri_color, [0, 0, 255], "inserted Missouri must be blue");

    // Also assert the PDF content stream has the corresponding color operators preceding each run.
    let raw = String::from_utf8_lossy(&coloured_bytes);
    let tokens: Vec<_> = raw.split_ascii_whitespace().collect();
    let has = |op: &str| {
        let want: Vec<_> = op.split_ascii_whitespace().collect();
        tokens.windows(want.len()).any(|w| w == want.as_slice())
    };
    assert!(has("1 0 0 rg"), "raw PDF stream contains red non-stroking operator");
    assert!(has("0 0 1 rg"), "raw PDF stream contains blue non-stroking operator");
}

/// #5232: deletions marked Hidden in Track Changes Options take no space and are omitted from
/// the exported PDF with markup.
#[test]
fn hidden_deletions_stay_out_of_markup_pdf() {
    use wordcraft_doc::{Revision, RevisionKind};
    let mut d = Document::new();
    d.revisions.push(Revision { kind: RevisionKind::Delete, author: "Ada".into(), date: String::new(), move_name: None, date_utc: None });
    d.revisions.push(Revision { kind: RevisionKind::Insert, author: "Ada".into(), date: String::new(), move_name: None, date_utc: None });
    let mut p = Paragraph::with_text("Keep ", CharProps::default());
    let n = p.len();
    p.insert_text(n, "Kansas ", &CharProps { del: Some(0), ..Default::default() }).unwrap();
    let n = p.len();
    p.insert_text(n, "Missouri", &CharProps { ins: Some(1), ..Default::default() }).unwrap();
    d.body = vec![para_block(p)];

    // Strikethrough: deleted Kansas is included in markup PDF.
    let strike_opts = PdfOptions {
        include_markup: true,
        revisions: MarkupOptions { delete_mark: DeleteMark::Strikethrough, ..Default::default() },
        ..Default::default()
    };
    let strike_text = squash(&extract_text(&export(&d, &strike_opts).unwrap()).concat());
    assert_eq!(strike_text, "Keep Kansas Missouri");

    // Hidden: deleted Kansas is omitted from markup PDF.
    let hidden_opts =
        PdfOptions { include_markup: true, revisions: MarkupOptions { delete_mark: DeleteMark::Hidden, ..Default::default() }, ..Default::default() };
    let hidden_text = squash(&extract_text(&export(&d, &hidden_opts).unwrap()).concat());
    assert_eq!(hidden_text, "Keep Missouri");
}

#[test]
fn deleted_heading_text_stays_out_of_bookmarks_and_tags() {
    use wordcraft_doc::{Revision, RevisionKind};
    let mut d = Document::new();
    d.revisions.push(Revision { kind: RevisionKind::Delete, author: "Ada".into(), date: String::new(), move_name: None, date_utc: None });
    let del = CharProps { del: Some(0), ..Default::default() };
    // "Intro SECRET Part" with "SECRET " deleted, then a heading deleted as a whole.
    let mut h = Paragraph::with_text("Intro ", CharProps::default()).styled("Heading1");
    let n = h.len();
    h.insert_text(n, "SECRET ", &del).unwrap();
    let n = h.len();
    h.insert_text(n, "Part", &CharProps::default()).unwrap();
    let gone = Paragraph::with_text("GONE", del.clone()).styled("Heading1");
    d.body = vec![para_block(h), para_block(Paragraph::with_text("Body text", CharProps::default())), para_block(gone)];
    let raw = |opts: PdfOptions| String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, ..opts }).unwrap()).into_owned();
    // Bookmarks alone (untagged), then bookmarks and heading tags: the final text only.
    for tagged in [false, true] {
        let pdf = raw(PdfOptions { tagged, ..Default::default() });
        assert!(!pdf.contains("SECRET") && !pdf.contains("GONE"), "tagged {tagged}: deleted heading text in the PDF");
        assert!(pdf.contains("/Outlines") && pdf.contains("Intro Part"), "tagged {tagged}: no bookmark for the heading");
    }
    // With markup the deleted text is shown, and so it is in the bookmarks.
    let pdf = raw(PdfOptions { include_markup: true, ..Default::default() });
    assert!(pdf.contains("Intro SECRET Part") && pdf.contains("GONE"));
}

#[test]
fn hidden_heading_text_stays_out_of_bookmarks_and_tags() {
    let mut d = Document::new();
    // Hidden text both directly and through a character style.
    Arc::make_mut(&mut d.styles).upsert(wordcraft_doc::Style {
        id: "Secret".into(),
        name: "Secret".into(),
        kind: wordcraft_doc::StyleKind::Character,
        chr: CharProps { hidden: Some(true), ..Default::default() },
        ..Default::default()
    });
    let hidden = CharProps { hidden: Some(true), ..Default::default() };
    // "Intro SECRET Part" with "SECRET " hidden, a heading hidden as a whole, and one hidden by style.
    let mut h = Paragraph::with_text("Intro ", CharProps::default()).styled("Heading1");
    let n = h.len();
    h.insert_text(n, "SECRET ", &hidden).unwrap();
    let n = h.len();
    h.insert_text(n, "Part", &CharProps::default()).unwrap();
    let gone = Paragraph::with_text("GONE", hidden.clone()).styled("Heading1");
    let styled = Paragraph::with_text("STYLED", CharProps { style: Some("Secret".into()), ..Default::default() }).styled("Heading1");
    d.body = vec![
        para_block(h),
        para_block(Paragraph::with_text("Body text", CharProps::default())),
        para_block(gone),
        para_block(styled),
        para_block(Paragraph::with_text("More text", CharProps::default())),
    ];
    let raw = |opts: PdfOptions| String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, ..opts }).unwrap()).into_owned();
    // The PDF never prints hidden text, with or without markup, so neither do bookmarks or tags.
    for (tagged, include_markup) in [(false, false), (true, false), (true, true)] {
        let pdf = raw(PdfOptions { tagged, include_markup, ..Default::default() });
        let what = format!("tagged {tagged} markup {include_markup}");
        assert!(!pdf.contains("SECRET") && !pdf.contains("GONE") && !pdf.contains("STYLED"), "{what}: hidden heading text in the PDF");
        assert!(pdf.contains("/Outlines") && pdf.contains("Intro Part"), "{what}: no bookmark for the heading");
    }
}

/// The CPU time `f` takes on this thread, in seconds. On Linux it is the scheduler's count of the
/// time the thread actually ran, so the time it waits while other work on a busy machine has the
/// CPU is left out; elsewhere, wall-clock time.
fn cpu_cost(f: &mut impl FnMut()) -> f64 {
    let ran = || {
        let s = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
        s.split_whitespace().next()?.parse::<u64>().ok()
    };
    let (t, before) = (std::time::Instant::now(), ran());
    f();
    match (before, ran()) {
        (Some(a), Some(b)) => b.saturating_sub(a) as f64 * 1e-9,
        _ => t.elapsed().as_secs_f64(),
    }
}

/// How much more `big` costs than `small`, for `big` an input `scale` times the size of `small`'s:
/// (small, big, big / small), ~`scale` when linear and ~`scale`² when quadratic. Each is the
/// cheapest of several runs after a warm-up, the runs alternating so a busy spell slows both sizes
/// alike; `small` is timed `scale` times over per run, so both timings are long against the clock's
/// resolution.
fn cost_ratio(scale: usize, mut small: impl FnMut(), mut big: impl FnMut()) -> (f64, f64, f64) {
    small();
    big();
    let mut small_scaled = || (0..scale).for_each(|_| small());
    let (mut t1, mut tk) = (f64::INFINITY, f64::INFINITY);
    for _ in 0..5 {
        t1 = t1.min(cpu_cost(&mut small_scaled) / scale as f64);
        tk = tk.min(cpu_cost(&mut big));
    }
    (t1, tk, tk / t1.max(1e-9))
}

#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn long_fragmented_hidden_headings_export_in_linear_time() {
    // Headings of n chars in one-char runs: all hidden with bold alternating, and hidden and visible
    // alternating. Layout and the bookmark/tag titles once scanned every left-out range for every
    // char, quadratic in n. Machine-independent: the cost for 8n against n, linear ~8, quadratic ~64.
    let doc = |n: usize| {
        let heading = |visible_every_other: bool| {
            let mut h = Paragraph::with_text(&"abcdefg ".repeat(n / 8), CharProps::default()).styled("Heading1");
            h.runs = (0..n)
                .map(|i| {
                    let hidden = !(visible_every_other && i % 2 == 1);
                    wordcraft_doc::Run { len: 1, props: CharProps { hidden: Some(hidden), bold: Some(i % 4 < 2), ..Default::default() } }
                })
                .collect();
            para_block(h)
        };
        let mut d = Document::new();
        d.body = vec![heading(false), heading(true), para_block(Paragraph::with_text("After", CharProps::default()))];
        d
    };
    let opts = PdfOptions { compress: false, ..Default::default() };
    let n = 12_500;
    let (small, big) = (doc(n), doc(8 * n));
    let (t1, t8, ratio) = cost_ratio(
        8,
        || {
            export(&small, &opts).unwrap();
        },
        || {
            export(&big, &opts).unwrap();
        },
    );
    eprintln!("t(n) {t1:.3} s, t(8n) {t8:.3} s, ratio {ratio:.1}");
    assert!(ratio < 24.0, "8x the text took {ratio:.1}x the time ({t1:.3} s → {t8:.3} s): not linear");
    let pdf = String::from_utf8_lossy(&export(&big, &opts).unwrap()).into_owned();
    // The all-hidden heading has no bookmark; the other is titled with its visible chars only.
    assert!(!pdf.contains("abcd"), "hidden heading text in a title");
    assert!(pdf.contains("bdf bdf"), "no title for the half-visible heading");
}

#[test]
fn table_style_hidden_heading_text_stays_out_of_bookmarks_and_tags() {
    // Hidden by the table style's header row, so only the layout's resolution (table conditional
    // formatting under the runs' own) says the text is hidden.
    let mut d = Document::new();
    Arc::make_mut(&mut d.styles).upsert(wordcraft_doc::Style {
        id: "SecretHeader".into(),
        name: "Secret Header".into(),
        kind: wordcraft_doc::StyleKind::Table,
        table: Some(wordcraft_doc::styles::TableStyleParts {
            header_chr: CharProps { hidden: Some(true), ..Default::default() },
            ..Default::default()
        }),
        ..Default::default()
    });
    let mut t = Table::new(2, 2, 400.0);
    t.props.style = Some("SecretHeader".into());
    // Header row: a heading hidden as a whole, and "Shown SECRET" where "Shown " is unhidden directly.
    let mut partly = Paragraph::with_text("Shown ", CharProps { hidden: Some(false), ..Default::default() }).styled("Heading1");
    let n = partly.len();
    partly.insert_text(n, "SECRET", &CharProps::default()).unwrap();
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("GONE", CharProps::default()).styled("Heading1"))];
    t.rows[0].cells[1].blocks = vec![para_block(partly)];
    t.rows[1].cells[0].blocks = vec![para_block(Paragraph::with_text("Body cell", CharProps::default()))];
    d.body = vec![para_block(Paragraph::with_text("Before", CharProps::default())), Arc::new(Block::Table(t))];
    let raw = |opts: PdfOptions| String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, ..opts }).unwrap()).into_owned();
    for (tagged, include_markup) in [(false, false), (true, false), (true, true)] {
        let pdf = raw(PdfOptions { tagged, include_markup, ..Default::default() });
        let what = format!("tagged {tagged} markup {include_markup}");
        assert!(!pdf.contains("SECRET") && !pdf.contains("GONE"), "{what}: hidden table heading text in the PDF");
        assert!(pdf.contains("/Outlines") && pdf.contains("Shown"), "{what}: no bookmark for the visible part");
    }
}

#[test]
fn text_mapping_handles_ligatures_and_extras() {
    let d = Document::from_text("office affine");
    let lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let bytes = export_layout(&d, &lay, &PdfOptions::default()).unwrap();
    assert!(squash(&extract_text(&bytes)[0]).contains("office affine"));
}

#[test]
fn shapes_have_paths() {
    let r = Rect::new(0.0, 0.0, 10.0, 10.0);
    for k in [
        ShapeKind::Rectangle,
        ShapeKind::RoundedRectangle,
        ShapeKind::Ellipse,
        ShapeKind::FlowchartOr,
        ShapeKind::Star,
        ShapeKind::Heart,
        ShapeKind::Arrow,
        ShapeKind::ArrowLeft,
        ShapeKind::ArrowUp,
        ShapeKind::ArrowDown,
        ShapeKind::Line,
        ShapeKind::Diamond,
        ShapeKind::Triangle,
    ] {
        assert!(shape_path(k, &r, None).is_some(), "{k:?}");
    }
    // A line or connector may be flat (horizontal or vertical); a closed shape may not.
    for k in [ShapeKind::Line, ShapeKind::StraightConnector] {
        assert!(shape_path(k, &Rect::new(0.0, 5.0, 10.0, 0.0), None).is_some(), "{k:?} horizontal");
        assert!(shape_path(k, &Rect::new(5.0, 0.0, 0.0, 10.0), None).is_some(), "{k:?} vertical");
        assert!(shape_path(k, &Rect::new(5.0, 5.0, 0.0, 0.0), None).is_none(), "{k:?} without length");
        // Hostile sizes reach `shape_path` unclamped through the public fields.
        for (w, h) in [(f32::NAN, 0.0), (f32::INFINITY, 0.0), (10.0, f32::NEG_INFINITY), (-10.0, 0.0), (0.0, -10.0), (10.0, -1.0)] {
            assert!(shape_path(k, &Rect { x: 0.0, y: 0.0, w, h }, None).is_none(), "{k:?} {w} x {h}");
        }
    }
    assert!(shape_path(ShapeKind::Rectangle, &Rect::new(0.0, 5.0, 10.0, 0.0), None).is_none());
    assert!(shape_path(ShapeKind::Ellipse, &Rect::new(0.0, 0.0, f32::NAN, 1.0), None).is_none());
    assert_eq!(parse_iso("2024-02-03T04:05:06Z"), Some((2024, 2, 3, 4, 5, 6)));
    assert_eq!(parse_iso("garbage"), None);
    assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
    // Past chrono's ±262143-year range `civil` keeps the proleptic Gregorian date the old
    // hand-rolled converter gave (only the caller's 0..=9999 PDF year clamp applies later), rather
    // than falling back to the epoch. Values pinned from the old formula.
    assert_eq!(civil(10_000_000_000_000), (318857, 5, 20, 17, 46, 40));
    assert_eq!(civil(-10_000_000_000_000), (-314918, 8, 13, 6, 13, 20));
    assert_eq!(civil(253_402_300_800), (10000, 1, 1, 0, 0, 0));
}

#[test]
fn fields_put_their_shown_text_in_the_text_layer() {
    // "Page 1 of 2" in the footer: the page fields' numbers, not the objects' placeholder
    // characters, are what copying, search and screen readers get.
    let mut d = Document::new();
    let mut f = Paragraph::with_text("Page  of ", CharProps::default());
    let field = |instr: &str| InlineObject::Field {
        instr: instr.into(),
        result: String::new(),
        locked: false,
        dirty: false,
        code: false,
        form: String::new(),
    };
    f.insert_object(5, field("PAGE"), &CharProps::default()).unwrap();
    let n = f.len();
    f.insert_object(n, field("NUMPAGES"), &CharProps::default()).unwrap();
    let id = d.add_part(wordcraft_doc::PartKind::Footer, vec![para_block(f)]);
    d.last_section.footers.default = Some(id);
    let mut body = Paragraph::with_text("Body", CharProps::default());
    body.props.page_break_before = None;
    let mut second = Paragraph::with_text("More", CharProps::default());
    second.props.page_break_before = Some(true);
    d.body = vec![para_block(body), para_block(second)];
    let text = extract_text(&export(&d, &PdfOptions::default()).unwrap());
    assert_eq!(text.len(), 2);
    assert!(text.iter().all(|t| !t.contains('\u{FFFC}')), "{text:?}");
    assert!(squash(&text[0]).contains("Page 1 of 2") && squash(&text[1]).contains("Page 2 of 2"), "{text:?}");
}

/// #775: a running header `STYLEREF "Heading 1"` shows each page's chapter in the PDF.
#[test]
fn styleref_headers_show_each_page_s_chapter() {
    let mut d = Document::new();
    let mut h = Paragraph::new();
    let field = InlineObject::Field {
        instr: r#"STYLEREF "Heading 1""#.into(),
        result: "Stale".into(),
        locked: false,
        dirty: false,
        code: false,
        form: String::new(),
    };
    h.insert_object(0, field, &CharProps::default()).unwrap();
    let id = d.add_part(wordcraft_doc::PartKind::Header, vec![para_block(h)]);
    d.last_section.headers.default = Some(id);
    d.body = ["Alpha", "Beta"]
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let mut p = Paragraph::with_text(&format!("Chapter{t}"), CharProps::default()).styled("Heading1");
            p.props.page_break_before = Some(i > 0);
            para_block(p)
        })
        .collect();
    let text = extract_text(&export(&d, &PdfOptions::default()).unwrap());
    assert_eq!(text.len(), 2);
    let pages: Vec<String> = text.iter().map(|t| squash(t)).collect();
    assert_eq!(pages[0].matches("ChapterAlpha").count(), 2, "{pages:?}");
    assert_eq!(pages[1].matches("ChapterBeta").count(), 2, "{pages:?}");
    assert!(!pages.iter().any(|p| p.contains("Stale")), "{pages:?}");
}

/// Bundled Source Sans 3 renamed to `family`, with glyph `gid` turned into a composite glyph whose
/// component list is cut off: fonts still parse and shape, but krilla's subsetter rejects it.
fn unsubsettable_font(family: &str, gid: u16) -> Vec<u8> {
    let mut f = wordcraft_fonts::bundled()[0].to_vec();
    let rename = |f: &mut Vec<u8>, from: &[u8], to: &[u8]| {
        let mut i = 0;
        while i + from.len() <= f.len() {
            if &f[i..i + from.len()] == from {
                f[i..i + from.len()].copy_from_slice(to);
            }
            i += 1;
        }
    };
    let wide = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    assert_eq!(family.len(), "Source Sans 3".len());
    rename(&mut f, &wide("Source Sans 3"), &wide(family));
    rename(&mut f, b"Source Sans 3", family.as_bytes());
    let u16_at = |f: &[u8], o: usize| u16::from_be_bytes([f[o], f[o + 1]]);
    let u32_at = |f: &[u8], o: usize| u32::from_be_bytes([f[o], f[o + 1], f[o + 2], f[o + 3]]);
    let table = |f: &[u8], tag: &[u8]| {
        (0..u16_at(f, 4) as usize).map(|t| 12 + t * 16).find(|r| &f[*r..*r + 4] == tag).map(|r| u32_at(f, r + 8) as usize).unwrap()
    };
    let (head, loca, glyf) = (table(&f, b"head"), table(&f, b"loca"), table(&f, b"glyf"));
    let g = gid as usize;
    let off = if u16_at(&f, head + 50) == 0 {
        // Short offsets (halved): the glyph keeps only its 10-byte header.
        let start = u16_at(&f, loca + g * 2);
        f[loca + g * 2 + 2..loca + g * 2 + 4].copy_from_slice(&(start + 5).to_be_bytes());
        start as usize * 2
    } else {
        let start = u32_at(&f, loca + g * 4);
        f[loca + g * 4 + 4..loca + g * 4 + 8].copy_from_slice(&(start + 10).to_be_bytes());
        start as usize
    };
    // numberOfContours = -1: a composite glyph, with no room left for its components.
    f[glyf + off..glyf + off + 2].copy_from_slice(&(-1i16).to_be_bytes());
    f
}

/// Glyphs drawn as text and paths drawn, over every page.
fn count_glyphs_and_paths(bytes: &[u8]) -> (usize, usize) {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    struct Count(usize, usize);
    impl Device<'_> for Count {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, _: &kurbo::BezPath, _: kurbo::Affine, _: &Paint<'_>, _: &PathDrawMode) {
            self.1 += 1;
        }
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn draw_glyph(&mut self, _: &Glyph<'_>, _: kurbo::Affine, _: kurbo::Affine, _: &Paint<'_>, _: &GlyphDrawMode) {
            self.0 += 1;
        }
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut n = Count(0, 0);
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut n);
    }
    (n.0, n.1)
}

/// The filled paths drawn, over every page, in page space.
fn filled_paths(bytes: &[u8]) -> Vec<kurbo::BezPath> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    struct Fills(Vec<kurbo::BezPath>);
    impl Device<'_> for Fills {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, path: &kurbo::BezPath, transform: kurbo::Affine, _: &Paint<'_>, mode: &PathDrawMode) {
            if matches!(mode, PathDrawMode::Fill(_)) {
                self.0.push(transform * path.clone());
            }
        }
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn draw_glyph(&mut self, _: &Glyph<'_>, _: kurbo::Affine, _: kurbo::Affine, _: &Paint<'_>, _: &GlyphDrawMode) {}
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut fills = Fills(Vec::new());
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut fills);
    }
    fills.0
}

/// The straight stroked segments drawn, over every page, in page space: `((x0, y0), (x1, y1), width)`.
fn stroked_segments(bytes: &[u8]) -> Vec<(kurbo::Point, kurbo::Point, f64)> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    struct Strokes(Vec<(kurbo::Point, kurbo::Point, f64)>);
    impl Device<'_> for Strokes {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, path: &kurbo::BezPath, transform: kurbo::Affine, _: &Paint<'_>, mode: &PathDrawMode) {
            use kurbo::PathEl;
            let PathDrawMode::Stroke(props) = mode else { return };
            if let [PathEl::MoveTo(a), PathEl::LineTo(b)] = path.elements() {
                let width = f64::from(props.line_width) * transform.determinant().abs().sqrt();
                self.0.push((transform * *a, transform * *b, width));
            }
        }
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn draw_glyph(&mut self, _: &Glyph<'_>, _: kurbo::Affine, _: kurbo::Affine, _: &Paint<'_>, _: &GlyphDrawMode) {}
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut strokes = Strokes(Vec::new());
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut strokes);
    }
    strokes.0
}

#[test]
fn rounded_rectangle_corners_follow_their_radius() {
    // `roundRect` with its own `adj`: Word's address boxes use small corners (adj 3565: 3.6% of
    // the shorter side), which were drawn at 16%.
    use kurbo::Shape;
    use wordcraft_doc::para::{Anchor, Float, ShapeKind, Wrap};
    let doc = |corner: Option<u32>| {
        let float = Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 200.0, ..Default::default() };
        let shape = InlineObject::Shape {
            kind: ShapeKind::RoundedRectangle,
            w: 200.0,
            h: 100.0,
            fill: Some(wordcraft_doc::fill::Fill::solid(wordcraft_doc::props::Rgb(0xD9, 0xD9, 0xD9))),
            stroke: None,
            stroke_width: 0.0,
            float,
            story: None,
            freeform: None,
            effects: Default::default(),
            extra: wordcraft_doc::connector::ShapeExtra { corner, ..Default::default() },
        };
        let mut p = Paragraph::with_text("Anchor", CharProps::default());
        p.insert_object(0, shape, &CharProps::default()).unwrap();
        let mut d = Document::new();
        d.body = vec![para_block(p)];
        d
    };
    // Whether the shape covers the point `inset` points in from a corner of its frame.
    let covers = |corner: Option<u32>, inset: f64| {
        let fills = filled_paths(&export(&doc(corner), &PdfOptions { tagged: false, ..Default::default() }).unwrap());
        let shape = fills.iter().find(|p| (p.bounding_box().width() - 200.0).abs() < 0.5).expect("the shape is filled");
        let b = shape.bounding_box();
        shape.contains((b.x0 + inset, b.y0 + inset).into())
    };
    assert!(covers(Some(0), 1.0), "square corner");
    assert!(!covers(Some(3_565), 1.0) && covers(Some(3_565), 4.0), "3.565 pt corner");
    assert!(!covers(None, 4.0), "16 pt corner by default");
}

#[test]
fn unsubsettable_font_is_drawn_as_outlines() {
    let db = wordcraft_fonts::FontDb::global();
    let o = db.face("Source Sans 3", "Regular").glyph_for('o');
    let family = "Broken Sans 3";
    db.add_font(unsubsettable_font(family, u16::try_from(o).unwrap()));
    assert!(db.has_family(family));
    // Leave out the glyph after the broken one: its start moved into the broken glyph's data.
    let text: String = "Broken font, good export".chars().filter(|c| db.face(family, "Regular").glyph_for(*c) != o + 1).collect();
    let doc = |font: &str| {
        let mut d = Document::new();
        d.body = vec![para_block(Paragraph::with_text(&text, CharProps { font: Some(font.into()), ..Default::default() }))];
        d
    };
    let opts = PdfOptions { tagged: false, ..Default::default() };
    // The intact font is embedded as text.
    let (glyphs, _) = count_glyphs_and_paths(&export(&doc("Source Sans 3"), &opts).unwrap());
    assert!(glyphs > 0);
    // The broken one used to fail the whole export ("failed to subset font: malformed font");
    // now its text is drawn as outlines.
    let bytes = export(&doc(family), &opts).unwrap();
    let (glyphs, paths) = count_glyphs_and_paths(&bytes);
    assert_eq!(glyphs, 0, "no text in the font krilla can't subset");
    assert!(paths > 0, "its glyphs are drawn as outlines");
}

/// #3674: shaping gives 32-bit glyph ids (a format-12 cmap can map a character to any of them),
/// but krilla takes 16-bit ones and panics on a larger id. That failed the export, and on wasm
/// (`panic = "abort"`) lost the tab. A glyph id above 65535 is now written as .notdef.
#[test]
fn glyph_id_above_u16_exports() {
    let mut d = Document::new();
    d.body = vec![para_block(Paragraph::with_text("Wide glyph", CharProps { font: Some("Source Sans 3".into()), ..Default::default() }))];
    let opts = PdfOptions { tagged: false, ..Default::default() };
    let mut lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let (want, _) = count_glyphs_and_paths(&export_layout(&d, &lay, &opts).unwrap());
    assert!(want > 0);
    let mut wide = 0;
    for item in lay.pages.iter_mut().flat_map(|p| p.items.iter_mut()) {
        if let Placed::Lines { para, .. } = item
            && let Some(g) = Arc::make_mut(para).glyphs.first_mut()
        {
            g.gid = 70_000;
            wide += 1;
        }
    }
    assert_eq!(wide, 1, "one glyph id is out of range");
    let bytes = export_layout(&d, &lay, &opts).expect("a glyph id above 65535 must not fail the export");
    let (glyphs, _) = count_glyphs_and_paths(&bytes);
    assert_eq!(glyphs, want, "every glyph is still drawn, the wide one as .notdef");
}

#[test]
fn flat_lines_in_a_group_are_drawn() {
    // A horizontal divider inside a group has no height (`a:ext cy="0"`): it used to be left out
    // of the PDF, though the screen drew it. A floating line on its own gets a 1 pt frame.
    use wordcraft_doc::para::{Anchor, Float, GroupChild, ShapeKind, Wrap};
    let line = |w: f32, h: f32| InlineObject::Shape {
        kind: ShapeKind::Line,
        w,
        h,
        fill: None,
        stroke: Some(wordcraft_doc::props::Rgb(192, 0, 0)),
        stroke_width: 1.5,
        float: Float::default(),
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let doc = |children: Vec<GroupChild>| {
        let float = Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 200.0, ..Default::default() };
        let group = InlineObject::Group { w: 300.0, h: 100.0, float, ch_w: 300.0, ch_h: 100.0, children, canvas: None };
        let mut p = Paragraph::with_text("Anchor", CharProps::default());
        p.insert_object(0, group, &CharProps::default()).unwrap();
        let mut d = Document::new();
        d.body = vec![para_block(p)];
        d
    };
    let paths = |d: &Document| count_glyphs_and_paths(&export(d, &PdfOptions { tagged: false, ..Default::default() }).unwrap()).1;
    let empty = paths(&doc(Vec::new()));
    let flat = paths(&doc(vec![
        GroupChild { x: 10.0, y: 50.0, obj: line(280.0, 0.0) },
        GroupChild { x: 150.0, y: 0.0, obj: line(0.0, 100.0) },
        GroupChild { x: 20.0, y: 20.0, obj: line(0.0, 0.0) },
    ]));
    assert_eq!(flat, empty + 2, "the horizontal and the vertical line, not the one without length");
}

/// #1740: a triple border is three lines in the PDF (it was drawn as a double one).
#[test]
fn triple_borders_export_three_lines() {
    use wordcraft_doc::props::{Border, BorderStyle, Borders};
    let pdf = |style: BorderStyle| {
        let mut p = Paragraph::with_text("Ruled", CharProps::default());
        p.props.borders = Some(Borders { bottom: Some(Border { style, width: 0.75, color: None, space: 1.0 }), ..Default::default() });
        let mut d = Document::new();
        d.body = vec![para_block(p)];
        export(&d, &PdfOptions { tagged: false, ..Default::default() }).unwrap()
    };
    let paths = |style: BorderStyle| count_glyphs_and_paths(&pdf(style)).1;
    let single = paths(BorderStyle::Single);
    assert_eq!(paths(BorderStyle::Double), single + 1);
    assert_eq!(paths(BorderStyle::Triple), single + 2);

    // The three lines run along the border, side by side: one on the single line's centre and one
    // either side of it, each 3 stroke widths away (1.8 x the line width apart, drawn 0.6 x wide).
    let flat = |style: BorderStyle| -> Vec<(kurbo::Point, kurbo::Point, f64)> {
        stroked_segments(&pdf(style)).into_iter().filter(|(a, b, _)| (a.y - b.y).abs() < 1e-3 && (a.x - b.x).abs() > 1.0).collect()
    };
    let centre = match flat(BorderStyle::Single).as_slice() {
        [(a, _, _)] => a.y,
        other => panic!("one single border line, got {other:?}"),
    };
    let mut triple = flat(BorderStyle::Triple);
    assert_eq!(triple.len(), 3, "three horizontal strokes: {triple:?}");
    triple.sort_by(|l, r| l.0.y.total_cmp(&r.0.y));
    let (x0, x1) = (triple[0].0.x, triple[0].1.x);
    for (a, b, _) in &triple {
        assert!((a.x - x0).abs() < 1e-3 && (b.x - x1).abs() < 1e-3, "the lines span the same run: {triple:?}");
    }
    let width = triple[0].2;
    assert!(width > 0.0 && triple.iter().all(|t| (t.2 - width).abs() < 1e-3), "equally thin lines: {triple:?}");
    let ys: Vec<f64> = triple.iter().map(|t| t.0.y).collect();
    assert!((ys[1] - centre).abs() < 1e-2, "the middle line sits on the border's centre: {ys:?} vs {centre}");
    for gap in [ys[1] - ys[0], ys[2] - ys[1]] {
        assert!((gap - 3.0 * width).abs() < 1e-2, "the lines are 3 stroke widths apart across the border: {ys:?}, width {width}");
    }
}

#[test]
fn field_results_are_extractable_text() {
    // Issue #97 (test from #112 by @LloydNicholson): a REF field's result, not the U+FFFC
    // placeholder, is what the text layer gets.
    let mut d = Document::new();
    let mut p = Paragraph::with_text("See  for details.", CharProps::default());
    p.insert_object(
        4,
        InlineObject::Field {
            instr: " REF _RefTarget \\h ".into(),
            result: "Section 3.01".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        },
        &CharProps::default(),
    )
    .unwrap();
    d.body = vec![para_block(p)];
    let text = extract_text(&export(&d, &PdfOptions::default()).unwrap()).concat();
    assert!(!text.contains('\u{FFFC}'), "{text:?}");
    assert!(squash(&text).contains("See Section 3.01 for details."), "{text:?}");
}

#[test]
fn field_result_ligatures_extract_all_their_letters() {
    // A field result is shaped as one cluster; a ligature in it (Carlito, the Calibri substitute,
    // joins "ti") used to get only its first letter, shifting the rest: "Sectio  3.01". Bundled
    // Source Sans 3 joins "fi" and "ffi", so this doesn't depend on the installed fonts.
    let font = CharProps { font: Some("Source Sans 3".into()), ..Default::default() };
    let result = "the first office";
    let face = wordcraft_fonts::FontDb::global().face("Source Sans 3", "Regular");
    assert!(wordcraft_fonts::shape(&face, result, &[], |c| c).len() < result.chars().count(), "the result has ligatures");
    let mut d = Document::new();
    let mut p = Paragraph::with_text("See  here.", font.clone());
    p.insert_object(
        4,
        InlineObject::Field {
            instr: " REF _RefTarget \\h ".into(),
            result: result.into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        },
        &font,
    )
    .unwrap();
    d.body = vec![para_block(p)];
    let text = extract_text(&export(&d, &PdfOptions::default()).unwrap()).concat();
    assert!(squash(&text).contains("See the first office here."), "{text:?}");
}

#[test]
fn synthetic_bold_text_is_extracted_once() {
    // JetBrains Mono ships without a bold face, so its bold is filled and stroked: the text
    // layer still holds each character once.
    let mut d = Document::new();
    let bold = CharProps { font: Some("JetBrains Mono".into()), bold: Some(true), ..Default::default() };
    d.body = vec![para_block(Paragraph::with_text("Mono bold", bold))];
    let text = squash(&extract_text(&export(&d, &PdfOptions::default()).unwrap()).concat());
    assert!(text.contains("Mono bold"), "{text:?}");
}

#[test]
fn turned_cell_text_exports_as_text() {
    // Table Layout › Text Direction (#226): turned cell text is drawn in a turned frame and
    // stays real text in the PDF.
    for dir in [wordcraft_doc::props::TextDirection::Down, wordcraft_doc::props::TextDirection::Up] {
        let mut t = Table::new(1, 2, 300.0);
        t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("Turned", CharProps::default()))];
        t.rows[0].cells[0].props.text_direction = dir;
        let mut d = Document::new();
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::with_text("Below", CharProps::default()))];
        let text = squash(&extract_text(&export(&d, &PdfOptions::default()).unwrap()).concat());
        assert!(text.contains("Turned") && text.contains("Below"), "{dir:?}: {text:?}");
    }
}

#[test]
fn pdf_links_follow_both_turns_of_table_cell_text() {
    use hayro_syntax::object::{Array, Dict, Name, Object, String as PdfString};
    use wordcraft_doc::props::{HeightRule, TextDirection};

    let link = |text: &str, target: &str| para_block(Paragraph::with_text(text, CharProps { link: Some(target.into()), ..Default::default() }));
    let mut table = Table::new(1, 3, 348.0);
    let row = &mut table.rows[0];
    row.props.height = Some(128.0);
    row.props.height_rule = HeightRule::Exact;
    let cells = [
        (TextDirection::Horizontal, "https://example.invalid/level", "#LevelMark"),
        (TextDirection::Up, "https://example.invalid/keel", "#KeelMark"),
        (TextDirection::Down, "https://example.invalid/spire", "#SpireMark"),
    ];
    let mut destination = Paragraph::with_text("Bookmark destination", CharProps::default());
    for (cell, (direction, url, target)) in row.cells.iter_mut().zip(cells) {
        cell.props.text_direction = direction;
        cell.blocks = vec![link("Open the site", url), link("Bookmark", target)];
        if direction == TextDirection::Down {
            cell.blocks.push(link("Missing bookmark", "#Missing"));
            cell.blocks.push(link("Disallowed file URI", "file:///excluded"));
        }
        destination.insert_object(0, InlineObject::BookmarkStart { name: target[1..].into() }, &CharProps::default()).unwrap();
    }
    let body_url = "https://example.invalid/body";
    let mut doc = Document::new();
    doc.body = vec![link("Open the body site", body_url), Arc::new(Block::Table(table)), para_block(destination)];

    let opts = PdfOptions::default();
    let lay = layout(&doc, &mut LayoutCache::new(), &opts.layout_options());
    let [page] = lay.pages.as_slice() else { panic!("fixture should fit on one page") };
    for tagged in [false, true] {
        let bytes = export_layout(&doc, &lay, &PdfOptions { tagged, ..opts.clone() }).unwrap();
        let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
        let raw = pdf.pages()[0].raw();
        let annotations = raw.get::<Array>(b"Annots").unwrap();
        let catalog = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
        let structure = catalog.get::<Dict>(b"StructTreeRoot");
        assert_eq!(structure.is_some(), tagged);
        let targets: Vec<_> =
            annotations.iter::<Dict>().map(|a| String::from_utf8_lossy(a.get::<PdfString>(b"Contents").unwrap().as_ref()).into_owned()).collect();
        assert_eq!(targets.len(), 1 + 2 * cells.len(), "tagged={tagged}: {targets:?}");

        let check = |target: &str, cell: Option<usize>, direction: TextDirection| {
            let annotation = annotations
                .iter::<Dict>()
                .find(|a| a.get::<PdfString>(b"Contents").is_some_and(|value| value.as_ref() == target.as_bytes()))
                .unwrap_or_else(|| panic!("missing link to {target}"));
            assert!(annotation.get::<Name>(b"Subtype").is_some_and(|name| name.as_str() == "Link"));
            if target.starts_with('#') {
                let dest = annotation.get::<Array>(b"Dest").unwrap();
                assert_eq!(dest.raw_iter().next().unwrap().as_obj_ref().map(Into::into), raw.obj_id());
            } else {
                let uri = annotation.get::<Dict>(b"A").unwrap().get::<PdfString>(b"URI").unwrap();
                assert_eq!(uri.as_ref(), target.as_bytes());
            }
            if let Some(structure) = &structure {
                let parent = annotation.get::<i32>(b"StructParent").unwrap();
                let tree = structure.get::<Dict>(b"ParentTree").unwrap();
                let entries: Vec<_> = tree.get::<Array>(b"Nums").unwrap().iter::<Object>().collect();
                let group = entries
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .find_map(|entry| match entry {
                        [Object::Number(key), Object::Dict(group)] if key.as_i64() == i64::from(parent) => Some(group),
                        _ => None,
                    })
                    .unwrap();
                assert_eq!(group.get::<Name>(b"S").unwrap().as_ref(), b"Link");
                let kids: Vec<_> = group.get::<Array>(b"K").unwrap().iter::<Object>().collect();
                assert!(kids.iter().any(|kid| matches!(kid, Object::Number(_))), "{target} link is missing its marked content");
                assert!(
                    kids.iter().any(|kid| matches!(kid, Object::Dict(d)
                        if d.get::<Name>(b"Type").is_some_and(|kind| kind.as_ref() == b"OBJR")
                            && d.get::<Dict>(b"Obj").and_then(|obj| obj.obj_id()) == annotation.obj_id()
                    )),
                    "{target} tag is missing its own annotation reference"
                );
                if cell.is_some() {
                    let paragraph = group.get::<Dict>(b"P").unwrap();
                    let owner = paragraph.get::<Dict>(b"P").unwrap();
                    assert_eq!(owner.get::<Name>(b"S").unwrap().as_ref(), b"TD");
                }
            } else {
                assert!(annotation.get::<i32>(b"StructParent").is_none());
            }
            let [x0, y0, x1, y1]: [f32; 4] = annotation.get::<Array>(b"Rect").unwrap().iter::<f32>().collect::<Vec<_>>().try_into().unwrap();
            assert!(x0 >= 0.0 && y0 >= 0.0 && x1 <= page.w && y1 <= page.h && x0 < x1 && y0 < y1, "{target}: {x0}, {y0}, {x1}, {y1}");
            assert_eq!(y1 - y0 > x1 - x0, direction.is_turned(), "{target}");
            if let Some(column) = cell {
                let owner = page
                    .items
                    .iter()
                    .find_map(|item| match item {
                        Placed::Cell { rect, row: 0, cell, .. } if *cell == column => Some(rect),
                        _ => None,
                    })
                    .unwrap();
                assert!(owner.expand(0.5).contains(wordcraft_geom::Point::new(x0, page.h - y1)), "{target} outside its cell");
                assert!(owner.expand(0.5).contains(wordcraft_geom::Point::new(x1, page.h - y0)), "{target} outside its cell");
            }
        };
        check(body_url, None, TextDirection::Horizontal);
        for (column, (direction, url, target)) in cells.into_iter().enumerate() {
            check(url, Some(column), direction);
            check(target, Some(column), direction);
        }
    }
    let print = export_layout(&doc, &lay, &PdfOptions { links: false, ..opts }).unwrap();
    let print = hayro_syntax::Pdf::new(print).unwrap();
    assert!(print.pages()[0].raw().get::<Array>(b"Annots").is_none());
}

mod turned_cell_link_bounds {
    use super::*;
    use hayro_syntax::Pdf;
    use hayro_syntax::object::{Array, Dict, Name, Object};
    use wordcraft_doc::props::{Borders, HeightRule, TextDirection};
    use wordcraft_layout::display::ItemDisplay;

    const URL: &str = "https://example.invalid/turned";

    fn table(text: &str, scale: f32, rtl: bool, height: f32) -> Table {
        let mut p = Paragraph::with_text(text, CharProps { scale: Some(scale), link: Some(URL.into()), ..Default::default() });
        p.props.bidi = Some(rtl);
        let mut table = Table::new(1, 1, 130.0);
        table.props.cell_margins = Some([0.0; 4]);
        table.props.borders = Some(Borders::default());
        let row = &mut table.rows[0];
        row.props.height = Some(height);
        row.props.height_rule = HeightRule::Exact;
        row.cells[0].props.text_direction = TextDirection::Up;
        row.cells[0].blocks = vec![para_block(p)];
        table
    }

    fn body(table: Table) -> Document {
        let mut doc = Document::new();
        doc.body = vec![Arc::new(Block::Table(table))];
        doc
    }

    fn annotation(pdf: &Pdf) -> Dict<'_> {
        let links = pdf.pages()[0].raw().get::<Array>(b"Annots").unwrap();
        let [link] = links.iter::<Dict>().collect::<Vec<_>>().try_into().expect("one turned link");
        link
    }

    fn bounds(pdf: &Pdf) -> [f32; 4] {
        annotation(pdf).get::<Array>(b"Rect").unwrap().iter::<f32>().collect::<Vec<_>>().try_into().unwrap()
    }

    #[test]
    fn one_link_over_upright_characters_is_one_annotation() {
        let mut table = table("日本語", 100.0, false, 120.0);
        table.rows[0].cells[0].props.text_direction = TextDirection::Down;
        let doc = body(table);
        for tagged in [false, true] {
            let pdf = Pdf::new(export(&doc, &PdfOptions { tagged, ..Default::default() }).unwrap()).unwrap();
            let [x0, y0, x1, y1] = bounds(&pdf);
            // One annotation (checked by `annotation`) covering all three characters in a column.
            assert!(y1 - y0 > 2.0 * (x1 - x0), "tagged {tagged}: {x0}, {y0}, {x1}, {y1}");
        }
    }

    #[test]
    fn turned_link_follows_character_scale() {
        let opts = PdfOptions::default();
        let height = |scale| {
            let doc = body(table("W", scale, false, 120.0));
            let pdf = Pdf::new(export(&doc, &opts).unwrap()).unwrap();
            let [_, y0, _, y1] = bounds(&pdf);
            y1 - y0
        };
        let normal = height(100.0);
        let wide = height(200.0);
        assert!((wide - 2.0 * normal).abs() < 0.05, "100%: {normal}, 200%: {wide}");
    }

    #[test]
    fn turned_link_reaches_the_wider_visually_last_rtl_glyph() {
        let doc = body(table("שיי", 100.0, true, 120.0));
        let opts = PdfOptions::default();
        let lay = layout(&doc, &mut LayoutCache::new(), &opts.layout_options());
        let page = &lay.pages[0];
        let shown = ItemDisplay::new(&doc, page);
        let draws: Vec<_> = page.items.iter().flat_map(|it| shown.draws(it, &opts.display_options())).collect();
        fn linked_run(draws: &[Draw]) -> Option<&Draw> {
            draws.iter().find_map(|d| match d {
                Draw::Glyphs { link: Some(_), .. } => Some(d),
                Draw::Clip { items, .. } | Draw::Turned { items, .. } => linked_run(items),
                _ => None,
            })
        }
        let Some(Draw::Glyphs { face, size, glyphs, .. }) = linked_run(&draws) else { panic!("expected a linked glyph run") };
        let first = glyphs.first().unwrap();
        let last = glyphs.last().unwrap();
        let advance = |glyph| face.advance(glyph) as f32 * size / face.upem as f32;
        assert!(first.1 > last.1 && advance(first.0) > advance(last.0), "fixture needs different visual edges: {glyphs:?}");
        let pdf = Pdf::new(export_layout(&doc, &lay, &opts).unwrap()).unwrap();
        let [_, y0, _, y1] = bounds(&pdf);
        let expected = first.1 + advance(first.0) - last.1;
        assert!((y1 - y0 - expected).abs() < 0.05, "hit box spans {}, glyphs need {expected}", y1 - y0);
    }

    #[test]
    fn turned_link_is_limited_by_its_exact_height_cell() {
        let doc = body(table("W", 100.0, false, 1.0));
        let opts = PdfOptions::default();
        let lay = layout(&doc, &mut LayoutCache::new(), &opts.layout_options());
        let page = &lay.pages[0];
        let cell = page
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Cell { rect, clip: true, .. } => Some(rect),
                _ => None,
            })
            .unwrap();
        for tagged in [false, true] {
            let pdf = Pdf::new(export_layout(&doc, &lay, &PdfOptions { tagged, ..opts.clone() }).unwrap()).unwrap();
            let [x0, y0, x1, y1] = bounds(&pdf);
            assert!(x0 < x1 && y0 < y1, "the visible part remains clickable");
            let clip = cell.expand(0.05);
            assert!(
                clip.contains(wordcraft_geom::Point::new(x0, page.h - y1)) && clip.contains(wordcraft_geom::Point::new(x1, page.h - y0)),
                "tagged={tagged}: {cell:?} does not clip {x0}, {}, {x1}, {}",
                page.h - y1,
                page.h - y0
            );
        }
    }

    fn in_rotated_text_box(table: Table, degrees: f32, flip_h: bool) -> Document {
        use wordcraft_doc::para::{Anchor, Float, ShapeKind, Wrap};

        let mut doc = Document::new();
        let part = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![Arc::new(Block::Table(table))]);
        let textbox = InlineObject::Shape {
            kind: ShapeKind::TextBox,
            w: 180.0,
            h: 175.0,
            fill: None,
            stroke: None,
            stroke_width: 0.0,
            float: Float {
                wrap: Wrap::InFrontOfText,
                h_rel: Anchor::Page,
                v_rel: Anchor::Page,
                x: 125.0,
                y: 170.0,
                rot: degrees,
                flip_h,
                ..Default::default()
            },
            story: Some(part),
            freeform: None,
            effects: Default::default(),
            extra: Default::default(),
        };
        let mut anchor = Paragraph::with_text("Anchor", CharProps::default());
        anchor.insert_object(0, textbox, &CharProps::default()).unwrap();
        doc.body = vec![para_block(anchor)];
        doc
    }

    #[test]
    fn turned_link_in_a_rotated_text_box_owns_its_marked_text() {
        let doc = in_rotated_text_box(table("Read inside", 100.0, false, 120.0), 30.0, false);
        let opts = PdfOptions { tagged: true, ..Default::default() };
        let lay = layout(&doc, &mut LayoutCache::new(), &opts.layout_options());
        let page = &lay.pages[0];
        let shown = ItemDisplay::new(&doc, page);
        fn has_turn(draws: &[Draw]) -> bool {
            draws.iter().any(|d| match d {
                Draw::Turned { .. } => true,
                Draw::Clip { items, .. } => has_turn(items),
                _ => false,
            })
        }
        assert!(
            page.items
                .iter()
                .flat_map(|it| shown.draws(it, &opts.display_options()))
                .any(|draw| { matches!(draw, Draw::Rotated { items, .. } if has_turn(&items)) }),
            "fixture needs a turned cell inside a rotation"
        );

        let pdf = Pdf::new(export_layout(&doc, &lay, &opts).unwrap()).unwrap();
        let link = annotation(&pdf);
        let parent = link.get::<i32>(b"StructParent").unwrap();
        let struct_tree = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap().get::<Dict>(b"StructTreeRoot").unwrap();
        let parents: Vec<_> = struct_tree.get::<Dict>(b"ParentTree").unwrap().get::<Array>(b"Nums").unwrap().iter::<Object>().collect();
        let group = parents
            .as_chunks::<2>()
            .0
            .iter()
            .find_map(|entry| match entry {
                [Object::Number(key), Object::Dict(group)] if key.as_i64() == i64::from(parent) => Some(group),
                _ => None,
            })
            .unwrap();
        assert_eq!(group.get::<Name>(b"S").unwrap().as_ref(), b"Link");
        let children: Vec<_> = group.get::<Array>(b"K").unwrap().iter::<Object>().collect();
        assert!(children.iter().any(|k| matches!(k, Object::Number(_))), "the link must contain the text's marked content");
        assert!(children.iter().any(|k| matches!(k, Object::Dict(obj) if obj.get::<Dict>(b"Obj").and_then(|o| o.obj_id()) == link.obj_id())));
        let mut ancestor = group.clone();
        for role in ["P", "TD", "TR", "Table", "Sect"] {
            ancestor = ancestor.get::<Dict>(b"P").unwrap();
            assert_eq!(ancestor.get::<Name>(b"S").unwrap().as_str(), role);
        }
    }

    #[test]
    fn adjacent_turned_links_use_separate_hit_quads_when_rotated() {
        use hayro_syntax::object::String as PdfString;

        const NEIGHBOR: &str = "https://example.invalid/neighbor";
        let props = |target: &str| CharProps { size: Some(12.0), font: Some("Arial".into()), link: Some(target.into()), ..Default::default() };
        let mut text = Paragraph::with_text("A", props(URL));
        text.insert_text(text.len(), "B", &props(NEIGHBOR)).unwrap();
        let mut table = table("", 100.0, false, 120.0);
        table.rows[0].cells[0].blocks = vec![para_block(text)];

        let contains = |[x0, y0, x1, y1]: [f32; 4], [x, y]: [f32; 2]| x0 < x && x < x1 && y0 < y && y < y1;
        let inside_quad = |quad: [[f32; 2]; 4], [x, y]: [f32; 2]| {
            let sides = std::array::from_fn::<_, 4, _>(|i| {
                let [x0, y0] = quad[i];
                let [x1, y1] = quad[(i + 1) % 4];
                (x1 - x0) * (y - y0) - (y1 - y0) * (x - x0)
            });
            sides.iter().all(|&n| n > 0.0)
        };
        for (angle, flip_h) in [(0.0, false), (90.0, false), (45.0, false), (45.0, true)] {
            let doc = in_rotated_text_box(table.clone(), angle, flip_h);
            for tagged in [false, true] {
                let pdf = Pdf::new(export(&doc, &PdfOptions { tagged, ..Default::default() }).unwrap()).unwrap();
                let annots = pdf.pages()[0].raw().get::<Array>(b"Annots").unwrap();
                let [first, second] = annots.iter::<Dict>().collect::<Vec<_>>().try_into().expect("two links");
                let links = [first, second];
                let bounds = links.each_ref().map(|a| a.get::<Array>(b"Rect").unwrap().iter::<f32>().collect::<Vec<_>>().try_into().unwrap());
                let quads = links.each_ref().map(|a| {
                    a.get::<Array>(b"QuadPoints").map(|q| {
                        let [a, b, c, d, e, f, g, h]: [f32; 8] = q.iter::<f32>().collect::<Vec<_>>().try_into().expect("one quadrilateral");
                        [[a, b], [c, d], [e, f], [g, h]]
                    })
                });
                for (i, target) in [URL, NEIGHBOR].into_iter().enumerate() {
                    let uri = links[i].get::<Dict>(b"A").unwrap().get::<PdfString>(b"URI").unwrap();
                    assert_eq!(uri.as_ref(), target.as_bytes());
                    let [x0, y0, x1, y1] = bounds[i];
                    let center = [(x0 + x1) * 0.5, (y0 + y1) * 0.5];
                    assert_eq!(contains(bounds[1 - i], center), angle == 45.0);
                    if angle == 45.0 {
                        assert!(inside_quad(quads[i].expect("diagonal hit quad"), center));
                        assert!(!inside_quad(quads[1 - i].expect("neighbor hit quad"), center));
                    } else {
                        assert!(quads[i].is_none(), "right-angle text needs only a rectangle");
                    }
                }
            }
        }
    }
}

#[test]
fn inline_chart_is_a_figure_with_its_text_inside_it() {
    use wordcraft_doc::graphic::{Graphic, GraphicItem, GraphicKind, TextAlign};
    use wordcraft_doc::props::Rgb;
    let items = vec![GraphicItem::Text {
        rect: [0.0, 0.0, 216.0, 20.0],
        text: "Q1".into(),
        size: 10.0,
        color: Rgb::BLACK,
        bold: false,
        align: TextAlign::Center,
        font: None,
        angle: 0.0,
    }];
    let graphic = Graphic { kind: GraphicKind::Chart, items, ..Default::default() };
    let obj = InlineObject::Graphic { w: 216.0, h: 144.0, alt: "Sales by quarter".into(), float: Default::default(), graphic: Arc::new(graphic) };
    let mut d = Document::from_text("Chart");
    d.insert_object(&wordcraft_doc::Pos::body(0, 0), obj, &Default::default()).unwrap();
    let raw = |tagged| String::from_utf8_lossy(&export(&d, &PdfOptions { tagged, compress: false, ..Default::default() }).unwrap()).into_owned();
    assert!(raw(true).contains("/Figure"), "tagged chart is a figure");
    assert!(!raw(false).contains("/Figure"));
}

#[test]
fn chart_without_alt_text_is_a_figure_called_chart() {
    use wordcraft_doc::graphic::{Graphic, GraphicItem, GraphicKind, PathSeg};
    let segs = vec![PathSeg::Move(1.0, 1.0), PathSeg::Line(50.0, 50.0)];
    let items = vec![GraphicItem::Path { segs, fill: None, stroke: Some(wordcraft_doc::props::Rgb::BLACK), stroke_width: 1.0 }];
    let graphic = Graphic { kind: GraphicKind::Chart, items, ..Default::default() };
    let obj = InlineObject::Graphic { w: 216.0, h: 144.0, alt: String::new(), float: Default::default(), graphic: Arc::new(graphic) };
    let mut d = Document::from_text("Chart");
    d.insert_object(&wordcraft_doc::Pos::body(0, 0), obj, &Default::default()).unwrap();
    let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { tagged: true, compress: false, ..Default::default() }).unwrap()).into_owned();
    assert!(raw.contains("/Alt(chart)"), "no chart alt text");
    assert!(!raw.contains("/Alt(picture)"));
}

/// A 25 mm square EMF with a red rectangle over its right half (device units 0.04 per 0.01 mm).
fn red_right_half_emf() -> Vec<u8> {
    fn rec(typ: u32, payload: &[u8]) -> Vec<u8> {
        let mut v = typ.to_le_bytes().to_vec();
        v.extend(((8 + payload.len()) as u32).to_le_bytes());
        v.extend(payload);
        v
    }
    let le32 = |vals: &[i32]| -> Vec<u8> { vals.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let mut h = vec![0u8; 88];
    h[0..4].copy_from_slice(&1u32.to_le_bytes());
    h[4..8].copy_from_slice(&88u32.to_le_bytes());
    h[8..24].copy_from_slice(&le32(&[0, 0, 100, 100]));
    h[24..40].copy_from_slice(&le32(&[0, 0, 2500, 2500]));
    h[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
    h[72..88].copy_from_slice(&le32(&[1000, 1000, 250, 250]));
    [h, rec(39, &le32(&[1, 0, 0x0000_00FF, 0])), rec(37, &le32(&[1])), rec(43, &le32(&[50, 0, 100, 100])), rec(14, &[0; 12])].concat()
}

#[test]
fn metafile_pictures_are_drawn_as_vector_paths() {
    let mut d = Document::new();
    let media = d.add_media(red_right_half_emf(), "emf");
    let mut p = Paragraph::with_text("Figure: ", CharProps::default());
    let n = p.len();
    p.insert_object(
        n,
        InlineObject::Image {
            media,
            w: 70.0,
            h: 70.0,
            alt: "red".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    d.body = vec![para_block(p)];
    let bytes = export(&d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap();
    let raw = String::from_utf8_lossy(&bytes);
    assert!(raw.contains("1 0 0 rg"), "the red rectangle is filled as a path");
    assert!(!raw.contains("0.8156"), "the grey placeholder box is not drawn");
}

/// #1899: a picture cropped to a sliver of its source (3% across here) is drawn at that sliver's
/// size, bitmap or metafile: the source spans 1/0.03 frames, not at most 20 (the old 5% floor).
#[test]
fn a_crop_keeping_a_sliver_draws_the_source_that_much_wider() {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    /// The widest image and the widest fill drawn, in page units.
    #[derive(Default)]
    struct Widest(f64, f64);
    impl Device<'_> for Widest {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, path: &kurbo::BezPath, transform: kurbo::Affine, _: &Paint<'_>, mode: &PathDrawMode) {
            if matches!(mode, PathDrawMode::Fill(_)) {
                self.1 = self.1.max(kurbo::Shape::bounding_box(&(transform * path.clone())).width());
            }
        }
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn draw_glyph(&mut self, _: &Glyph<'_>, _: kurbo::Affine, _: kurbo::Affine, _: &Paint<'_>, _: &GlyphDrawMode) {}
        fn draw_image(&mut self, _: Image<'_, '_>, transform: kurbo::Affine) {
            self.0 = self.0.max(transform.as_coeffs()[0].abs());
        }
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let widest = |bytes: Vec<u8>, ext: &str, crop: [f32; 4]| {
        let mut d = Document::new();
        let media = d.add_media(bytes, ext);
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Image { media, w: 70.0, h: 70.0, alt: String::new(), float: Default::default(), crop, fx: Default::default(), ole: None },
            &CharProps::default(),
        )
        .unwrap();
        d.body = vec![para_block(p)];
        let pdf = Pdf::new(export(&d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap()).expect("parse");
        let cache = InterpreterCache::new();
        let mut w = Widest::default();
        for page in pdf.pages().iter() {
            let mut ctx =
                Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
            interpret_page(page, &mut ctx, &mut w);
        }
        w
    };
    let sliver = [0.47, 0.0, 0.5, 0.0];
    // The bitmap: the whole image drawn behind the frame's clip.
    let (whole, cropped) = (widest(png(), "png", [0.0; 4]).0, widest(png(), "png", sliver).0);
    assert!(whole > 0.0 && (cropped / whole - 1.0 / 0.03).abs() < 0.5, "png: {whole} → {cropped}");
    // The metafile: its red right half, a filled path.
    let (whole, cropped) = (widest(red_right_half_emf(), "emf", [0.0; 4]).1, widest(red_right_half_emf(), "emf", sliver).1);
    assert!(whole > 0.0 && (cropped / whole - 1.0 / 0.03).abs() < 0.5, "emf: {whole} → {cropped}");
}

/// A JPEG whose headers say progressive (SOF2, a DC-only first scan) and `w` × `h`, its three
/// components unsubsampled, with no pixel data that size.
fn progressive_jpeg_header(w: u16, h: u16) -> Vec<u8> {
    let mut jpeg =
        wordcraft_geom::picture::encode_format(&image::DynamicImage::from(image::RgbImage::new(16, 16).clone()), image::ImageFormat::Jpeg).unwrap();
    let sof = jpeg.windows(2).position(|m| m == [0xFF, 0xC0]).unwrap();
    jpeg[sof + 1] = 0xC2;
    jpeg[sof + 5..sof + 7].copy_from_slice(&h.to_be_bytes());
    jpeg[sof + 7..sof + 9].copy_from_slice(&w.to_be_bytes());
    for c in 0..3 {
        jpeg[sof + 11 + 3 * c] = 0x11;
    }
    let sos = jpeg.windows(2).position(|m| m == [0xFF, 0xDA]).unwrap();
    let n = usize::from(jpeg[sos + 4]);
    jpeg[sos + 6 + 2 * n] = 0;
    jpeg
}

/// #3644: a progressive JPEG's coefficients count toward the budget, beside its output.
#[test]
fn progressive_jpeg_coefficients_count_toward_the_image_budget() {
    assert!(wordcraft_geom::decode_fits(7900, 7900, wordcraft_geom::MAX_DECODED_BYTES));
    assert!(load_image(&Arc::new(progressive_jpeg_header(7900, 7900)), PicFx::default()).is_none());
    let baseline =
        wordcraft_geom::picture::encode_format(&image::DynamicImage::from(image::RgbImage::new(64, 64).clone()), image::ImageFormat::Jpeg).unwrap();
    assert!(load_image(&Arc::new(baseline), PicFx::default()).is_some(), "other JPEGs still embed");
}

/// #1502: an inline picture's Figure carries its own alt text, not the "picture" fallback.
#[test]
fn inline_picture_figure_keeps_its_alt_text() {
    let raw = |alt: &str| {
        let mut d = Document::new();
        let media = d.add_media(red_right_half_emf(), "emf");
        let mut p = Paragraph::with_text("Figure: ", CharProps::default());
        let n = p.len();
        let obj = InlineObject::Image {
            media,
            w: 70.0,
            h: 70.0,
            alt: alt.into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        p.insert_object(n, obj, &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap()).into_owned()
    };
    let with = raw("Blue rectangle used as test image");
    assert!(with.contains("/Alt(Blue rectangle used as test image)"), "inline alt text lost");
    assert!(!with.contains("/Alt(picture)"));
    assert!(raw("").contains("/Alt(picture)"), "no alt text keeps the fallback");
}

/// A tagged PDF of one picture in a paragraph, placed by `float`, with alt text "A red square".
fn tagged_picture_pdf(float: wordcraft_doc::para::Float) -> String {
    let mut d = Document::new();
    let media = d.add_media(red_right_half_emf(), "emf");
    let mut p = Paragraph::with_text("Figure: ", CharProps::default());
    let n = p.len();
    let obj = InlineObject::Image { media, w: 70.0, h: 70.0, alt: "A red square".into(), float, crop: [0.0; 4], fx: Default::default(), ole: None };
    p.insert_object(n, obj, &CharProps::default()).unwrap();
    d.body = vec![para_block(p)];
    String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap()).into_owned()
}

/// A picture marked decorative is an artifact in tagged PDF, inline, rotated or floating, so
/// screen readers skip it; the same picture not marked decorative stays a Figure with its alt text.
#[test]
fn decorative_pictures_are_artifacts_not_figures() {
    use wordcraft_doc::para::{AltText, Anchor, Float, Wrap};
    let decorative = AltText { decorative: true, ..Default::default() };
    let floating = Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 200.0, ..Default::default() };
    let cases = [
        ("inline", Float::default()),
        ("rotated inline", Float { rot: 30.0, ..Default::default() }),
        // Turned with no room kept for it: drawn cut at its line (a clip), still tagged.
        ("bare turned inline", Float { rot: 45.0, bare_turn: true, ..Default::default() }),
        ("floating", floating.clone()),
        ("rotated floating", Float { rot: 30.0, ..floating }),
    ];
    for (name, float) in cases {
        let plain = tagged_picture_pdf(float.clone());
        assert!(plain.contains("/Alt(A red square)"), "{name}: a described picture is a Figure with its alt text");
        let raw = tagged_picture_pdf(Float { alt: decorative.clone(), ..float });
        assert!(!raw.contains("/Alt("), "{name}: a decorative picture has no Figure and no alt text");
        assert!(raw.contains("1 0 0 rg"), "{name}: the decorative picture is still drawn");
    }
}

#[test]
fn margin_line_numbers_are_drawn_without_entering_the_tag_tree() {
    use hayro_syntax::object::{Array, Dict, Name};
    use wordcraft_doc::section::LineNumbering;

    fn paragraph_count(dict: &Dict<'_>) -> usize {
        let is_paragraph = usize::from(dict.get::<Name<'_>>(b"S").is_some_and(|name| name.as_str() == "P"));
        let children = if let Some(kids) = dict.get::<Array<'_>>(b"K") {
            kids.iter::<Dict<'_>>().map(|kid| paragraph_count(&kid)).sum()
        } else {
            dict.get::<Dict<'_>>(b"K").map_or(0, |kid| paragraph_count(&kid))
        };
        is_paragraph + children
    }

    let mut doc = Document::from_text("Opening paragraph\nFollowing paragraph");
    doc.last_section.line_numbers = Some(LineNumbering { start: 71, ..Default::default() });
    let bytes = export(&doc, &PdfOptions { tagged: true, compress: false, ..Default::default() }).unwrap();
    let artifacts = extract_text_mode(&bytes, TextExtractionMode::Artifacts).concat();
    assert!(artifacts.contains("71") && artifacts.contains("72"), "both numbers draw as artifacts: {artifacts}");
    let tagged = extract_text_mode(&bytes, TextExtractionMode::Tagged).concat();
    assert!(tagged.contains("Opening paragraph") && tagged.contains("Following paragraph"), "{tagged}");
    assert!(!tagged.contains("71") && !tagged.contains("72"), "line numbers stay out of tagged text: {tagged}");
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let catalog = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()).unwrap();
    let tree = catalog.get::<Dict<'_>>(b"StructTreeRoot").unwrap();
    assert_eq!(paragraph_count(&tree), doc.body.len(), "only the document's paragraphs enter the structure tree");
}

#[test]
fn continued_footnote_notice_stays_in_tagged_text() {
    let mut doc = Document::from_text(&"Body text line.\n".repeat(16));
    let note = Paragraph::with_text(&"A long footnote that runs on and on. ".repeat(100), CharProps::default());
    let id = doc.add_part(wordcraft_doc::PartKind::Footnote, vec![para_block(note)]);
    doc.insert_object(
        &wordcraft_doc::Pos::body(4, 4),
        InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id, custom: String::new() },
        &CharProps::default(),
    )
    .unwrap();
    let notice = Paragraph::with_text("Continued on the next page", CharProps::default());
    doc.footnote_separators.continuation_notice = Some(vec![para_block(notice)]);

    let bytes = export(&doc, &PdfOptions { tagged: true, ..Default::default() }).unwrap();
    let tagged = extract_text_mode(&bytes, TextExtractionMode::Tagged);
    assert!(tagged.iter().any(|page| page.contains("Continued on the next page")), "{tagged:?}");
}

/// #5534 review: a floating picture or text box in front of the text is drawn after the shaded
/// paragraph below its anchor, so the shading doesn't cover it, but a tagged PDF still reads it
/// (the picture's Figure, the box's section) right after its anchor paragraph, not after the
/// rest of the page.
#[test]
fn a_floating_object_is_read_after_its_anchor_though_drawn_over_the_text_below() {
    use hayro_syntax::object::{Dict, Name, Object};
    use wordcraft_doc::para::{Anchor, Float, ShapeKind, Wrap};
    // The marked content in a structure element: its ids number the content in drawing order.
    fn marked(o: Object<'_>, out: &mut Vec<i64>) {
        match o {
            Object::Number(n) => out.push(n.as_i64()),
            Object::Array(a) => a.iter::<Object>().for_each(|o| marked(o, out)),
            Object::Dict(d) => match (d.get::<Object>(b"MCID"), d.get::<Object>(b"K")) {
                (Some(id), _) | (None, Some(id)) => marked(id, out),
                (None, None) => {}
            },
            _ => {}
        }
    }
    let shaded = |text: &str| {
        let mut p = Paragraph::with_text(text, CharProps::default());
        p.props.shading = Some(wordcraft_doc::Rgb(0xEE, 0xEE, 0xEE));
        p
    };
    let float = Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 100.0, y: 4.0, ..Default::default() };
    for (name, text_box, expected) in [("picture", false, ["P", "Div", "P"]), ("text box", true, ["P", "Sect", "P"])] {
        let mut d = Document::new();
        let object = if text_box {
            let mut inside = Paragraph::with_text("Inside", CharProps::default());
            let picture = InlineObject::Image {
                media: d.add_media(png(), "png"),
                w: 8.0,
                h: 4.0,
                alt: "Swatch".into(),
                float: Float::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            };
            inside.insert_object(inside.len(), picture, &CharProps::default()).unwrap();
            let blocks = vec![para_block(inside), para_block(Paragraph::with_text("Second line", CharProps::default()))];
            let story = d.add_part(wordcraft_doc::PartKind::TextBox, blocks);
            InlineObject::Shape {
                kind: ShapeKind::TextBox,
                w: 120.0,
                h: 60.0,
                fill: None,
                stroke: None,
                stroke_width: 0.0,
                float: float.clone(),
                story: Some(story),
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            }
        } else {
            let media = d.add_media(red_right_half_emf(), "emf");
            InlineObject::Image {
                media,
                w: 70.0,
                h: 70.0,
                alt: "A red square".into(),
                float: float.clone(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            }
        };
        let mut first = shaded("Anchor");
        first.insert_object(0, object, &CharProps::default()).unwrap();
        d.body = vec![para_block(first), para_block(shaded("After"))];
        let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
        let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
        let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap().get::<Dict>(b"StructTreeRoot").unwrap();
        let mut tops: Vec<Dict> = match root.get::<Object>(b"K") {
            Some(Object::Array(a)) => a.iter::<Dict>().collect(),
            Some(Object::Dict(d)) => vec![d],
            _ => Vec::new(),
        };
        // A document element holding them all is looked through.
        while let [only] = tops.as_slice()
            && only.get::<Name>(b"S").is_some_and(|s| s.as_str() == "Document")
        {
            tops = match only.get::<Object>(b"K") {
                Some(Object::Array(a)) => a.iter::<Dict>().collect(),
                Some(Object::Dict(d)) => vec![d],
                _ => Vec::new(),
            };
        }
        let read: Vec<(String, Vec<i64>)> = tops
            .iter()
            .map(|e| {
                let mut ids = Vec::new();
                if let Some(k) = e.get::<Object>(b"K") {
                    marked(k, &mut ids);
                }
                (e.get::<Name>(b"S").map(|s| s.as_str().to_string()).unwrap_or_default(), ids)
            })
            .collect();
        let names: Vec<&str> = read.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(names, expected, "{name}: three elements: {read:?}");
        if text_box {
            let children = tops[1].get::<hayro_syntax::object::Array>(b"K").unwrap();
            let roles: Vec<_> = children.iter::<Dict>().map(|d| d.get::<Name>(b"S").unwrap().as_str().to_owned()).collect();
            assert_eq!(roles, ["P", "Div", "P"], "the paragraphs and picture belong to the same box");
        }
        // The second element read is the object's: it is drawn after the third, the paragraph below.
        let (object, after) = (&read[1].1, &read[2].1);
        assert!(
            !object.is_empty() && !after.is_empty() && object.iter().min() > after.iter().max(),
            "{name}: read after its anchor paragraph, drawn after the paragraph below it: {read:?}"
        );
    }
}

/// A row of exact height cuts its cell's lines (one clip around them): text and a picture in
/// it are tagged as they are in a row that fits, the text as the paragraph's, the picture as a
/// Figure with its alt text.
#[test]
fn a_clipped_cell_tags_its_text_and_picture() {
    let raw = |exact: bool| {
        let mut d = Document::new();
        let media = d.add_media(red_right_half_emf(), "emf");
        let mut p = Paragraph::with_text("Cell text ", CharProps::default());
        let n = p.len();
        let obj = InlineObject::Image {
            media,
            w: 70.0,
            h: 70.0,
            alt: "A red square".into(),
            float: Default::default(),
            crop: [0.0; 4],
            ole: None,
            fx: Default::default(),
        };
        p.insert_object(n, obj, &CharProps::default()).unwrap();
        let mut t = Table::new(1, 1, 300.0);
        t.rows[0].cells[0].blocks = vec![para_block(p)];
        if exact {
            t.rows[0].props.height = Some(30.0);
            t.rows[0].props.height_rule = wordcraft_doc::props::HeightRule::Exact;
        }
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::with_text("Below", CharProps::default()))];
        String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap()).into_owned()
    };
    let (fits, cut) = (raw(false), raw(true));
    assert!(cut.contains("/Alt(A red square)"), "the picture in the cut cell is a Figure with its alt text");
    // The same marked content either way: the cut cell's text is not dropped as an artifact.
    assert_eq!(cut.matches("/MCID").count(), fits.matches("/MCID").count());
    assert_eq!(cut.matches("/S/P").count(), fits.matches("/S/P").count());
}

/// In a rotated group, each picture is tagged on its own: the decorative one is an artifact, the
/// other stays a Figure with its alt text.
#[test]
fn rotated_group_tags_each_picture_on_its_own() {
    use wordcraft_doc::para::{AltText, Float, GroupChild};
    let mut d = Document::new();
    let media = d.add_media(red_right_half_emf(), "emf");
    let picture = |alt: &str, float: Float| InlineObject::Image {
        media: media.clone(),
        w: 70.0,
        h: 70.0,
        alt: alt.into(),
        float,
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    let decorative = Float { alt: AltText { decorative: true, ..Default::default() }, ..Default::default() };
    let group = InlineObject::Group {
        w: 160.0,
        h: 70.0,
        float: Float { rot: 30.0, ..Default::default() },
        ch_w: 160.0,
        ch_h: 70.0,
        children: vec![
            GroupChild { x: 0.0, y: 0.0, obj: picture("A decorative border", decorative) },
            GroupChild { x: 90.0, y: 0.0, obj: picture("A red square", Float::default()) },
        ],
        canvas: None,
    };
    let mut p = Paragraph::with_text("Group: ", CharProps::default());
    let n = p.len();
    p.insert_object(n, group, &CharProps::default()).unwrap();
    d.body = vec![para_block(p)];
    let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap()).into_owned();
    assert!(raw.contains("/Alt(A red square)"), "the picture not marked decorative is a Figure with its alt text");
    assert!(!raw.contains("A decorative border"), "the decorative picture has no Figure and no alt text");
    assert_eq!(raw.matches("/Alt(").count(), 1, "one Figure, for the picture not marked decorative");
}

/// An EMF file of the given records, with a 25 mm frame and 1000 device pixels across (0.04 per 0.01 mm).
fn emf_file(records: &[Vec<u8>]) -> Vec<u8> {
    let le32 = |vals: &[i32]| -> Vec<u8> { vals.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let body = records.concat();
    let mut h = vec![0u8; 88];
    h[0..4].copy_from_slice(&1u32.to_le_bytes());
    h[4..8].copy_from_slice(&88u32.to_le_bytes());
    h[8..24].copy_from_slice(&le32(&[0, 0, 100, 100]));
    h[24..40].copy_from_slice(&le32(&[0, 0, 2500, 2500]));
    h[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
    h[72..88].copy_from_slice(&le32(&[1000, 1000, 250, 250]));
    [h, body].concat()
}

/// One EMF record of the given type with little-endian i32 fields.
fn emf_rec(typ: u32, fields: &[i32]) -> Vec<u8> {
    let mut v = typ.to_le_bytes().to_vec();
    let payload: Vec<u8> = fields.iter().flat_map(|f| f.to_le_bytes()).collect();
    v.extend(((8 + payload.len()) as u32).to_le_bytes());
    v.extend(payload);
    v
}

/// The PDF of a document holding one 70 pt metafile picture, uncompressed.
fn metafile_pdf(emf: Vec<u8>) -> String {
    String::from_utf8_lossy(&metafile_pdf_bytes(emf)).into_owned()
}

fn metafile_pdf_bytes(emf: Vec<u8>) -> Vec<u8> {
    export(&metafile_doc(emf), &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap()
}

/// The uncompressed PDF of a document holding one 70 pt metafile picture, and the picture's box
/// on the first page in PDF space (points, y up).
fn metafile_pdf_and_box(emf: Vec<u8>) -> (Vec<u8>, kurbo::Rect) {
    let d = metafile_doc(emf);
    let bytes = export(&d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap();
    let lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &lay.pages[0];
    let h = f64::from(page.h);
    let r = wordcraft_layout::display::page_display(&d, page, &DisplayOptions::default())
        .into_iter()
        .find_map(|item| if let Draw::Image { rect, .. } = item { Some(rect) } else { None })
        .expect("the picture is laid out");
    let (x, y, w, ph) = (f64::from(r.x), f64::from(r.y), f64::from(r.w), f64::from(r.h));
    (bytes, kurbo::Rect::new(x, h - y - ph, x + w, h - y))
}

/// The right half of a box.
fn right_half(r: kurbo::Rect) -> kurbo::Rect {
    kurbo::Rect::new((r.x0 + r.x1) / 2.0, r.y0, r.x1, r.y1)
}

/// Whether two boxes have the same edges, to within half a point.
fn same_box(a: kurbo::Rect, b: kurbo::Rect) -> bool {
    [a.x0 - b.x0, a.y0 - b.y0, a.x1 - b.x1, a.y1 - b.y1].iter().all(|d| d.abs() < 0.5)
}

fn metafile_doc(emf: Vec<u8>) -> Document {
    let mut d = Document::new();
    let media = d.add_media(emf, "emf");
    let mut p = Paragraph::with_text("Figure: ", CharProps::default());
    let n = p.len();
    p.insert_object(
        n,
        InlineObject::Image {
            media,
            w: 70.0,
            h: 70.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    d.body = vec![para_block(p)];
    d
}

/// #6636: an EMF+ only file whose EmfPlusDrawImage draws a 32bppPARGB bitmap: the bitmap is
/// embedded as an image, and the page draws it into the EmfPlusDrawImage rectangle.
#[test]
fn emf_plus_only_bitmap_is_embedded() {
    let plus_rec = |typ: u16, flags: u16, data: &[u8]| {
        let mut v = typ.to_le_bytes().to_vec();
        v.extend(flags.to_le_bytes());
        v.extend(((12 + data.len()) as u32).to_le_bytes());
        v.extend((data.len() as u32).to_le_bytes());
        v.extend(data);
        v
    };
    let le32 = |vals: &[i32]| -> Vec<u8> { vals.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let header = plus_rec(0x4001, 0, &le32(&[0xDBC0_1002_u32 as i32, 1, 96, 96]));
    let mut image = le32(&[0xDBC0_1002_u32 as i32, 1, 2, 2, 8, 0x000E_200B, 0]);
    image.extend([0u8, 0, 255, 255].repeat(4));
    let object = plus_rec(0x4008, 0x0500, &image);
    let mut draw = le32(&[-1, 2]);
    draw.extend([0.0f32, 0.0, 2.0, 2.0, 50.0, 0.0, 50.0, 100.0].iter().flat_map(|v| v.to_le_bytes()));
    let draw = plus_rec(0x401A, 0, &draw);
    let mut comment = 0x2B46_4D45u32.to_le_bytes().to_vec();
    comment.extend([header, object, draw, plus_rec(0x4002, 0, &[])].concat());
    let mut rec = 70u32.to_le_bytes().to_vec();
    rec.extend(((12 + comment.len()) as u32).to_le_bytes());
    rec.extend((comment.len() as u32).to_le_bytes());
    rec.extend(comment);
    let (bytes, pic) = metafile_pdf_and_box(emf_file(&[rec, emf_rec(14, &[0; 3])]));
    let images = pdf_images(&bytes);
    assert!(images.iter().any(|(w, h, ..)| (*w, *h) == (2, 2)), "the 2 × 2 bitmap is embedded");
    let drawn = pdf_drawn_images(&bytes);
    assert!(
        drawn.iter().any(|&(w, h, r)| (w, h) == (2, 2) && same_box(r, right_half(pic))),
        "the page draws the bitmap over the right half of the picture at {pic:?}: {drawn:?}"
    );
    assert!(!String::from_utf8_lossy(&bytes).contains("0.8156"), "the gray placeholder box is not drawn");
}

/// #6636: an EMF+ only file whose EmfPlusDrawImage draws a bitmap in PixelFormat32bppARGB,
/// 24bppRGB or 32bppRGB, or a compressed PNG or JPEG bitmap: the bitmap is embedded as an image,
/// and the page draws it into the EmfPlusDrawImage rectangle.
#[test]
fn emf_plus_only_bitmap_formats_are_embedded() {
    let plus_rec = |typ: u16, flags: u16, data: &[u8]| {
        let mut v = typ.to_le_bytes().to_vec();
        v.extend(flags.to_le_bytes());
        v.extend(((12 + data.len()) as u32).to_le_bytes());
        v.extend((data.len() as u32).to_le_bytes());
        v.extend(data);
        v
    };
    let le32 = |vals: &[i32]| -> Vec<u8> { vals.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let encoded = |png: bool| {
        let red = [255u8, 0, 0].repeat(15);
        if png {
            let img = image::RgbImage::from_raw(5, 3, red).unwrap();
            wordcraft_geom::picture::encode_png(&image::DynamicImage::from(img)).unwrap()
        } else {
            wordcraft_geom::picture::encode_jpeg(&red, 5, 3, 100).unwrap()
        }
    };
    // Name, width, height, stride, pixel format, bitmap type (0 pixels, 1 compressed) and data.
    let cases: [(&str, i32, i32, i32, u32, i32, Vec<u8>); 5] = [
        ("32bppARGB", 2, 2, 8, 0x0026_200A, 0, [0u8, 0, 255, 255].repeat(4)),
        ("24bppRGB", 2, 2, 8, 0x0002_1808, 0, [0u8, 0, 255, 0, 0, 255, 0, 0].repeat(2)),
        ("32bppRGB", 2, 2, 8, 0x0002_2009, 0, [0u8, 0, 255, 0].repeat(4)),
        ("PNG", 5, 3, 0, 0, 1, encoded(true)),
        ("JPEG", 5, 3, 0, 0, 1, encoded(false)),
    ];
    for (name, w, h, stride, format, kind, data) in cases {
        let header = plus_rec(0x4001, 0, &le32(&[0xDBC0_1002_u32 as i32, 1, 96, 96]));
        let mut image = le32(&[0xDBC0_1002_u32 as i32, 1, w, h, stride, format as i32, kind]);
        image.extend(data);
        // Records are a multiple of 4 bytes long.
        image.resize(image.len().next_multiple_of(4), 0);
        let object = plus_rec(0x4008, 0x0500, &image);
        let mut draw = le32(&[-1, 2]);
        draw.extend([0.0f32, 0.0, w as f32, h as f32, 50.0, 0.0, 50.0, 100.0].iter().flat_map(|v| v.to_le_bytes()));
        let draw = plus_rec(0x401A, 0, &draw);
        let mut comment = 0x2B46_4D45u32.to_le_bytes().to_vec();
        comment.extend([header, object, draw, plus_rec(0x4002, 0, &[])].concat());
        let mut rec = 70u32.to_le_bytes().to_vec();
        rec.extend(((12 + comment.len()) as u32).to_le_bytes());
        rec.extend((comment.len() as u32).to_le_bytes());
        rec.extend(comment);
        let (bytes, pic) = metafile_pdf_and_box(emf_file(&[rec, emf_rec(14, &[0; 3])]));
        let images = pdf_images(&bytes);
        assert!(images.iter().any(|(iw, ih, ..)| (*iw, *ih) == (w as u32, h as u32)), "{name}: the {w} × {h} bitmap is embedded");
        let drawn = pdf_drawn_images(&bytes);
        assert!(
            drawn.iter().any(|&(iw, ih, r)| (iw, ih) == (w as u32, h as u32) && same_box(r, right_half(pic))),
            "{name}: the page draws the bitmap over the right half of the picture at {pic:?}: {drawn:?}"
        );
        assert!(!String::from_utf8_lossy(&bytes).contains("0.8156"), "{name}: the gray placeholder box is not drawn");
    }
}

/// A dotted cosmetic pen (CREATEPEN, PS_DOT, width 0) draws hairline dots: its dashes and gaps are
/// the hairline's width, not the file's device units scaled to the frame (0.7 pt here).
#[test]
fn metafile_cosmetic_dotted_pen_draws_hairline_dots() {
    let recs = [emf_rec(38, &[1, 2, 0, 0, 0]), emf_rec(37, &[1]), emf_rec(27, &[0, 50]), emf_rec(54, &[100, 50]), emf_rec(14, &[0; 3])];
    let raw = metafile_pdf(emf_file(&recs));
    assert!(raw.contains("[0.25 0.25]0 d"), "the dots are hairline-sized");
}

/// A geometric PS_USERSTYLE pen whose dashes and gaps are far below the hairline draws its line
/// solid: no dash array is written.
#[test]
fn metafile_sub_pixel_dashes_draw_solid() {
    let mut emf = emf_file(&[]);
    // 10,000 device pixels over 250 mm: a device unit is 0.025 mm. The picture is 1000 units wide.
    let le32 = |vals: &[i32]| -> Vec<u8> { vals.iter().flat_map(|v| v.to_le_bytes()).collect() };
    emf[8..24].copy_from_slice(&le32(&[0, 0, 1000, 1000]));
    emf[72..80].copy_from_slice(&le32(&[10_000, 10_000]));
    let pen = emf_rec(95, &[1, 0, 0, 0, 0, 0x0001_0207, 80, 0, 0, 0, 2, 1, 1]);
    let recs = [pen, emf_rec(37, &[1]), emf_rec(27, &[0, 500]), emf_rec(54, &[1000, 500]), emf_rec(14, &[0; 3])];
    emf.extend(recs.concat());
    let raw = metafile_pdf(emf);
    assert!(raw.contains(" w ") && !raw.contains("]0 d"), "a stroke with no dash array");
}

/// A clip region (INTERSECTCLIPRECT) adds a clip around the rectangle it clips.
#[test]
fn metafile_clip_region_is_a_clip() {
    let clips = |raw: &str| raw.matches("\nW\nn").count() + raw.matches("\nW*\nn").count();
    let draw = |clip: bool| {
        let mut recs = vec![emf_rec(39, &[1, 0, 0x0000_00FF, 0]), emf_rec(37, &[1])];
        if clip {
            recs.push(emf_rec(30, &[0, 0, 50, 100]));
        }
        recs.extend([emf_rec(43, &[0, 0, 100, 100]), emf_rec(14, &[0; 3])]);
        metafile_pdf(emf_file(&recs))
    };
    let (with, without) = (clips(&draw(true)), clips(&draw(false)));
    assert!(without > 0 && with == without + 1, "one clip more with the region: {with} and {without}");
}

/// A hatched brush (CREATEBRUSHINDIRECT, BS_HATCHED) fills through a tiling pattern, not with a
/// solid color.
#[test]
fn metafile_hatch_brush_is_a_tiling_pattern() {
    let recs = [emf_rec(39, &[1, 2, 0x0000_00FF, 1]), emf_rec(37, &[1]), emf_rec(43, &[0, 0, 100, 100]), emf_rec(14, &[0; 3])];
    let raw = metafile_pdf(emf_file(&recs));
    assert!(raw.contains("/PatternType 1"), "the hatch is a tiling pattern");
}

#[test]
fn metafile_strokes_use_round_caps_and_joins() {
    // A 4-unit black pen (handle 1) outlines a rectangle, so the stroke is drawn with round caps and joins.
    let recs =
        [emf_rec(38, &[1, 0, 4, 0, 0]), emf_rec(37, &[1]), emf_rec(37, &[0x8000_0005u32 as i32]), emf_rec(43, &[0, 0, 50, 50]), emf_rec(14, &[0; 3])];
    let mut d = Document::new();
    let media = d.add_media(emf_file(&recs), "emf");
    let mut p = Paragraph::with_text("Figure: ", CharProps::default());
    let n = p.len();
    p.insert_object(
        n,
        InlineObject::Image {
            media,
            w: 70.0,
            h: 70.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    d.body = vec![para_block(p)];
    let bytes = export(&d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap();
    let raw = String::from_utf8_lossy(&bytes);
    assert!(raw.contains("1 J"), "round line caps");
    assert!(raw.contains("1 j"), "round line joins");
}

#[test]
fn metafile_fill_items_carry_no_stroke_state() {
    // A stroked outline (NULL brush) followed by a filled rectangle (NULL pen): the fill must not inherit the stroke.
    let recs = [
        emf_rec(38, &[1, 0, 4, 0, 0]),
        emf_rec(37, &[1]),
        emf_rec(37, &[0x8000_0005u32 as i32]),
        emf_rec(43, &[0, 0, 50, 50]),
        emf_rec(39, &[2, 0, 0x0000_00FF, 0]),
        emf_rec(37, &[2]),
        emf_rec(37, &[0x8000_0008u32 as i32]),
        emf_rec(43, &[60, 0, 100, 50]),
        emf_rec(14, &[0; 3]),
    ];
    let mut d = Document::new();
    let media = d.add_media(emf_file(&recs), "emf");
    let mut p = Paragraph::with_text("Figure: ", CharProps::default());
    let n = p.len();
    p.insert_object(
        n,
        InlineObject::Image {
            media,
            w: 70.0,
            h: 70.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    d.body = vec![para_block(p)];
    let bytes = export(&d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap();
    let raw = String::from_utf8_lossy(&bytes);
    let fill = raw.find("1 0 0 rg").expect("the red fill is drawn");
    let rest = &raw[fill..];
    let rest = &rest[..rest.find("endstream").unwrap_or(rest.len())];
    assert!(raw[..fill].contains("0 0 0 RG"), "the outline is stroked before the fill");
    assert!(!rest.contains(" RG") && !rest.contains("\nS\n"), "the fill item carries no stroke: {rest:?}");
}

#[test]
fn cosmetic_metafile_pens_are_thin_but_visible() {
    // MOVETO, LINETO with the default cosmetic (width 0) pen: drawn 0.25 pt wide, not 0.1 pt.
    let recs = [emf_rec(27, &[0, 50]), emf_rec(54, &[100, 50]), emf_rec(14, &[0; 3])];
    let mut d = Document::new();
    let media = d.add_media(emf_file(&recs), "emf");
    let mut p = Paragraph::with_text("Figure: ", CharProps::default());
    let n = p.len();
    p.insert_object(
        n,
        InlineObject::Image {
            media,
            w: 70.0,
            h: 70.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    d.body = vec![para_block(p)];
    let bytes = export(&d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap();
    let raw = String::from_utf8_lossy(&bytes);
    assert!(raw.contains("0.25 w"), "the hairline is a quarter point wide");
}

/// EMF text records: EXTCREATEFONTINDIRECTW (Arial, 20 units high) in slot 1, SELECTOBJECT,
/// SETTEXTCOLOR (black), then EXTTEXTOUTW `text` at (5, 40) with no dx array.
fn emf_text_records(text: &str) -> Vec<Vec<u8>> {
    let mut font = [82i32.to_le_bytes(), 104u32.to_le_bytes(), 1i32.to_le_bytes(), (-20i32).to_le_bytes()].concat();
    font.extend([0i32, 0, 0, 400, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
    let mut name: Vec<u8> = "Arial".encode_utf16().flat_map(u16::to_le_bytes).collect();
    name.resize(64, 0);
    font.extend(name);
    let units: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let padded = units.len().div_ceil(4) * 4;
    let mut out = [84u32.to_le_bytes(), ((76 + padded) as u32).to_le_bytes()].concat();
    out.extend([0i32, 0, 100, 100, 1, 0, 0, 5, 40, text.encode_utf16().count() as i32, 76, 0, 0, 0, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
    out.extend(units);
    out.resize(76 + padded, 0);
    vec![font, emf_rec(37, &[1]), emf_rec(24, &[0]), out]
}

/// With the opaque background mode (the default) and a red background color (SETBKCOLOR), a text
/// run's character cells are filled red behind the text.
#[test]
fn metafile_text_fills_its_opaque_background() {
    let mut recs = vec![emf_rec(25, &[0x0000_00FF])];
    recs.extend(emf_text_records("Hi"));
    recs.push(emf_rec(14, &[0; 3]));
    let raw = metafile_pdf(emf_file(&recs));
    assert!(raw.contains("1 0 0 rg"), "the character cells are filled red");
}

/// #1764: the text of an EMF picture (EXTTEXTOUTW) is drawn, so it is in the PDF's text layer.
#[test]
fn metafile_text_records_are_drawn_as_text() {
    let mut recs = emf_text_records("Cell42");
    recs.push(emf_rec(14, &[0; 3]));
    let mut d = Document::new();
    let media = d.add_media(emf_file(&recs), "emf");
    let mut p = Paragraph::with_text("Figure: ", CharProps::default());
    let n = p.len();
    p.insert_object(
        n,
        InlineObject::Image {
            media,
            w: 70.0,
            h: 70.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    d.body = vec![para_block(p)];
    let bytes = export(&d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap();
    let text = extract_text(&bytes).concat();
    assert!(text.contains("Cell42"), "the metafile's text is drawn: {text:?}");
}

/// #455: a link to a bookmark after a page break inside its paragraph goes to the page the
/// bookmark is on, not the paragraph's first page.
/// A bookmark after a page break targets its laid-out start, independent of paragraph origin.
#[test]
fn bookmark_destination_is_the_page_of_its_start() {
    let mut d = Document::new();
    let mut p = Paragraph::with_text("Paragraph start\u{c}Bookmark target", CharProps::default());
    let at = "Paragraph start\u{c}".len();
    p.insert_object(at, InlineObject::BookmarkStart { name: "target".into() }, &CharProps::default()).unwrap();
    p.insert_object(at, InlineObject::BookmarkStart { name: "First".into() }, &CharProps::default()).unwrap();
    p.insert_object(0, InlineObject::BookmarkStart { name: "first".into() }, &CharProps::default()).unwrap();
    d.body = vec![para_block(p)];
    let lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    assert_eq!(lay.pages.len(), 2);
    let pages: Vec<usize> = (0..lay.pages.len()).collect();
    let outlined = HashSet::new();
    let ex = Exporter {
        doc: &d,
        lay: &lay,
        opts: &PdfOptions::default(),
        out_index: pages.iter().enumerate().map(|(o, p)| (*p, (o, Fit::of(&lay.pages[*p], None)))).collect(),
        fonts: HashMap::new(),
        font_error: None,
        outlined: &outlined,
        cmaps: HashMap::new(),
        images: HashMap::new(),
        vectors: HashMap::new(),
        tags: Vec::new(),
        tag_index: HashMap::new(),
        objects: crate::exporter::ObjectLookup::new(&d),
        at: (0, 0),
        links: Vec::new(),
        last_link: None,
        picture_link_at: HashMap::new(),
        figure_links: Vec::new(),
        bookmarks: std::cell::OnceCell::new(),
    };
    let (page, x, y) = ex.bookmark("target").unwrap();
    assert_eq!(page, 1, "the bookmark is on the second page");
    assert!((x - 72.0).abs() < 1.0 && y < 150.0, "{x} {y}");
    assert_eq!(ex.bookmark("first").map(|b| b.0), Some(0));

    // Case-insensitive lookup matches
    let (page_ci, x_ci, y_ci) = ex.bookmark("TARGET").unwrap();
    assert_eq!(page_ci, 1);
    assert_eq!((x_ci, y_ci), (x, y));
    // An exact name wins; names that differ only in case fall back to the first in the document
    // (a folded index, not a scan of a hash map in arbitrary order for every link).
    assert_eq!(ex.bookmark("First").map(|b| b.0), Some(1));
    assert_eq!(ex.bookmark("FIRST").map(|b| b.0), Some(0));
    assert!(ex.bookmark("absent").is_none());
    let (exact, folded) = ex.bookmarks.get().unwrap();
    assert_eq!((exact.len(), folded.len()), (3, 2));

    // Whitespace in ISO date string is parsed successfully
    assert!(parse_iso("  2024-05-06T07:08:09Z \n").is_some());
}

#[test]
fn only_web_and_mail_links_become_uri_actions() {
    // A script, file, data or UNC target exports as plain text, as in the other exporters (#3717).
    let links = [
        ("web", "https://example.com/ok"),
        ("mail", "mailto:a@example.com"),
        ("script", "javascript:alert(1)"),
        ("file", "file:///etc/passwd"),
        ("data", "data:text/html,x"),
        ("unc", r"\\host\share"),
    ];
    let mut p = Paragraph::with_text("Links:", CharProps::default());
    for (text, link) in links {
        let n = p.len();
        p.insert_text(n, &format!(" {text}"), &CharProps { link: Some(link.into()), ..Default::default() }).unwrap();
    }
    let mut d = Document::new();
    d.body = vec![para_block(p)];
    let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, ..Default::default() }).unwrap()).into_owned();
    // `/URI (target)` per link (an action also says `/S /URI`).
    assert_eq!(raw.matches("/URI (").count() + raw.matches("/URI(").count(), 2);
    assert!(raw.contains("example.com/ok") && raw.contains("a@example.com"));
    for bad in ["javascript", "passwd", "text/html", "share"] {
        assert!(!raw.contains(bad), "{bad}");
    }
    let all = squash(&extract_text(&export(&d, &PdfOptions::default()).unwrap()).concat());
    assert!(all.contains("Links: web mail script file data unc"), "{all:?}");
}

#[test]
fn ref_fields_export_cached_links() {
    use hayro_syntax::object::{Array, Dict};

    for (instr, outer, code, expected) in [
        (r"REF target \w \h \* MERGEFORMAT", None, false, Some(1)),
        (r#"ref "target"\H"#, None, false, Some(1)),
        (r"REF target", None, false, None),
        (r"REF target \hello", None, false, None),
        (r#"REF target \d "\h""#, None, false, None),
        (r"REF absent \h", None, false, None),
        (r"REF target \h", None, true, None),
        (r"REF target \h", Some("#outer"), false, Some(2)),
    ] {
        let mut d = Document::new();
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Field { instr: instr.into(), result: "Cached label".into(), locked: true, dirty: false, code, form: String::new() },
            &CharProps { link: outer.map(str::to_owned), ..Default::default() },
        )
        .unwrap();
        d.body = vec![para_block(p)];
        for name in ["target", "outer"] {
            let mut p = Paragraph::with_text("Current target", CharProps::default());
            p.props.page_break_before = Some(true);
            p.insert_object(0, InlineObject::BookmarkStart { name: name.into() }, &CharProps::default()).unwrap();
            d.body.push(para_block(p));
        }
        let before = d.body.clone();
        let bytes = export(&d, &PdfOptions::default()).unwrap();
        assert_eq!(d.body, before, "export must not refresh cached fields");
        if !code {
            assert_eq!(squash(&extract_text(&bytes)[0]), "Cached label");
        }
        let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
        let targets: Vec<_> = pdf.pages()[0]
            .raw()
            .get::<Array>(b"Annots")
            .into_iter()
            .flat_map(|a| a.iter::<Dict>().collect::<Vec<_>>())
            .map(|a| a.get::<Array>(b"Dest").unwrap().iter::<Dict>().next().unwrap().obj_id())
            .collect();
        let expected: Vec<_> = expected.map(|i| pdf.pages()[i].raw().obj_id()).into_iter().collect();
        assert_eq!(targets, expected, "{instr}, enclosing={outer:?}, code={code}");
    }
}

#[test]
fn outline_keeps_numbered_heading_labels() {
    use hayro_syntax::object::{Dict, String as PdfString};
    use wordcraft_doc::numbering::Level;

    let mut d = Document::new();
    let numbering = Arc::make_mut(&mut d.numbering);
    let sections = numbering
        .try_add_levels(None, vec![Level { text: "%1".into(), ..Default::default() }, Level { text: "%1.%2".into(), ..Default::default() }])
        .unwrap();
    let bullets = numbering.add_list(ListKind::Bullet);
    let mut overview = Paragraph::with_text("Overview", CharProps::default()).styled("Heading1");
    overview.props.numbering = Some(NumRef { num: sections, level: 0 });
    Arc::make_mut(&mut d.styles).get_mut("Heading2").unwrap().para.numbering = Some(NumRef { num: sections, level: 1 });
    let details = Paragraph::with_text("Details", CharProps::default()).styled("Heading2");
    let blank = Paragraph::new().styled("Heading2");
    let summary = Paragraph::with_text("Summary", CharProps::default()).styled("Heading1");
    let mut notes = Paragraph::with_text("Notes", CharProps::default()).styled("Heading1");
    notes.props.numbering = Some(NumRef { num: bullets, level: 0 });
    d.body = [overview, details, blank, summary, notes].into_iter().map(para_block).collect();

    let pdf = hayro_syntax::Pdf::new(export(&d, &PdfOptions::default()).unwrap()).unwrap();
    let catalog = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()).unwrap();
    let outline = catalog.get::<Dict<'_>>(b"Outlines").unwrap();
    let title = |node: &Dict<'_>| pdf_text_string(node.get::<PdfString<'_>>(b"Title").unwrap().as_bytes());
    let overview = outline.get::<Dict<'_>>(b"First").unwrap();
    let details = overview.get::<Dict<'_>>(b"First").unwrap();
    assert_eq!(title(&overview), "1 Overview");
    assert_eq!(title(&details), "1.1 Details");
    assert!(details.get::<Dict<'_>>(b"Next").is_none(), "blank headings keep no outline entry");
    let summary = overview.get::<Dict<'_>>(b"Next").unwrap();
    assert_eq!(title(&summary), "Summary");
    assert_eq!(title(&summary.get::<Dict<'_>>(b"Next").unwrap()), "Notes");
}

#[test]
fn outline_after_leading_breaks() {
    use hayro_syntax::object::{Array, Dict};

    for (lead, marker) in [
        ("\u{c}", None),
        ("\u{c}\u{c}", None),
        ("\u{c}", Some(InlineObject::BookmarkStart { name: "leading".into() })),
        ("\u{c}\u{c}", Some(InlineObject::CommentStart { id: 0 })),
    ] {
        let mut d = Document::from_text("Earlier page");
        let mut heading = Paragraph::with_text(&format!("{lead}Navigation target"), CharProps::default()).styled("Heading1");
        heading.insert_object(lead.len(), InlineObject::BookmarkStart { name: "target".into() }, &CharProps::default()).unwrap();
        if let Some(marker) = marker {
            heading.insert_object(0, marker, &CharProps::default()).unwrap();
        }
        d.body.push(para_block(heading));
        let bytes = export(&d, &PdfOptions::default()).unwrap();
        let text = extract_text(&bytes);
        let target = text.iter().position(|t| squash(t).contains("Navigation target")).unwrap();
        assert!(target > 0, "the heading follows a page break");
        for pages in [None, Some(vec![target]), Some(vec![target, 0]), Some(vec![0])] {
            let expected = pages.as_ref().map_or(Some(target), |p| p.iter().position(|i| *i == target));
            let bytes = export(&d, &PdfOptions { pages, tagged: true, ..Default::default() }).unwrap();
            let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
            assert_eq!(heading_one_tags(&pdf), usize::from(expected.is_some()), "heading tags follow the visible heading past leading breaks");
            let catalog = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()).unwrap();
            let outlines = catalog.get::<Dict<'_>>(b"Outlines");
            let Some(expected) = expected else {
                assert!(outlines.is_none(), "a page containing only the break has no heading outline");
                continue;
            };
            let first = outlines.unwrap().get::<Dict<'_>>(b"First").unwrap();
            let dest = first.get::<Array<'_>>(b"Dest").unwrap();
            assert_eq!(dest.iter::<Dict<'_>>().next().unwrap(), *pdf.pages()[expected].raw(), "outline must reach the visible heading");
            assert!(first.get::<Dict<'_>>(b"Next").is_none(), "one outline entry per heading");
        }
    }
}

#[test]
fn numbered_heading_after_column_break_keeps_heading_tag() {
    let mut d = Document::from_text("");
    d.last_section.columns = wordcraft_doc::section::Columns { count: 2, space: 36.0, separator: false, widths: Vec::new() };
    let list = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    let mut heading = Paragraph::with_text("\u{e}Second column heading", CharProps::default()).styled("Heading1");
    heading.props.numbering = Some(NumRef { num: list, level: 0 });
    d.body = vec![para_block(Paragraph::with_text("First column", CharProps::default())), para_block(heading)];
    let bytes = export(&d, &PdfOptions { tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    assert_eq!(heading_one_tags(&pdf), 1, "the heading is tagged where its text starts, though its number is drawn before the column break");
}

fn heading_one_tags(pdf: &hayro_syntax::Pdf) -> usize {
    use hayro_syntax::object::{Dict, Name, Object};

    fn count(node: Object<'_>) -> usize {
        match node {
            Object::Array(array) => array.iter::<Object>().map(count).sum(),
            Object::Dict(dict) => {
                let heading = dict.get::<Name>(b"S").is_some_and(|role| role.as_ref() == b"H1");
                usize::from(heading) + dict.get::<Object>(b"K").map_or(0, count)
            }
            _ => 0,
        }
    }

    let catalog = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    catalog.get::<Dict>(b"StructTreeRoot").and_then(|tree| tree.get::<Object>(b"K")).map_or(0, count)
}

#[test]
fn outline_keeps_visible_objects() {
    use hayro_syntax::object::{Array, Dict};

    let mut base = Document::from_text("Earlier text");
    let media = base.add_media(png(), "png");
    for object in [
        InlineObject::Field { instr: "QUOTE Visible".into(), result: "Visible".into(), locked: true, dirty: false, code: false, form: String::new() },
        InlineObject::Image {
            media,
            w: 16.0,
            h: 8.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
    ] {
        let mut d = base.clone();
        let mut heading = Paragraph::with_text("\u{c}After break", CharProps::default()).styled("Heading1");
        heading.insert_object(0, object, &CharProps::default()).unwrap();
        heading.insert_object(0, InlineObject::BookmarkStart { name: "leading".into() }, &CharProps::default()).unwrap();
        d.body.push(para_block(heading));
        let bytes = export(&d, &PdfOptions::default()).unwrap();
        assert!(squash(&extract_text(&bytes)[1]).contains("After break"));
        let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
        let catalog = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()).unwrap();
        let outlines = catalog.get::<Dict<'_>>(b"Outlines").unwrap();
        let first = outlines.get::<Dict<'_>>(b"First").unwrap();
        let dest = first.get::<Array<'_>>(b"Dest").unwrap();
        assert_eq!(dest.iter::<Dict<'_>>().next().unwrap(), *pdf.pages()[0].raw(), "visible objects before the break anchor the heading");
    }
}

/// Print Markup (#589): the comments and their replies print beside each page, which is scaled
/// down to keep its paper size; without it they stay out of the PDF.
#[test]
fn comments_print_in_balloons_beside_scaled_pages() {
    let mut d = Document::from_text("Intro line.\nThe quarterly figures look strong.\nClosing line.");
    let part = d.add_part(wordcraft_doc::PartKind::Comment, vec![para_block(Paragraph::with_text("Check the totals", CharProps::default()))]);
    d.comments.insert(0, wordcraft_doc::Comment { author: "Ada Reviewer".into(), part, ..Default::default() });
    let part = d.add_part(wordcraft_doc::PartKind::Comment, vec![para_block(Paragraph::with_text("Totals checked", CharProps::default()))]);
    d.comments.insert(1, wordcraft_doc::Comment { author: "Ben Editor".into(), part, parent: Some(0), ..Default::default() });
    d.insert_object(&wordcraft_doc::Pos::body(1, 13), InlineObject::CommentEnd { id: 0 }, &CharProps::default()).unwrap();
    d.insert_object(&wordcraft_doc::Pos::body(1, 4), InlineObject::CommentStart { id: 0 }, &CharProps::default()).unwrap();
    let size = |bytes: &[u8]| {
        let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).expect("parse");
        pdf.pages().iter().map(|p| p.media_box()).map(|r| (r.width().round(), r.height().round())).collect::<Vec<_>>()
    };
    let plain = export(&d, &PdfOptions::default()).unwrap();
    let text = squash(&extract_text(&plain).concat());
    assert!(text.contains("quarterly figures") && !text.contains("Check the totals") && !text.contains("Ada Reviewer"), "{text}");
    let marked = export(&d, &PdfOptions { include_markup: true, comments: true, ..Default::default() }).unwrap();
    let text = squash(&extract_text(&marked).concat());
    for want in ["quarterly figures", "Ada Reviewer", "Check the totals", "Ben Editor", "Totals checked"] {
        assert!(text.contains(want), "{want} missing: {text}");
    }
    // Same paper: the page and its markup area are scaled to fit it.
    assert_eq!(size(&plain), size(&marked));
    assert_eq!(size(&marked), vec![(612.0, 792.0)]);
    // Tagged or not, with links and an outline, it still writes.
    let mut d2 = sample();
    let part = d2.add_part(wordcraft_doc::PartKind::Comment, vec![para_block(Paragraph::with_text("On the heading", CharProps::default()))]);
    d2.comments.insert(0, wordcraft_doc::Comment { author: "Ada".into(), part, ..Default::default() });
    d2.insert_object(&wordcraft_doc::Pos::body(1, 3), InlineObject::CommentStart { id: 0 }, &CharProps::default()).unwrap();
    for tagged in [false, true] {
        let bytes = export(&d2, &PdfOptions { tagged, comments: true, ..Default::default() }).unwrap();
        assert!(squash(&extract_text(&bytes).concat()).contains("On the heading"));
    }
}

/// A long document whose every paragraph links to a bookmark (a linked table of contents, cross
/// references) exports in time proportional to its length: each link looked its bookmark up by
/// walking the whole document, so NIH's 67-page protocol template took 10.6 s (0.9 s now).
#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn internal_links_export_in_linear_time() {
    let doc = |n: usize| {
        let mut d = Document::new();
        d.body = (0..n)
            .map(|i| {
                // Eight links a paragraph, like a dense table of contents or cross-references.
                let mut p = wordcraft_doc::Paragraph::new();
                for k in 0..8 {
                    let link = CharProps { link: Some(format!("#mark{}", (i * 7 + k) % n)), ..CharProps::default() };
                    p.insert_text(p.len(), &format!("see {k} "), &link).unwrap();
                }
                p.insert_object(0, InlineObject::BookmarkStart { name: format!("mark{i}") }, &CharProps::default()).unwrap();
                para_block(p)
            })
            .collect();
        d
    };
    let fastest = |d: &Document| {
        (0..3)
            .map(|_| {
                let t = std::time::Instant::now();
                let bytes = export(d, &PdfOptions::default()).unwrap();
                assert!(!bytes.is_empty());
                t.elapsed().as_secs_f64()
            })
            .fold(f64::INFINITY, f64::min)
    };
    let (small, big) = (doc(100), doc(400));
    let _ = export(&small, &PdfOptions::default());
    let ratio = fastest(&big) / fastest(&small).max(1e-9);
    assert!(ratio < 9.0, "4x the paragraphs and links took {ratio:.1}x as long (quadratic would be ~16x)");
}

#[test]
fn all_caps_and_small_caps_text_extracts_as_displayed() {
    // #1473: All Caps / Small Caps text is drawn with capital glyphs, so it extracts in capitals
    // (as Word's PDFs do), and later text without caps keeps its own case: a capital glyph
    // first drawn for a lowercase letter must not make every later capital read as lowercase.
    let mut d = Document::new();
    Arc::make_mut(&mut d.styles).upsert(wordcraft_doc::Style {
        id: "CapsPara".into(),
        name: "Caps Para".into(),
        kind: wordcraft_doc::StyleKind::Paragraph,
        chr: CharProps { caps: Some(true), ..Default::default() },
        ..Default::default()
    });
    let caps = CharProps { caps: Some(true), ..Default::default() };
    let small = CharProps { small_caps: Some(true), ..Default::default() };
    d.body = vec![
        para_block(Paragraph::with_text("Employment Period. Your employment will begin on the date below.", CharProps::default()).styled("CapsPara")),
        para_block(Paragraph::with_text("Direct caps on the run: Mixed Case Words.", caps.clone())),
        para_block(Paragraph::with_text("Plain text, no caps: Employment Period.", CharProps::default())),
        para_block(Paragraph::with_text("Small caps line: Quiet Words.", small)),
        para_block(Paragraph::with_text("Straße", caps)),
        para_block(Paragraph::with_text("Plain again: Straße, Quiet Period.", CharProps::default())),
    ];
    let text = extract_text(&export(&d, &PdfOptions::default()).unwrap()).concat();
    let text = squash(&text);
    for line in [
        "EMPLOYMENT PERIOD. YOUR EMPLOYMENT WILL BEGIN ON THE DATE BELOW.",
        "DIRECT CAPS ON THE RUN: MIXED CASE WORDS.",
        "Plain text, no caps: Employment Period.",
        "SMALL CAPS LINE: QUIET WORDS.",
        "Plain again: Straße, Quiet Period.",
    ] {
        assert!(text.contains(line), "missing {line:?} in {text:?}");
    }
    // An All Caps ß is drawn as SS, as Word does (#1581), and reads as the SS drawn.
    assert!(text.contains("STRASSE"), "{text:?}");
}

#[test]
fn caps_list_labels_extract_as_displayed() {
    // #1473: a lowercase-letter list label in an All Caps paragraph is drawn with capital glyphs;
    // it reads as those capitals, and a later plain capital A still reads as "A".
    let mut d = Document::new();
    Arc::make_mut(&mut d.styles).upsert(wordcraft_doc::Style {
        id: "CapsPara".into(),
        name: "Caps Para".into(),
        kind: wordcraft_doc::StyleKind::Paragraph,
        chr: CharProps { caps: Some(true), ..Default::default() },
        ..Default::default()
    });
    let list = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    let mut item = Paragraph::with_text("item", CharProps::default()).styled("CapsPara");
    item.props.numbering = Some(NumRef { num: list, level: 1 });
    d.body = vec![para_block(item), para_block(Paragraph::with_text("Plain Apple.", CharProps::default()))];
    let text = squash(&extract_text(&export(&d, &PdfOptions::default()).unwrap()).concat());
    assert!(text.contains("A."), "the label reads as the capital drawn: {text:?}");
    assert!(!text.contains("a."), "no lowercase label: {text:?}");
    assert!(text.contains("Plain Apple."), "a plain capital A keeps its case: {text:?}");
}

/// The reporter's four paragraphs from #1383 (Hebrew, Arabic and mixed right-to-left paragraphs,
/// and a Latin one), then right-to-left words with a lam-alef ligature and with vowel marks.
fn rtl_sample() -> Document {
    let mut d = Document::from_text("שלום עולם\nمرحبا بالعالم\nייפוי כח מס' 123 – Power of Attorney\nHello world\nالسلام مَرْحَبًا שָׁלוֹם");
    // Right to left: all but "Hello world".
    for i in [0, 1, 2, 4] {
        let at = wordcraft_doc::Pos::body(i, 0);
        d.format_paragraphs(&at, &at, &|p: &mut wordcraft_doc::ParaProps| p.bidi = Some(true)).unwrap();
    }
    for (i, rtl) in [true, true, true, false, true].into_iter().enumerate() {
        let Some(Block::Para(p)) = d.body.get(i).map(|b| &**b) else { panic!("paragraph {i}") };
        assert_eq!(p.props.bidi == Some(true), rtl, "paragraph {i}");
    }
    d
}

/// The `/ActualText` of each marked-content sequence (BMC/BDC) on a page, in content-stream order.
fn actual_texts(page: &hayro_syntax::page::Page<'_>) -> Vec<Option<String>> {
    use hayro_syntax::content::ops::TypedInstruction;
    use hayro_syntax::object::{Object, String as PdfString};
    let mut out = Vec::new();
    let mut ops = page.typed_operations();
    while let Some(op) = ops.next() {
        match op {
            TypedInstruction::BeginMarkedContent(_) => out.push(None),
            TypedInstruction::BeginMarkedContentWithProperties(bdc) => out.push(match bdc.1 {
                Object::Dict(d) => d.get::<PdfString<'_>>("ActualText").map(|s| pdf_text_string(s.as_bytes())),
                _ => None,
            }),
            _ => {}
        }
    }
    out
}

/// A PDF text string: UTF-16BE or UTF-8 after a byte order mark, else (near enough) PDFDocEncoding.
fn pdf_text_string(b: &[u8]) -> String {
    if let Some(utf16) = b.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = utf16.as_chunks::<2>().0.iter().map(|&c| u16::from_be_bytes(c)).collect();
        String::from_utf16_lossy(&units)
    } else if let Some(utf8) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(utf8).into_owned()
    } else {
        b.iter().map(|&c| char::from(c)).collect()
    }
}

/// Each glyph's Unicode text in content-stream order, with its baseline y and its outline's left
/// and right edges (none for a space). Inside a marked-content sequence with `/ActualText` (a
/// cluster whose glyphs' ToUnicode entries can't spell it), that text goes with the first glyph and
/// the rest have none, as PDFium and poppler read it; elsewhere a glyph without a ToUnicode entry
/// has `None` text.
type StreamGlyph = (Option<String>, f64, Option<(f64, f64)>);
fn stream_glyphs(bytes: &[u8]) -> Vec<StreamGlyph> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    #[derive(Default)]
    struct Units {
        glyphs: Vec<StreamGlyph>,
        /// The page's ActualText per marked-content sequence, and how many have begun.
        actual: Vec<Option<String>>,
        begun: usize,
        /// Open sequences: the ActualText still to hand out (emptied by the first glyph).
        open: Vec<Option<String>>,
    }
    impl Device<'_> for Units {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, _: &kurbo::BezPath, _: kurbo::Affine, _: &Paint<'_>, _: &PathDrawMode) {}
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn begin_marked_content(&mut self, _: &[u8], _: Option<i32>) {
            self.open.push(self.actual.get(self.begun).cloned().flatten());
            self.begun += 1;
        }
        fn end_marked_content(&mut self) {
            self.open.pop();
        }
        fn draw_glyph(&mut self, g: &Glyph<'_>, t: kurbo::Affine, gt: kurbo::Affine, _: &Paint<'_>, mode: &GlyphDrawMode) {
            if matches!(mode, GlyphDrawMode::Stroke(_)) {
                return;
            }
            let text = if let Some(actual) = self.open.iter_mut().find_map(Option::as_mut) {
                Some(std::mem::take(actual)).filter(|s| !s.is_empty())
            } else {
                match g.as_unicode() {
                    Some(hayro_cmap::BfString::Char(c)) => Some(c.to_string()),
                    Some(hayro_cmap::BfString::String(s)) => Some(s),
                    None => None,
                }
            };
            let edges = match g {
                Glyph::Outline(o) if !o.outline().elements().is_empty() => {
                    use kurbo::Shape;
                    let b = (t * gt * o.outline()).bounding_box();
                    Some((b.x0, b.x1))
                }
                _ => None,
            };
            self.glyphs.push((text, (t * gt * kurbo::Point::ZERO).y, edges));
        }
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut out = Units::default();
    for page in pdf.pages().iter() {
        out.actual = actual_texts(page);
        out.begun = 0;
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut out);
    }
    out.glyphs
}

/// One glyph drawn for two different letters: ToUnicode can map it to only one, so krilla wraps
/// the other in an ActualText span, and `stream_glyphs` reads the span's text (#1773). Whether
/// shaping reuses a glyph like this depends on the font: Noto Naskh Arabic draws a dotted letter
/// as a dotless body that other letters share, so the RTL tests met it only where it's installed.
#[test]
fn stream_glyphs_read_actual_text() {
    let font = Font::new(wordcraft_fonts::bundled()[0].to_vec().into(), 0).unwrap();
    let glyph = |range| KrillaGlyph::new(GlyphId::new(10), 0.5, 0.0, 0.0, 0.0, range, None);
    let mut pdf = krilla::Document::new();
    let mut page = pdf.start_page_with(PageSettings::new(Size::from_wh(200.0, 100.0).unwrap()));
    let mut s = page.surface();
    s.draw_glyphs(Point::from_xy(10.0, 50.0), &[glyph(0..1), glyph(1..2)], font, "AB", 12.0, false);
    s.finish();
    page.finish();
    let bytes = pdf.finish().unwrap();
    let texts: Vec<_> = stream_glyphs(&bytes).into_iter().map(|(t, ..)| t).collect();
    assert_eq!(texts, [Some("A".to_string()), Some("B".to_string())]);
}

/// Words as PDF viewers' text extraction (PDFium in Chrome and Edge, pdf.js, poppler) reads them:
/// glyphs are taken to be in visual order, so a word in a right-to-left script is read with its
/// glyphs reversed. Words end at spaces, at a jump back to the left, and where the
/// baseline moves (more than a raised mark does). ActualText is read as PDFium and poppler read
/// it; pdf.js ignores it.
fn viewer_words(bytes: &[u8]) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Vec<String> = Vec::new();
    let mut flush = |word: &mut Vec<String>| {
        if word.concat().chars().any(wordcraft_fonts::is_rtl) {
            word.reverse();
        }
        if !word.is_empty() {
            words.push(word.concat());
        }
        word.clear();
    };
    let mut last_y = None;
    let mut last_edges: Option<(f64, f64)> = None;
    for (text, y, edges) in stream_glyphs(bytes) {
        // A new line, or a letter wholly left of the last one (a jump back): a new word. Hebrew
        // and Arabic vowel marks sit anywhere over or under their letter.
        let mark = text.as_deref().is_some_and(|t| t.chars().all(|c| matches!(c, '\u{591}'..='\u{5C7}' | '\u{64B}'..='\u{65F}' | '\u{670}')));
        let edges = edges.filter(|_| !mark);
        let apart = matches!((last_edges, edges), (Some((l0, _)), Some((_, x1))) if x1 < l0);
        if last_y.is_some_and(|l: f64| (l - y).abs() > 6.0) || apart {
            flush(&mut word);
        }
        if !mark {
            last_y = Some(y);
        }
        if edges.is_some() {
            last_edges = edges;
        }
        let Some(text) = text else { continue };
        if text.chars().all(char::is_whitespace) {
            flush(&mut word);
        } else {
            word.push(text);
        }
    }
    flush(&mut word);
    words
}

/// Right-to-left text reads back whole (#1383): Chrome, Edge and other PDF viewers take a run's
/// glyphs to be written left to right as they appear, and reverse right-to-left words to get
/// their reading order. Written in reading order instead, `שלום` came back as `םולש`, and Arabic
/// came apart.
#[test]
fn right_to_left_text_extracts_in_logical_order() {
    let d = rtl_sample();
    let words = viewer_words(&export(&d, &PdfOptions::default()).unwrap());
    for w in ["שלום", "עולם", "مرحبا", "بالعالم", "ייפוי", "כח", "123", "Power", "Attorney", "Hello", "world", "السلام", "مَرْحَبًا", "שָׁלוֹם"]
    {
        assert!(words.iter().any(|x| x == w), "{w:?} not extracted intact from {words:?}");
    }
}

/// Every glyph's outline on the page, as a rounded bounding box in page space (sorted): what the
/// page looks like, whatever order the glyphs were written in.
fn glyph_boxes(bytes: &[u8]) -> Vec<[i64; 4]> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    use kurbo::Shape;
    struct Boxes(Vec<[i64; 4]>);
    impl Device<'_> for Boxes {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, _: &kurbo::BezPath, _: kurbo::Affine, _: &Paint<'_>, _: &PathDrawMode) {}
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn draw_glyph(&mut self, g: &Glyph<'_>, t: kurbo::Affine, gt: kurbo::Affine, _: &Paint<'_>, mode: &GlyphDrawMode) {
            if matches!(mode, GlyphDrawMode::Stroke(_)) {
                return;
            }
            // Spaces have no outline: nothing to see.
            if let Glyph::Outline(o) = g
                && !o.outline().elements().is_empty()
            {
                let b = (t * gt * o.outline()).bounding_box();
                let r = |v: f64| (v * 10.0).round() as i64;
                self.0.push([r(b.x0), r(b.y0), r(b.x1), r(b.y1)]);
            }
        }
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut out = Boxes(Vec::new());
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut out);
    }
    out.0.sort_unstable();
    out.0
}

/// Writing right-to-left runs in reading order doesn't move a glyph: the page draws the same
/// glyph outlines at the same places as layout put them.
#[test]
fn right_to_left_glyphs_stay_where_layout_put_them() {
    use kurbo::Shape;
    let d = rtl_sample();
    let bytes = export(&d, &PdfOptions::default()).unwrap();
    let got = glyph_boxes(&bytes);
    // Layout's glyphs, drawn as their outlines (y down from the page top; PDF is y up).
    let lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &lay.pages[0];
    let h = f64::from(page.h);
    let db = wordcraft_fonts::FontDb::global();
    let mut want = Vec::new();
    for item in wordcraft_layout::display::page_display(&d, page, &DisplayOptions::default()) {
        let Draw::Glyphs { face, size, glyphs, .. } = item else { continue };
        let scale = f64::from(size) / face.upem.max(1.0);
        for (g, x, y) in glyphs {
            let mut o = (*db.outline(&face, g)).clone();
            if o.elements().is_empty() {
                continue;
            }
            o.apply_affine(
                kurbo::Affine::new([1.0, 0.0, 0.0, -1.0, 0.0, h])
                    * kurbo::Affine::translate((f64::from(x), f64::from(y)))
                    * kurbo::Affine::scale(scale),
            );
            let b = o.bounding_box();
            let r = |v: f64| (v * 10.0).round() as i64;
            want.push([r(b.x0), r(b.y0), r(b.x1), r(b.y1)]);
        }
    }
    want.sort_unstable();
    assert!(!want.is_empty());
    let close = got.len() == want.len() && got.iter().zip(&want).all(|(a, b)| a.iter().zip(b).all(|(p, q)| (p - q).abs() <= 2));
    assert!(close, "glyphs moved:\n got {got:?}\nwant {want:?}");
}

/// A separately formatted Latin run inside a right-to-left paragraph is written as it was, left
/// to right, and the Hebrew around it still reads back whole.
#[test]
fn latin_run_in_right_to_left_paragraph_reads_back_whole() {
    let mut p = Paragraph::with_text("שלום ", CharProps::default());
    p.props.bidi = Some(true);
    p.insert_text(p.len(), "Latin words", &CharProps { bold: Some(true), ..Default::default() }).unwrap();
    p.insert_text(p.len(), " עולם", &CharProps::default()).unwrap();
    let mut d = Document::new();
    d.body = vec![para_block(p)];
    let words = viewer_words(&export(&d, &PdfOptions::default()).unwrap());
    for w in ["שלום", "Latin", "words", "עולם"] {
        assert!(words.iter().any(|x| x == w), "{w:?} not extracted intact from {words:?}");
    }
}

/// Glyphs already running left to right keep their order: Latin runs are written as before.
#[test]
fn left_to_right_glyphs_keep_their_order() {
    let glyphs = [(1, 0.0, 10.0), (2, 5.0, 10.0), (3, 5.0, 10.0), (4, 9.0, 10.0)];
    assert!(left_to_right(&glyphs));
}

/// A lam-alef some fonts draw as a lam and a zero-width alef at the same x goes in reverse
/// text order, so the run's ranges still decrease and viewers read لا, not ال (#2310).
/// Left-to-right clusters at one x keep their text order.
#[test]
fn clusters_at_the_same_x_go_in_reading_order() {
    let text = "سلا";
    let glyphs = [(3, 20.0, 10.0), (1, 10.0, 10.0), (2, 10.0, 0.0)];
    let ranges = [0..2, 2..4, 4..6];
    assert_eq!(visual_order(text, &glyphs, &ranges, &ranges), [2, 1, 0]);
    let text = "ab";
    let glyphs = [(1, 10.0, 0.0), (2, 10.0, 5.0)];
    let ranges = [0..1, 1..2];
    assert_eq!(visual_order(text, &glyphs, &ranges, &ranges), [0, 1]);
}

/// Right-to-left glyphs (reading order, drawn right to left) are written left to right a
/// cluster at a time. A letter's vowel mark takes its own character and goes before the letter,
/// so a viewer reversing the word reads letter then mark; a lam-alef drawn as two glyphs keeps
/// its glyphs together in shaping order, so no word comes apart.
#[test]
fn right_to_left_clusters_are_written_whole_left_to_right() {
    // Reading order: shin with qamats (mark glyph 2 drawn at x 28, then the letter, glyph 1, at
    // x 30); lam-alef as two glyphs at x 20 and 16; a one-glyph lam-alef at x 8; final mem at 0.
    let text = "שָלالاם";
    let glyphs = [(2, 28.0, 8.0), (1, 30.0, 10.0), (3, 20.0, 10.0), (4, 16.0, 10.0), (5, 8.0, 10.0), (6, 0.0, 10.0)];
    let ranges = [0..4, 0..4, 4..8, 4..8, 8..12, 12..14];
    let rev: std::collections::HashMap<u32, char> = [(1, 'ש'), (2, '\u{5B8}'), (6, 'ם')].into_iter().collect();
    assert!(!left_to_right(&glyphs));
    let (_, parts) = split_clusters(text, &glyphs, &ranges, &rev);
    assert_eq!(parts, [2..4, 0..2, 4..8, 4..8, 8..12, 12..14]);
    // Glyph by glyph by x this would be [5, 4, 3, 2, 0, 1]: the lam-alef's glyphs swapped.
    assert_eq!(visual_order(text, &glyphs, &ranges, &parts), [5, 4, 2, 3, 0, 1]);
}

/// A Devanagari pre-base vowel sharing a range with its consonant keeps that shared range when
/// the same run also has a Thai composite vowel that does need splitting (#5883).
#[test]
fn thai_cluster_splitting_leaves_other_scripts_alone() {
    // "कि น้ำ": the Devanagari cluster is glyphs 1 (ि) and 2 (क) at 0..6; the Thai cluster is
    // glyphs 3 (น), 4 (nikhahit), 5 (tone) and 6 (sara aa) at 7..16, in shaping order.
    let text = "कि น้ำ";
    let glyphs = [(1, 10.0, 0.0), (2, 0.0, 0.0), (3, 20.0, 0.0), (4, 20.0, 0.0), (5, 20.0, 0.0), (6, 25.0, 0.0)];
    let ranges = [0..6, 0..6, 7..16, 7..16, 7..16, 7..16];
    let rev: std::collections::HashMap<u32, char> =
        [(1, '\u{93F}'), (2, 'क'), (3, 'น'), (4, '\u{0E4D}'), (5, '\u{0E49}'), (6, '\u{0E32}')].into_iter().collect();
    let (split_text, parts) = split_clusters(text, &glyphs, &ranges, &rev);
    assert_eq!(parts[..2], [0..6, 0..6], "Devanagari keeps its shared logical range");
    assert_eq!(parts[2..], [7..10, 13..16, 10..13, 16..19], "the Thai base, tone mark, nikhahit and sara aa split into unique ranges");
    assert_eq!(&split_text[13..16], "\u{0E4D}", "nikhahit has its own range");
    assert_eq!(&split_text[16..19], "\u{0E32}", "sara aa has its own range");
}

/// A font that draws SARA AM as one precomposed glyph gets the base and vowel ranges (#5883).
#[test]
fn precomposed_sara_am_takes_its_own_range() {
    let text = "นำ";
    let glyphs = [(1, 0.0, 0.0), (2, 10.0, 0.0)];
    let ranges = [0..6, 0..6];
    let rev: std::collections::HashMap<u32, char> = [(1, 'น'), (2, '\u{0E33}')].into_iter().collect();
    let (_, parts) = split_clusters(text, &glyphs, &ranges, &rev);
    assert_eq!(parts, [0..3, 3..6]);
}

/// A font that shapes SARA AM into NIKHAHIT and SARA AA splits the cluster into
/// base, nikhahit and sara aa ranges (#5883).
#[test]
fn decomposed_sara_am_splits_into_base_nikhahit_and_sara_aa() {
    let text = "นำ";
    let glyphs = [(1, 0.0, 0.0), (2, 5.0, 0.0), (3, 10.0, 0.0)];
    let ranges = [0..6, 0..6, 0..6];
    let rev: std::collections::HashMap<u32, char> = [(1, 'น'), (2, '\u{0E4D}'), (3, '\u{0E32}')].into_iter().collect();
    let (split_text, parts, actual) = split_clusters_with_actual(text, &glyphs, &ranges, &rev, true);
    assert_eq!(split_text, "น\u{0E4D}\u{0E32}");
    assert_eq!(parts, [0..3, 3..6, 6..9]);
    assert_eq!(actual, [(3..9, "\u{0E33}")]);

    let lao_text = "ນ້ຳ";
    let lao_glyphs = [(1, 0.0, 0.0), (2, 4.0, 0.0), (3, 4.0, 0.0), (4, 8.0, 0.0)];
    let lao_ranges = [0..9, 0..9, 0..9, 0..9];
    let lao_rev: std::collections::HashMap<u32, char> = [(1, 'ນ'), (2, '\u{0ECD}'), (3, '\u{0EC9}'), (4, '\u{0EB2}')].into_iter().collect();
    let (lao_split, lao_parts, lao_actual) = split_clusters_with_actual(lao_text, &lao_glyphs, &lao_ranges, &lao_rev, true);
    assert_eq!(lao_split, "ນ\u{0EC9}\u{0ECD}\u{0EB2}");
    assert_eq!(lao_parts, [0..3, 6..9, 3..6, 9..12]);
    assert_eq!(lao_actual, [(6..12, "\u{0EB3}")]);
}

/// Glyphs that don't match the NIKHAHIT/SARA AA structure keep the shared mark range, so
/// `/ActualText` still carries the original text (#5883).
#[test]
fn unexpected_thai_glyph_order_keeps_the_shared_range() {
    let text = "น้ำ";
    // The glyph after the base is the tone mark, not NIKHAHIT.
    let glyphs = [(1, 0.0, 0.0), (2, 10.0, 0.0), (3, 11.0, 0.0), (4, 12.0, 0.0)];
    let ranges = [0..9, 0..9, 0..9, 0..9];
    let rev: std::collections::HashMap<u32, char> = [(1, 'น'), (2, '\u{0E49}'), (3, '\u{0E4D}'), (4, '\u{0E32}')].into_iter().collect();
    let (_, parts) = split_clusters(text, &glyphs, &ranges, &rev);
    assert_eq!(parts, [0..3, 3..9, 3..9, 3..9]);
}

/// The image XObjects in a PDF: (width, height, filters, decoded samples per pixel).
fn pdf_images(bytes: &[u8]) -> Vec<(u32, u32, Vec<String>, Vec<Vec<u8>>)> {
    use hayro_syntax::object::{Name, Object};
    let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).expect("parse");
    let mut out = Vec::new();
    for o in pdf.objects() {
        let Object::Stream(st) = o else { continue };
        let d = st.dict();
        if d.get::<Name>(b"Subtype").is_none_or(|n| n.as_str() != "Image") || d.contains_key(b"SMaskInData") {
            continue;
        }
        let (w, h) = (d.get::<f32>(b"Width").unwrap_or(0.0) as u32, d.get::<f32>(b"Height").unwrap_or(0.0) as u32);
        let filters = match d.get::<Name>(b"Filter") {
            Some(n) => vec![n.as_str().to_string()],
            None => d
                .get::<hayro_syntax::object::Array>(b"Filter")
                .map(|a| a.iter::<Name>().map(|n| n.as_str().to_string()).collect())
                .unwrap_or_default(),
        };
        let data = st.decoded().map(|c| c.to_vec()).unwrap_or_default();
        let n = (w as usize * h as usize).max(1);
        let px = data.chunks((data.len() / n).max(1)).map(<[u8]>::to_vec).collect();
        out.push((w, h, filters, px));
    }
    out
}

/// The images the pages draw, through hayro's interpreter: pixel width and height, and the box each
/// one is drawn into, in PDF space (points, y up).
fn pdf_drawn_images(bytes: &[u8]) -> Vec<(u32, u32, kurbo::Rect)> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    struct Ex(Vec<(u32, u32, kurbo::Rect)>);
    impl Device<'_> for Ex {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, _: &kurbo::BezPath, _: kurbo::Affine, _: &Paint<'_>, _: &PathDrawMode) {}
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn draw_glyph(&mut self, _: &Glyph<'_>, _: kurbo::Affine, _: kurbo::Affine, _: &Paint<'_>, _: &GlyphDrawMode) {}
        fn draw_image(&mut self, image: Image<'_, '_>, t: kurbo::Affine) {
            // The transform maps the image's pixel grid onto the page.
            let (w, h) = (image.width(), image.height());
            self.0.push((w, h, t.transform_rect_bbox(kurbo::Rect::new(0.0, 0.0, f64::from(w), f64::from(h)))));
        }
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut ex = Ex(Vec::new());
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut ex);
    }
    ex.0
}

/// The fill opacities (`ca`) of the PDF's graphics states.
fn pdf_fill_opacities(bytes: &[u8]) -> Vec<f32> {
    use hayro_syntax::object::Object;
    let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).expect("parse");
    pdf.objects().into_iter().filter_map(|o| if let Object::Dict(d) = o { d.get::<f32>(b"ca") } else { None }).collect()
}

/// A JPEG with brightness and contrast (#1766) is embedded with its corrected pixels, read back
/// from the PDF itself (Flate, not passed through as DCT); the same JPEG without them still is
/// passed through; the same picture and corrections twice are embedded once; transparency alone
/// keeps the JPEG and reaches the page as a fill opacity.
#[test]
fn picture_fx_is_baked_into_the_embedded_image() {
    use wordcraft_doc::picfx::PicFx;
    let img = image::RgbImage::from_fn(32, 32, |x, _| image::Rgb([if x < 16 { 100 } else { 0 }, 100, 255]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img.clone()), image::ImageFormat::Png).unwrap();
    let jpeg = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbImage::from_pixel(32, 32, image::Rgb([100, 100, 100])).clone()),
        image::ImageFormat::Jpeg,
    )
    .unwrap();
    let export_with = |bytes: &[u8], ext: &str, fxs: &[PicFx]| {
        let mut d = Document::new();
        let media = d.add_media(bytes.to_vec(), ext);
        let mut p = Paragraph::new();
        for fx in fxs {
            let pic = InlineObject::Image {
                media: media.clone(),
                w: 40.0,
                h: 40.0,
                alt: "p".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: *fx,
                ole: None,
            };
            p.insert_object(0, pic, &CharProps::default()).unwrap();
        }
        d.body = vec![para_block(p)];
        export(&d, &PdfOptions::default()).unwrap()
    };
    let lum = PicFx::new(80_000, -80_000, 0);
    // PNG: the embedded samples are the corrected ones, Word's 100 → 244, 0 → 224, 255 → 255.
    let pdf = export_with(&png, "png", &[lum, lum]);
    let images = pdf_images(&pdf);
    assert_eq!(images.len(), 1, "the same picture and corrections are embedded once");
    let (w, h, filters, px) = &images[0];
    assert_eq!((*w, *h), (32, 32));
    assert_eq!(filters, &["FlateDecode".to_string()], "compressed");
    let want = |x: usize| if x % 32 < 16 { [244u8, 244, 255] } else { [224, 244, 255] };
    for (i, p) in px.iter().enumerate() {
        assert_eq!(p.len(), 3, "RGB samples");
        assert!(p.iter().zip(want(i)).all(|(a, b)| a.abs_diff(b) <= 1), "pixel {i}: {p:?}");
    }
    // The picture as it is and with corrections: two images.
    assert_eq!(pdf_images(&export_with(&png, "png", &[lum, PicFx::default()])).len(), 2);
    // JPEG: passed through without corrections, decoded and corrected with them.
    let filters = |pdf: &[u8]| pdf_images(pdf).into_iter().map(|i| i.2).collect::<Vec<_>>();
    assert_eq!(filters(&export_with(&jpeg, "jpeg", &[PicFx::default()])), vec![vec!["DCTDecode".to_string()]]);
    let baked = pdf_images(&export_with(&jpeg, "jpeg", &[lum]));
    assert_eq!(baked.len(), 1);
    assert_eq!(baked[0].2, vec!["FlateDecode".to_string()]);
    assert!(baked[0].3.iter().all(|p| p.iter().all(|c| c.abs_diff(244) <= 3)), "{:?}", &baked[0].3[..2]);
    // Transparency alone: the JPEG as it is, drawn at 40% opacity (`a:alphaModFix amt=40000`).
    let faded = export_with(&jpeg, "jpeg", &[PicFx::new(0, 0, 60_000)]);
    assert_eq!(filters(&faded), vec![vec!["DCTDecode".to_string()]]);
    assert!(pdf_fill_opacities(&faded).iter().any(|a| (a - 0.4).abs() < 0.01), "{:?}", pdf_fill_opacities(&faded));
    assert!(!pdf_fill_opacities(&export_with(&jpeg, "jpeg", &[PicFx::default()])).iter().any(|a| *a < 0.99));
    // Hostile corrections export.
    assert_eq!(pdf_images(&export_with(&jpeg, "jpeg", &[PicFx { bright: i32::MAX, contrast: i32::MIN, transparency: -7 }])).len(), 1);
}

/// A hostile header (a few bytes claiming 20 000 × 20 000 RGBA, 1.6 GB decoded) is refused by
/// the shared decode budget, the one the screen uses too, with corrections or without:
/// nothing is allocated for it, nothing panics, and the export still works. Corrections never
/// make a picture fail where it wouldn't without them.
#[test]
fn hostile_picture_header_is_refused_without_allocating() {
    use wordcraft_doc::picfx::PicFx;
    fn crc32(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for b in bytes {
            c ^= u32::from(*b);
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    // A PNG signature and an IHDR for 20 000 × 20 000 RGBA, and no pixel data.
    let mut ihdr = b"IHDR".to_vec();
    ihdr.extend_from_slice(&20_000u32.to_be_bytes());
    ihdr.extend_from_slice(&20_000u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(&ihdr);
    png.extend_from_slice(&crc32(&ihdr).to_be_bytes());
    // An empty data chunk: the header is read up to the first one.
    png.extend_from_slice(&0u32.to_be_bytes());
    png.extend_from_slice(b"IDAT");
    png.extend_from_slice(&crc32(b"IDAT").to_be_bytes());
    assert_eq!(wordcraft_geom::picture::dimensions(&png).ok_or("bad image").unwrap(), (20_000, 20_000));
    let data = Arc::new(png.clone());
    // Refused from the header by the shared decode budget, before anything is decoded, not by
    // the missing pixel data that follows.
    assert!(!wordcraft_geom::picture::probe(&png).is_ok_and(|p| p.fits(wordcraft_geom::MAX_DECODED_BYTES)));
    assert!(load_image(&data, PicFx::new(80_000, -80_000, 0)).is_none());
    assert!(load_image(&data, PicFx::default()).is_none());
    let mut d = Document::new();
    let media = d.add_media(png, "png");
    let pic = InlineObject::Image {
        media,
        w: 40.0,
        h: 40.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: PicFx::new(80_000, -80_000, 0),
        ole: None,
    };
    let mut p = Paragraph::new();
    p.insert_object(0, pic, &CharProps::default()).unwrap();
    d.body = vec![para_block(p)];
    assert!(pdf_images(&export(&d, &PdfOptions::default()).unwrap()).is_empty());
}

/// A PNG signature, an IHDR declaring `w`×`h` 8-bit RGBA and a short IDAT (all CRCs valid, so
/// the header parses), with no real pixel data.
fn ihdr_only_png(w: u32, h: u32) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        let mut crc = 0xFFFF_FFFFu32;
        for b in &body {
            crc ^= *b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &[0x78, 0x9c, 0, 0]);
    out
}

#[test]
fn extreme_page_index_returns_an_error() {
    let d = Document::from_text("Hostile page selection");
    let lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = PdfOptions { pages: Some(vec![usize::MAX]), ..Default::default() };
    assert_eq!(export(&d, &opts), Err(PdfError::BadPage(usize::MAX)));
    assert_eq!(export_layout(&d, &lay, &opts), Err(PdfError::BadPage(usize::MAX)));
}

#[test]
fn metadata_language_overrides_and_fallbacks_are_preserved() {
    let mut d = Document::from_text("Metadata export");
    d.core.created = "2024-05-06T07:08:09Z".into();
    d.core.title = "Original title".into();
    d.core.creator = "Original author".into();
    d.core.description = "Description fallback".into();
    d.core.keywords = "first; second, third;;".into();
    let opts = PdfOptions {
        title: Some("Override title".into()),
        author: Some("Override author".into()),
        tagged: false,
        compress: false,
        ..Default::default()
    };
    for language in [Some("es-CR"), Some("ja"), Some(""), Some("日本語"), None] {
        Arc::make_mut(&mut d.styles).default_chr.lang = language.map(str::to_owned);
        let bytes = export(&d, &opts).unwrap();
        let raw = String::from_utf8_lossy(&bytes);
        let pdf = hayro_syntax::Pdf::new(bytes.clone()).unwrap();
        let catalog = pdf.xref().get::<hayro_syntax::object::Dict<'_>>(pdf.xref().root_id()).unwrap();
        let actual_language = catalog.get::<hayro_syntax::object::String<'_>>(b"Lang");
        for value in ["Override title", "Override author", "Description fallback", "first, second, third", "D:20240506070809"] {
            assert!(raw.contains(value), "missing {value}");
        }
        if let Some(language) = language.filter(|s| !s.is_empty() && s.is_ascii()) {
            assert_eq!(actual_language.unwrap().as_bytes(), language.as_bytes());
            assert!(raw.contains(&format!("<dc:language><rdf:Bag><rdf:li>{language}</rdf:li>")));
        } else {
            assert!(actual_language.is_none());
            assert!(!raw.contains("<dc:language>"));
        }
    }
}

#[test]
fn bundled_unicode_glyphs_are_visible_and_extractable() {
    const TEXT: &str = "café naïve — coöperate Ελληνικά Привет Tiếng Việt";
    let fonts = wordcraft_fonts::FontDb::with_font_dirs(Vec::new());
    let bundled = fonts.face("Source Sans 3", "Regular");
    assert_eq!(bundled.family, "Source Sans 3");
    assert_eq!(bundled.style, "Regular");
    for ch in TEXT.chars() {
        assert!(bundled.covers(ch), "the explicitly bundled face must cover {ch:?}");
    }
    let mut d = Document::new();
    d.core.created = "2024-05-06T07:08:09Z".into();
    d.body = vec![para_block(Paragraph::with_text(TEXT, CharProps { font: Some("Source Sans 3".into()), size: Some(14.0), ..Default::default() }))];
    let lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let mut drawn = String::new();
    for page in &lay.pages {
        for draw in wordcraft_layout::display::page_display(&d, page, &DisplayOptions::default()) {
            if let Draw::Glyphs { face, glyphs, text, .. } = draw {
                assert_eq!(face.data(), bundled.data(), "page glyphs must use the bundled face without system fallback");
                assert!(glyphs.iter().all(|(id, _, _)| *id != 0), "page glyphs must not use .notdef");
                drawn.push_str(&text);
            }
        }
    }
    assert_eq!(squash(&drawn), TEXT);
    let bytes = export_layout(&d, &lay, &PdfOptions::default()).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("/ToUnicode"));
    assert_eq!(squash(&extract_text(&bytes).concat()), TEXT);
}

/// #2534: text with legacy font effects is drawn from its outlines and keeps its text, once.
#[test]
fn legacy_font_effects_keep_their_text() {
    let mut d = Document::new();
    d.body = [
        CharProps { outline: Some(true), ..Default::default() },
        CharProps { shadow: Some(true), ..Default::default() },
        CharProps { emboss: Some(true), ..Default::default() },
        CharProps { engrave: Some(true), ..Default::default() },
    ]
    .into_iter()
    .map(|c| para_block(Paragraph::with_text("Effect", c)))
    .collect();
    let text = extract_text(&export(&d, &PdfOptions::default()).unwrap()).concat();
    assert_eq!(text.matches("Effect").count(), 4, "{text}");
}

/// Everything a PDF paints, in order: whether it is a glyph, whether it is stroked, its RGBA colour
/// and, for a path, how many elements it has (a line has 2; letter outlines have many).
fn painted(bytes: &[u8]) -> Vec<(bool, bool, [u8; 4], usize)> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    struct Ex(Vec<(bool, bool, [u8; 4], usize)>);
    impl Ex {
        fn paint(&mut self, glyph: bool, stroke: bool, paint: &Paint<'_>, elements: usize) {
            if let Paint::Color(c) = paint {
                self.0.push((glyph, stroke, c.to_rgba().to_rgba8(), elements));
            }
        }
    }
    impl Device<'_> for Ex {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, path: &kurbo::BezPath, _: kurbo::Affine, paint: &Paint<'_>, mode: &PathDrawMode) {
            self.paint(false, matches!(mode, PathDrawMode::Stroke(_)), paint, path.elements().len());
        }
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn draw_glyph(&mut self, _: &Glyph<'_>, _: kurbo::Affine, _: kurbo::Affine, paint: &Paint<'_>, mode: &GlyphDrawMode) {
            self.paint(true, matches!(mode, GlyphDrawMode::Stroke(_)), paint, 0);
        }
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut ex = Ex(Vec::new());
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut ex);
    }
    ex.0
}

/// #2534: in a PDF with markup, a tracked run with a legacy outline and a WordArt fill keeps the
/// outline (hollow letters drawn from their outlines, the glyphs kept only as invisible text) and
/// drops only the WordArt fill; without markup the WordArt fill is painted.
#[test]
fn tracked_wordart_run_keeps_its_legacy_outline_in_pdf() {
    use wordcraft_doc::props::Rgb;
    use wordcraft_doc::wordart::{TextEffects, TextFill};
    use wordcraft_doc::{Revision, RevisionKind};
    const GREEN: [u8; 4] = [0, 200, 0, 255];
    let mut d = Document::new();
    d.revisions.push(Revision { kind: RevisionKind::Insert, author: "Ana".into(), date: String::new(), move_name: None, date_utc: None });
    let props = CharProps {
        outline: Some(true),
        text_effects: Some(Box::new(TextEffects {
            fill: Some(TextFill::Solid { color: Rgb(GREEN[0], GREEN[1], GREEN[2]), transparency: 0.0 }),
            ..Default::default()
        })),
        ins: Some(0),
        ..Default::default()
    };
    d.body = vec![para_block(Paragraph::with_text("Outlined", props))];
    let pdf = |include_markup| export(&d, &PdfOptions { include_markup, compress: false, ..Default::default() }).unwrap();

    let plain = painted(&pdf(false));
    assert!(plain.iter().any(|&(glyph, stroke, c, _)| !glyph && !stroke && c == GREEN), "without markup the WordArt fill is painted: {plain:?}");

    let marked = pdf(true);
    let drawn = painted(&marked);
    assert!(drawn.iter().all(|&(_, _, c, _)| c != GREEN), "with markup the WordArt fill is dropped: {drawn:?}");
    // Without the legacy outline the letters would be painted as ordinary, opaque glyphs.
    assert!(drawn.iter().all(|&(glyph, _, c, _)| !glyph || c[3] == 0), "with markup the letters are hollow outlines: {drawn:?}");
    // The insertion underline is a stroked line too; the letters' outlines are one path of many curves.
    assert!(drawn.iter().any(|&(glyph, stroke, _, n)| !glyph && stroke && n > 20), "the letter outlines are stroked: {drawn:?}");
    assert_eq!(squash(&extract_text(&marked).concat()), "Outlined");
}

#[test]
fn shape_dash_arrays_export() {
    use wordcraft_doc::{
        connector::ShapeExtra,
        line_dash::LineDash,
        para::{Anchor, Float, ShapeKind, Wrap},
    };
    for kind in [ShapeKind::Rectangle, ShapeKind::Ellipse, ShapeKind::StraightConnector] {
        for dash in [LineDash::Dash, LineDash::Custom(vec![(400_000, 300_000)]), LineDash::Solid] {
            let shape = InlineObject::Shape {
                kind,
                w: 70.0,
                h: 28.0,
                fill: None,
                stroke: Some(wordcraft_doc::props::Rgb(192, 0, 0)),
                stroke_width: 1.0,
                float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 100.0, y: 100.0, ..Default::default() },
                story: None,
                freeform: None,
                effects: Default::default(),
                extra: ShapeExtra { dash: dash.clone(), ..Default::default() },
            };
            let mut p = Paragraph::new();
            p.insert_object(0, shape, &Default::default()).unwrap();
            let mut d = Document::new();
            d.body = vec![para_block(p)];
            let bytes = export(&d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap();
            let raw = String::from_utf8_lossy(&bytes);
            assert_eq!(raw.contains("[4 3]0 d"), !dash.is_solid(), "dash array for {kind:?}");
        }
    }
}

#[test]
fn zero_width_connector_dashes() {
    use wordcraft_doc::{
        connector::ShapeExtra,
        line_dash::LineDash,
        para::{Anchor, Float, ShapeKind, Wrap},
    };
    for kind in [ShapeKind::StraightConnector, ShapeKind::ElbowConnector, ShapeKind::CurvedConnector, ShapeKind::Freeform] {
        let shape = InlineObject::Shape {
            kind,
            w: 70.0,
            h: 28.0,
            fill: None,
            stroke: Some(wordcraft_doc::props::Rgb(192, 0, 0)),
            stroke_width: 0.0,
            float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 100.0, y: 100.0, ..Default::default() },
            story: None,
            freeform: (kind == ShapeKind::Freeform).then(|| {
                std::sync::Arc::new(wordcraft_doc::freeform::Freeform {
                    w: 70.0,
                    h: 28.0,
                    paths: vec![wordcraft_doc::freeform::FreePath { pts: vec![[0.0, 0.0], [70.0, 0.0], [70.0, 28.0]], closed: true }],
                    ..Default::default()
                })
            }),
            effects: Default::default(),
            extra: ShapeExtra { dash: LineDash::Dash, ..Default::default() },
        };
        let mut p = Paragraph::new();
        p.insert_object(0, shape, &Default::default()).unwrap();
        let mut d = Document::new();
        d.body = vec![para_block(p)];
        let bytes = export(&d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap();
        let raw = String::from_utf8_lossy(&bytes);
        assert!(raw.contains("0.75 w"), "effective width for {kind:?}");
        assert!(raw.contains("[3 2.25]0 d"), "stroke-relative dash array for {kind:?}");
    }
}

#[test]
fn image_budget_is_checked_from_the_header() {
    let data = Arc::new(png());
    // The decoded image and its RGBA conversion are charged: two buffers at peak.
    assert!(load_image_within(&data, PicFx::default(), 1024).is_some());
    assert!(load_image_within(&data, PicFx::default(), 1023).is_none());
    // 16-bit RGBA decodes to 8 bytes a pixel, alive with its RGBA8 conversion: 12 bytes a pixel.
    let img16 = image::ImageBuffer::<image::Rgba<u16>, _>::from_fn(16, 8, |x, y| image::Rgba([x as u16 * 999, y as u16, 9, 65535]));
    let wide = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba16(img16).clone(), image::ImageFormat::Png).unwrap();
    let wide = Arc::new(wide);
    assert!(load_image_within(&wide, PicFx::default(), 1024).is_none(), "two RGBA8 buffers' worth is not enough for RGBA16");
    assert!(load_image_within(&wide, PicFx::default(), 1536).is_some());
    // A header (valid CRC) claiming 30000x30000 with no pixel data reads fine, then the budget refuses it.
    let hdr = ihdr_only_png(30_000, 30_000);
    let dims = wordcraft_geom::picture::dimensions(hdr.as_slice()).unwrap();
    assert_eq!(dims, (30_000, 30_000));
    assert!(load_image(&Arc::new(hdr), PicFx::default()).is_none());
}

/// Scale to paper size (#2108): every page goes on the chosen paper, turned to the page's
/// orientation, with its text, links and Print Markup's balloons scaled onto it.
#[test]
fn pages_print_scaled_to_other_paper() {
    let size = |bytes: &[u8]| {
        let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).expect("parse");
        pdf.pages().iter().map(|p| p.media_box()).map(|r| (r.width().round(), r.height().round())).collect::<Vec<_>>()
    };
    let a4 = Some((595.28, 841.89));
    let d = sample();
    let plain = export(&d, &PdfOptions::default()).unwrap();
    assert!(size(&plain).iter().all(|s| *s == (612.0, 792.0)), "the sample is Letter");
    let on_a4 = export(&d, &PdfOptions { paper: a4, compress: false, ..Default::default() }).unwrap();
    assert!(size(&on_a4).iter().all(|s| *s == (595.0, 842.0)), "{:?}", size(&on_a4));
    assert_eq!(size(&on_a4).len(), size(&plain).len(), "the pagination is the document's");
    assert_eq!(squash(&extract_text(&on_a4).concat()), squash(&extract_text(&plain).concat()));
    // Link areas are scaled with the page: they stay on the narrower paper.
    let raw = String::from_utf8_lossy(&on_a4).into_owned();
    let rects: Vec<Vec<f32>> = raw
        .split("/Rect[")
        .skip(1)
        .filter_map(|r| r.split(']').next())
        .map(|r| r.split_whitespace().filter_map(|n| n.parse().ok()).collect())
        .collect();
    assert!(!rects.is_empty(), "the sample has links");
    for r in &rects {
        assert!(r.len() == 4 && r.iter().all(|v| (0.0..=842.0).contains(v)) && r[0] <= 595.28 && r[2] <= 595.28, "{r:?}");
    }
    // A landscape page gets landscape paper; Legal is taller than Letter.
    let mut wide = Document::from_text("Wide page");
    let s = &mut wide.last_section;
    (s.page_w, s.page_h) = (792.0, 612.0);
    let landscape = export(&wide, &PdfOptions { paper: a4, ..Default::default() }).unwrap();
    assert_eq!(size(&landscape), vec![(842.0, 595.0)]);
    let legal = export(&Document::from_text("Tall"), &PdfOptions { paper: Some((612.0, 1008.0)), ..Default::default() }).unwrap();
    assert_eq!(size(&legal), vec![(612.0, 1008.0)]);
    // Print Markup's page with balloons goes on the same paper.
    let mut c = Document::from_text("Quarterly figures are in.");
    let part = c.add_part(wordcraft_doc::PartKind::Comment, vec![para_block(Paragraph::with_text("Check the totals", CharProps::default()))]);
    c.comments.insert(0, wordcraft_doc::Comment { author: "Ada".into(), part, ..Default::default() });
    c.insert_object(&wordcraft_doc::Pos::body(0, 4), InlineObject::CommentStart { id: 0 }, &CharProps::default()).unwrap();
    let marked = export(&c, &PdfOptions { comments: true, include_markup: true, paper: a4, ..Default::default() }).unwrap();
    assert_eq!(size(&marked), vec![(595.0, 842.0)]);
    assert!(squash(&extract_text(&marked).concat()).contains("Check the totals"));
    // Hostile paper never panics: it prints the page as it is.
    for paper in [(f32::NAN, 1.0), (0.0, 0.0), (-5.0, f32::INFINITY)] {
        let bytes = export(&d, &PdfOptions { paper: Some(paper), ..Default::default() }).unwrap();
        assert_eq!(size(&bytes), size(&plain));
    }
}

/// #1500: gradient shape fills are exported as PDF shadings (axial and radial), and a
/// transparent fill with its opacity.
#[test]
fn shape_gradients_export_as_shadings() {
    use wordcraft_doc::fill::{Fill as ShapeFill, Gradient, GradientFlip, GradientKind, PathShape};
    use wordcraft_doc::wordart::GradStop;
    let stops = vec![GradStop { pos: 0.0, color: Rgb::BLACK, transparency: 0.0 }, GradStop { pos: 100.0, color: Rgb::WHITE, transparency: 0.0 }];
    let grad =
        |kind| ShapeFill::Gradient(Arc::new(Gradient { stops: stops.clone(), kind, tile: None, rot_with_shape: true, flip: GradientFlip::None }));
    let mut d = Document::from_text("");
    let at = wordcraft_doc::Pos { story: wordcraft_doc::StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 0 };
    for fill in [
        grad(GradientKind::Linear { angle: 90.0, scaled: false }),
        grad(GradientKind::Path { shape: PathShape::Circle, focus: [50.0; 4] }),
        ShapeFill::Solid { color: Rgb::WHITE, transparency: 70.0 },
    ] {
        let shape = InlineObject::Shape {
            kind: ShapeKind::Rectangle,
            w: 50.0,
            h: 50.0,
            fill: Some(fill),
            stroke: None,
            stroke_width: 0.0,
            float: Default::default(),
            story: None,
            freeform: None,
            effects: Default::default(),
            extra: Default::default(),
        };
        d.insert_object(&at, shape, &Default::default()).unwrap();
    }
    let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, ..Default::default() }).unwrap()).into_owned();
    assert!(raw.contains("/ShadingType 2"), "axial shading");
    assert!(raw.contains("/ShadingType 3"), "radial shading");
    assert!(raw.contains("/ca 0.3"), "30% opaque fill");
}

/// A tagged PDF of a paragraph with one blue rectangle placed by `float`: a text box showing
/// "Inside the box" when `text_box`.
fn tagged_shape_pdf(float: wordcraft_doc::para::Float, text_box: bool) -> String {
    use wordcraft_doc::para::ShapeKind;
    let mut d = Document::from_text("Body");
    let story = text_box
        .then(|| d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Inside the box", CharProps::default()))]));
    let kind = if text_box { ShapeKind::TextBox } else { ShapeKind::Rectangle };
    let shape = InlineObject::Shape {
        kind,
        w: 120.0,
        h: 60.0,
        fill: Some(wordcraft_doc::fill::Fill::solid(wordcraft_doc::props::Rgb(0, 0, 0xFF))),
        stroke: None,
        stroke_width: 0.0,
        float,
        story,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    d.insert_object(&wordcraft_doc::Pos::body(0, 4), shape, &Default::default()).unwrap();
    String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap()).into_owned()
}

/// A shape with a description is a Figure with it in tagged PDF, inline, rotated or floating; one
/// without, or marked decorative, stays an artifact screen readers skip, and so does a text box's
/// frame: its text is read as text, not replaced by its description.
#[test]
fn described_shapes_are_figures_with_their_description() {
    use wordcraft_doc::para::{AltText, Anchor, Float, Wrap};
    let described = AltText { text: "Arrow pointing to the exit".into(), ..Default::default() };
    let floating = Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 200.0, ..Default::default() };
    let cases = [
        ("inline", Float::default()),
        ("rotated inline", Float { rot: 30.0, ..Default::default() }),
        ("floating", floating.clone()),
        ("rotated floating", Float { rot: 30.0, ..floating }),
    ];
    for (name, float) in cases {
        let raw = tagged_shape_pdf(Float { alt: described.clone(), ..float.clone() }, false);
        assert!(raw.contains("/Alt(Arrow pointing to the exit)"), "{name}: a described shape is a Figure with its description");
        assert_eq!(raw.matches("/Alt(").count(), 1, "{name}: the described shape is one Figure");
        assert!(raw.contains("0 0 1 rg"), "{name}: the shape is drawn");
        assert!(!tagged_shape_pdf(float.clone(), false).contains("/Alt("), "{name}: an undescribed shape stays an artifact");
        let decorative = AltText { decorative: true, ..described.clone() };
        assert!(
            !tagged_shape_pdf(Float { alt: decorative, ..float.clone() }, false).contains("/Alt("),
            "{name}: a decorative shape stays an artifact"
        );
        let text_box = tagged_shape_pdf(Float { alt: described.clone(), ..float }, true);
        assert!(!text_box.contains("/Alt("), "{name}: a text box is not a Figure");
        assert_eq!(text_box.matches("/S/Sect").count(), 1, "{name}: one section for the text box");
        assert_eq!(text_box.matches("/S/P").count(), 2, "{name}: the text box's text is read as a paragraph");
    }
}

/// A floating text box showing story `part`, just below its anchor paragraph's first line.
fn floating_box(part: u32, wrap: wordcraft_doc::para::Wrap) -> InlineObject {
    use wordcraft_doc::para::{Anchor, Float, ShapeKind};
    InlineObject::Shape {
        kind: ShapeKind::TextBox,
        w: 90.0,
        h: 60.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 10.0, y: 18.0, ..Default::default() },
        story: Some(part),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    }
}

/// A paragraph of `text` anchoring `boxes` at its end.
fn anchoring(text: &str, boxes: Vec<InlineObject>) -> Arc<Block> {
    let mut p = Paragraph::with_text(text, CharProps::default());
    for b in boxes {
        p.insert_object(p.len(), b, &CharProps::default()).unwrap();
    }
    para_block(p)
}

/// A table of one row with these cells.
fn one_row<const N: usize>(cells: [Arc<Block>; N]) -> Arc<Block> {
    let mut t = Table::new(1, N, 400.0);
    for (cell, block) in t.rows[0].cells.iter_mut().zip(cells) {
        cell.blocks = vec![block];
    }
    Arc::new(Block::Table(t))
}

/// The tagged PDF's structure tree as `Table[TR[TD[P] TD[P]]] P`, checking each parent link.
fn structure(d: &Document) -> String {
    use hayro_syntax::Pdf;
    use hayro_syntax::object::{Dict, Name, Object};
    fn kids<'a>(dict: &Dict<'a>) -> Vec<Dict<'a>> {
        let all = match dict.get::<Object>(b"K") {
            Some(Object::Array(a)) => a.iter::<Dict>().collect(),
            Some(Object::Dict(one)) => vec![one],
            _ => Vec::new(),
        };
        all.into_iter().filter(|k| k.contains_key(b"S")).collect()
    }
    fn role(dict: &Dict) -> String {
        dict.get::<Name>(b"S").unwrap().as_str().to_owned()
    }
    fn list(parent: &Dict) -> String {
        let one = |k: &Dict| {
            assert_eq!(k.get_ref(b"P").map(Into::into), parent.obj_id(), "parent of {}", role(k));
            let inside = list(k);
            if inside.is_empty() { role(k) } else { format!("{}[{inside}]", role(k)) }
        };
        kids(parent).iter().map(one).collect::<Vec<_>>().join(" ")
    }
    let pdf = Pdf::new(export(d, &PdfOptions { tagged: true, ..Default::default() }).unwrap()).unwrap();
    let mut top = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap().get::<Dict>(b"StructTreeRoot").unwrap();
    if let [only] = &kids(&top)[..]
        && role(only) == "Document"
    {
        top = only.clone();
    }
    list(&top)
}

fn box_part(d: &mut Document, blocks: Vec<Arc<Block>>) -> u32 {
    d.add_part(wordcraft_doc::PartKind::TextBox, blocks)
}

/// #11448: the section of a text box anchored in a table cell is in that cell, read before the
/// later cells.
#[test]
fn a_text_box_anchored_in_a_table_cell_is_a_section_of_that_cell() {
    use wordcraft_doc::para::Wrap;
    for (wrap, cell) in [(Wrap::InFrontOfText, "P Sect[P]"), (Wrap::BehindText, "Sect[P] P")] {
        let mut d = Document::new();
        let part = box_part(&mut d, vec![anchoring("Inside", vec![])]);
        d.body = vec![one_row([anchoring("A", vec![floating_box(part, wrap)]), anchoring("B", vec![])])];
        assert_eq!(structure(&d), format!("Table[TR[TD[{cell}] TD[P]]]"));
    }
    // Also in a cell that holds nothing else.
    let mut d = Document::new();
    let part = box_part(&mut d, vec![anchoring("Inside", vec![])]);
    d.body = vec![one_row([anchoring("", vec![floating_box(part, Wrap::InFrontOfText)]), anchoring("B", vec![])])];
    assert_eq!(structure(&d), "Table[TR[TD[Sect[P]] TD[P]]]");
    // A box anchored straight in that box's text goes with it.
    let mut d = Document::new();
    let inner = box_part(&mut d, vec![anchoring("Inner", vec![])]);
    let outer = box_part(&mut d, vec![anchoring("Outer", vec![floating_box(inner, Wrap::InFrontOfText)])]);
    d.body = vec![one_row([anchoring("A", vec![floating_box(outer, Wrap::InFrontOfText)]), anchoring("B", vec![])])];
    assert_eq!(structure(&d), "Table[TR[TD[P Sect[P] Sect[P]] TD[P]]]");
    // A note's table stands at the root as the body's does.
    let mut d = Document::from_text("Body");
    let part = box_part(&mut d, vec![anchoring("Inside", vec![])]);
    let table = one_row([anchoring("A", vec![floating_box(part, Wrap::InFrontOfText)]), anchoring("B", vec![])]);
    let id = d.add_part(wordcraft_doc::PartKind::Footnote, vec![table]);
    let mark = InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id, custom: String::new() };
    d.insert_object(&wordcraft_doc::Pos::body(0, 4), mark, &CharProps::default()).unwrap();
    let tree = structure(&d);
    assert!(tree.ends_with("Table[TR[TD[P Sect[P]] TD[P]]]"), "{tree}");
}

/// Where no one cell can be told from the story alone, the section stays at the root: a box in a
/// table inside a text box (no second table there), linked boxes, one story shown twice.
#[test]
fn some_text_boxes_in_table_cells_keep_their_section_at_the_root() {
    use wordcraft_doc::para::Wrap;
    let boxed = |part| floating_box(part, Wrap::InFrontOfText);
    let mut d = Document::new();
    let inner = box_part(&mut d, vec![anchoring("Inner", vec![])]);
    let outer = box_part(&mut d, vec![one_row([anchoring("A", vec![]), anchoring("B", vec![boxed(inner)])])]);
    d.body = vec![anchoring("Body", vec![boxed(outer)])];
    assert_eq!(structure(&d), "P Sect[Table[TR[TD[P] TD[P]]]] Sect[P]");

    let mut d = Document::new();
    let head = box_part(&mut d, vec![anchoring(&"word ".repeat(40), vec![])]);
    let next = box_part(&mut d, Vec::new());
    d.parts.get_mut(&head).unwrap().body.next = Some(next);
    d.body = vec![one_row([anchoring("A", vec![boxed(head)]), anchoring("B", vec![boxed(next)])])];
    assert_eq!(structure(&d), "Table[TR[TD[P] TD[P]]] Sect[P]");

    let mut d = Document::new();
    let part = box_part(&mut d, vec![anchoring("Inside", vec![])]);
    d.body = vec![one_row([anchoring("A", vec![boxed(part)]), anchoring("B", vec![boxed(part)])])];
    let tree = structure(&d);
    assert!(tree.starts_with("Table[TR[TD[P] TD[P]]] Sect["), "{tree}");
}

#[test]
fn a_watermark_fills_its_box() {
    // Word stretches the watermark's text over its shape (`fitshape`): one em down the box's
    // height, the advance across its width, the box centred on the margins. WordCraft made the
    // text 70 % of the page diagonal, whatever the box.
    let mut d = Document::new();
    d.body = vec![para_block(Paragraph::with_text("Body", CharProps::default()))];
    d.settings.watermark = Some(Watermark { text: "COPY".into(), diagonal: false, size: Some([300.0, 80.0]), ..Default::default() });
    let frames = glyph_frames(&export(&d, &PdfOptions::default()).unwrap());
    // (Glyph space is a thousandth of the size.)
    let wm: Vec<&(f64, f64, f64)> = frames.iter().filter(|f| (f.2 * 1000.0 - 80.0).abs() < 0.01).collect();
    assert_eq!(wm.len(), 4, "four letters one box high: {frames:?}");
    let s = &d.last_section;
    let centre = f64::from(s.margin_left + (s.page_w - s.margin_left - s.margin_right) / 2.0);
    assert!((wm[0].0 - (centre - 150.0)).abs() < 0.05, "the text starts at the box's left edge: {wm:?}");
    // Stretched across (the box is wider than the text at 80 pt), the same for every letter.
    assert!(wm.iter().all(|f| f.1 > f.2 * 1.01 && (f.1 - wm[0].1).abs() < 1e-6), "{wm:?}");
}

/// Each glyph drawn as text: its origin and its horizontal and vertical scale, in page space.
fn glyph_frames(bytes: &[u8]) -> Vec<(f64, f64, f64)> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use hayro_syntax::Pdf;
    struct Frames(Vec<(f64, f64, f64)>);
    impl Device<'_> for Frames {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, _: &kurbo::BezPath, _: kurbo::Affine, _: &Paint<'_>, _: &PathDrawMode) {}
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn draw_glyph(&mut self, _: &Glyph<'_>, transform: kurbo::Affine, glyph: kurbo::Affine, _: &Paint<'_>, _: &GlyphDrawMode) {
            let [a, b, c, d, e, _] = (transform * glyph).as_coeffs();
            self.0.push((e, a.hypot(b), c.hypot(d)));
        }
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut f = Frames(Vec::new());
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut f);
    }
    f.0
}

#[test]
fn scaled_letters_are_stretched_not_spaced() {
    // `w:w` 200: the letters are twice as wide and stand where the layout put them (their
    // advances doubled), as in Word; at 100 they are drawn as they are.
    let frames = |scale: Option<f32>| {
        let mut d = Document::new();
        d.body = vec![para_block(Paragraph::with_text("HHH", CharProps { scale, ..Default::default() }))];
        glyph_frames(&export(&d, &PdfOptions::default()).unwrap())
    };
    let plain = frames(None);
    let wide = frames(Some(200.0));
    assert_eq!((plain.len(), wide.len()), (3, 3), "{plain:?} {wide:?}");
    for ((x, sx, sy), (wx, wsx, wsy)) in plain.iter().zip(&wide) {
        assert!((sx / sy - 1.0).abs() < 1e-3, "plain letters keep their shape: {sx} {sy}");
        assert!((wsx / wsy - 2.0).abs() < 1e-3, "scaled letters are twice as wide: {wsx} {wsy}");
        assert!((wsy - sy).abs() < 1e-3, "and as high");
        let (x0, w0) = (plain[0].0, wide[0].0);
        assert!(((wx - w0) - 2.0 * (x - x0)).abs() < 0.01, "pen positions follow the doubled advances: {wide:?} {plain:?}");
    }
}

/// The PDF's bytes, uncompressed, as text: content stream operators can be read directly.
fn raw_pdf(d: &Document) -> String {
    String::from_utf8_lossy(&export(d, &PdfOptions { compress: false, tagged: false, ..Default::default() }).unwrap()).into_owned()
}

#[test]
fn borders_are_dashed_with_words_patterns() {
    // Word draws a border's dots one width on and one off, its dashes three on and one off, and
    // dash-dot as three, one, one, one; underlines keep their own patterns.
    use wordcraft_doc::props::{Border, BorderStyle, Borders};
    let bordered = |style: BorderStyle, width: f32| {
        let mut p = Paragraph::with_text("Rule", CharProps::default());
        p.props.borders = Some(Borders { bottom: Some(Border { style, width, ..Default::default() }), ..Default::default() });
        para_block(p)
    };
    let mut d = Document::new();
    d.body = vec![bordered(BorderStyle::Dotted, 1.0), bordered(BorderStyle::Dashed, 2.0), bordered(BorderStyle::DotDash, 1.0)];
    let raw = raw_pdf(&d);
    assert!(raw.contains("[1 1]0 d") || raw.contains("[1 1] 0 d"), "the dotted border");
    assert!(raw.contains("[6 2]0 d") || raw.contains("[6 2] 0 d"), "the dashed border");
    assert!(raw.contains("[3 1 1 1]0 d") || raw.contains("[3 1 1 1] 0 d"), "the dash-dot border");
}

/// Exported text remains selectable; copies repeat complete padded sheet plans.
#[test]
fn imposed_pdf_keeps_text_sheet_geometry_and_copy_boundaries() {
    use crate::imposition::Imposition;
    let d = Document::from_text("PAGEONE\u{c}PAGETWO\u{c}PAGETHREE\u{c}PAGEFOUR\u{c}PAGEFIVE");
    for (mode, expected) in [
        (Imposition::NUp(2), vec!["PAGEONEPAGETWO", "PAGETHREEPAGEFOUR", "PAGEFIVE"]),
        (Imposition::NUp(4), vec!["PAGEONEPAGETWOPAGETHREEPAGEFOUR", "PAGEFIVE"]),
        (Imposition::Booklet { reverse: false }, vec!["PAGEONE", "PAGETWO", "PAGETHREE", "PAGEFOURPAGEFIVE"]),
        (Imposition::Booklet { reverse: true }, vec!["PAGEONE", "PAGETWO", "PAGETHREE", "PAGEFIVEPAGEFOUR"]),
    ] {
        for collate in [true, false] {
            let opts = PdfOptions {
                imposition: mode,
                sheet_copies: 2,
                sheet_collate: collate,
                tagged: false,
                paper: Some((612.0, 792.0)),
                ..Default::default()
            };
            let bytes = export(&d, &opts).unwrap();
            let actual: Vec<_> = extract_text(&bytes).iter().map(|s| s.split_whitespace().collect::<String>()).collect();
            let want: Vec<_> = if collate {
                expected.iter().chain(expected.iter()).copied().collect()
            } else if matches!(mode, Imposition::Booklet { .. }) {
                expected.chunks(2).flat_map(|pair| pair.iter().chain(pair.iter())).copied().collect()
            } else {
                expected.iter().flat_map(|p| [*p, *p]).collect()
            };
            assert_eq!(actual, want, "{mode:?}, collate={collate}");
            let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
            assert_eq!(pdf.pages().len(), want.len());
        }
    }
}

/// Every supported grid preserves chosen page order and stays within the sheet.
#[test]
fn imposed_grids_are_bounded_and_invalid_modes_fail() {
    use crate::imposition::Imposition;
    let doc = Document::from_text("a\u{c}b\u{c}c\u{c}d\u{c}e");
    let lay = layout(&doc, &mut Default::default(), &Default::default());
    for n in [2, 4, 6, 9, 16] {
        let sheets = Imposition::NUp(n).sheets(&lay, &[4, 1, 3, 0, 2], Some((595.0, 842.0))).unwrap();
        assert_eq!(sheets.len(), 5usize.div_ceil(n as usize));
        assert_eq!(sheets.iter().flat_map(|s| &s.slots).map(|s| s.page).collect::<Vec<_>>(), [4, 1, 3, 0, 2]);
        for sheet in sheets {
            for slot in sheet.slots {
                assert!(slot.x >= 0.0 && slot.y >= 0.0 && slot.x + slot.width <= sheet.width + 0.01 && slot.y + slot.height <= sheet.height + 0.01);
            }
        }
    }
    for n in [0, 1, 3, 255] {
        assert!(Imposition::NUp(n).sheets(&lay, &[0], None).is_err());
    }
    assert!(Imposition::NUp(2).sheets(&lay, &[usize::MAX], None).is_err());
    for paper in [(f32::NAN, 3.0), (0.0, 4.0), (1.0, f32::INFINITY), (20000.0, 2.0)] {
        assert!(Imposition::NUp(2).sheets(&lay, &[0], Some(paper)).is_err());
    }
}

/// A one-page booklet retains its blank back, and tags remain valid on multi-page sheet sides.
#[test]
fn imposed_tagged_pdf_and_blank_booklet_backs_are_valid() {
    use crate::imposition::Imposition;
    let doc = Document::from_text("Front cover");
    let bytes = export(&doc, &PdfOptions { imposition: Imposition::Booklet { reverse: false }, ..Default::default() }).unwrap();
    assert_eq!(extract_text(&bytes), ["Front cover".to_owned(), String::new()]);
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    assert_eq!(pdf.pages().len(), 2);
    for mode in [Imposition::NUp(2), Imposition::NUp(16), Imposition::Booklet { reverse: false }] {
        let bytes = export(&sample(), &PdfOptions { imposition: mode, ..Default::default() }).unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("/StructTreeRoot"));
        assert!(squash(&extract_text(&bytes).concat()).contains("Second page"));
    }
}

/// Internal links and heading outlines point to physical sheet pages after imposition.
#[test]
fn imposed_links_and_outlines_target_physical_sheets() {
    use crate::imposition::Imposition;
    use hayro_syntax::object::{Array, Dict};
    let bytes = export(&sample(), &PdfOptions { imposition: Imposition::NUp(2), ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    assert_eq!(pdf.pages().len(), 1);
    let physical = pdf.pages()[0].raw();
    let annotations = physical.get::<Array>(b"Annots").unwrap();
    let mut internal = 0;
    for annotation in annotations.iter::<Dict>() {
        if let Some(dest) = annotation.get::<Array>(b"Dest") {
            assert_eq!(dest.raw_iter().next().unwrap().as_obj_ref().map(Into::into), physical.obj_id());
            internal += 1;
        }
    }
    assert!(internal > 0);
    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    let mut entry = root.get::<Dict>(b"Outlines").unwrap().get::<Dict>(b"First");
    let mut headings = 0;
    while let Some(e) = entry {
        assert_eq!(e.get::<Array>(b"Dest").unwrap().raw_iter().next().unwrap().as_obj_ref().map(Into::into), physical.obj_id());
        headings += 1;
        entry = e.get::<Dict>(b"Next");
    }
    assert!(headings >= 2);
}

#[test]
fn pdf_inline_picture_links_use_the_drawn_rectangles() {
    use hayro_syntax::object::{Array, Dict, String as PdfString};

    let mut doc = Document::new();
    let media = doc.add_media(png(), "png");
    let wrapped = "https://example.com/wrapped-picture";
    let drawing = "https://example.com/drawing-picture";
    let text = "https://example.com/text-control";
    let picture = |link: Option<&str>, (w, h)| {
        let mut p = Paragraph::new();
        let img = InlineObject::Image {
            media: media.clone(),
            w,
            h,
            alt: "Test picture".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        p.insert_object(0, img, &CharProps { link: link.map(str::to_owned), ..Default::default() }).unwrap();
        para_block(p)
    };
    doc.body = vec![
        picture(Some(wrapped), (90., 45.)),
        picture(Some(drawing), (120., 60.)),
        para_block(Paragraph::with_text("Ordinary text link", CharProps { link: Some(text.into()), ..Default::default() })),
        picture(None, (48., 24.)),
        picture(Some("file:///unlinked-test.png"), (20., 10.)),
    ];
    let bytes = export(&doc, &PdfOptions::default()).unwrap();
    let drawn = pdf_drawn_images(&bytes);
    assert_eq!(drawn.len(), 4);
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let annotations = pdf.pages()[0].raw().get::<Array>(b"Annots").unwrap();
    let links: Vec<_> = annotations
        .iter::<Dict>()
        .map(|annot| {
            let uri = annot.get::<Dict>(b"A").unwrap().get::<PdfString>(b"URI").unwrap();
            let rect: Vec<_> = annot.get::<Array>(b"Rect").unwrap().iter::<f32>().map(f64::from).collect();
            (String::from_utf8_lossy(uri.as_ref()).into_owned(), kurbo::Rect::new(rect[0], rect[1], rect[2], rect[3]))
        })
        .collect();
    assert_eq!(links.iter().map(|(target, _)| target.as_str()).collect::<Vec<_>>(), [wrapped, drawing, text]);
    assert!(same_box(links[0].1, drawn[0].2), "{:?} {:?}", links[0], drawn[0]);
    assert!(same_box(links[1].1, drawn[1].2), "{:?} {:?}", links[1], drawn[1]);

    let without_links = export(&doc, &PdfOptions { links: false, ..Default::default() }).unwrap();
    assert_eq!(pdf_drawn_images(&without_links), drawn);
    let no_links = hayro_syntax::Pdf::new(without_links).unwrap();
    assert!(no_links.pages()[0].raw().get::<Array>(b"Annots").is_none_or(|a| a.iter::<Dict>().next().is_none()));
}

/// All painted path boxes across the PDF's pages, in PDF space (points, y up).
fn pdf_drawn_paths(bytes: &[u8]) -> Vec<kurbo::Rect> {
    use hayro_interpret::font::Glyph;
    use hayro_interpret::{
        BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
        interpret_page,
    };
    use kurbo::Shape;
    struct Ex(Vec<kurbo::Rect>);
    impl Device<'_> for Ex {
        fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
        fn set_blend_mode(&mut self, _: BlendMode) {}
        fn draw_path(&mut self, path: &kurbo::BezPath, t: kurbo::Affine, _: &Paint<'_>, _: &PathDrawMode) {
            self.0.push((t * path).bounding_box());
        }
        fn push_clip_path(&mut self, _: &ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
        fn draw_glyph(&mut self, _: &Glyph<'_>, _: kurbo::Affine, _: kurbo::Affine, _: &Paint<'_>, _: &GlyphDrawMode) {}
        fn draw_image(&mut self, _: Image<'_, '_>, _: kurbo::Affine) {}
        fn pop_clip_path(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).expect("parse");
    let cache = InterpreterCache::new();
    let mut ex = Ex(Vec::new());
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        interpret_page(page, &mut ctx, &mut ex);
    }
    ex.0
}

#[test]
fn pdf_inline_shape_group_and_chart_links_use_their_drawn_frames() {
    use hayro_syntax::object::{Array, Dict, String as PdfString};
    use wordcraft_doc::fill::Fill;
    use wordcraft_doc::freeform::{FreePath, Freeform};
    use wordcraft_doc::graphic::{Graphic, GraphicItem, GraphicKind, PathSeg, TextAlign};
    use wordcraft_doc::para::{AltText, CanvasStyle, Float, GroupChild, ShapeKind};
    use wordcraft_doc::props::Rgb;

    let mut doc = Document::new();
    let media = doc.add_media(png(), "png");
    let object_para = |obj: InlineObject, link: Option<&str>| {
        let mut p = Paragraph::new();
        p.insert_object(0, obj, &CharProps { link: link.map(str::to_owned), ..Default::default() }).unwrap();
        para_block(p)
    };
    let rect_shape = |w, h, float| InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w,
        h,
        fill: Some(Fill::solid(Rgb(40, 100, 180))),
        stroke: None,
        stroke_width: 0.0,
        float,
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let freeform = InlineObject::Shape {
        kind: ShapeKind::Freeform,
        w: 60.0,
        h: 30.0,
        fill: Some(Fill::solid(Rgb(60, 140, 80))),
        stroke: Some(Rgb::BLACK),
        stroke_width: 1.0,
        float: Default::default(),
        story: None,
        freeform: Some(Arc::new(Freeform {
            w: 60.0,
            h: 30.0,
            paths: vec![
                FreePath { pts: vec![[0.0, 0.0], [20.0, 0.0], [20.0, 30.0]], closed: true },
                FreePath { pts: vec![[40.0, 0.0], [60.0, 0.0], [60.0, 30.0]], closed: true },
            ],
            ..Default::default()
        })),
        effects: Default::default(),
        extra: Default::default(),
    };
    let image = |w, h| InlineObject::Image {
        media: media.clone(),
        w,
        h,
        alt: "Member".into(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    let group = |w, h, float, canvas| InlineObject::Group {
        w,
        h,
        float,
        ch_w: w,
        ch_h: h,
        children: vec![
            GroupChild { x: 0.0, y: 0.0, obj: image(w * 0.25, h) },
            GroupChild { x: w * 0.75, y: 0.0, obj: rect_shape(w * 0.25, h, Default::default()) },
        ],
        canvas,
    };
    let chart = |w, h, float| {
        let items = vec![
            GraphicItem::Shape {
                rect: [0.0, 0.0, w, h],
                kind: ShapeKind::Rectangle,
                fill: Some(Rgb(240, 240, 240)),
                stroke: Some(Rgb::BLACK),
                stroke_width: 1.0,
            },
            GraphicItem::Path {
                segs: vec![PathSeg::Move(10.0, h - 10.0), PathSeg::Line(w - 10.0, h - 10.0)],
                fill: None,
                stroke: Some(Rgb::BLACK),
                stroke_width: 1.0,
            },
            GraphicItem::Text {
                rect: [10.0, 5.0, w - 20.0, 16.0],
                text: "Q1".into(),
                size: 10.0,
                color: Rgb::BLACK,
                bold: false,
                align: TextAlign::Center,
                font: None,
                angle: 0.0,
            },
        ];
        InlineObject::Graphic {
            w,
            h,
            alt: "Sales chart".into(),
            float,
            graphic: Arc::new(Graphic { kind: GraphicKind::Chart, w, h, items, ..Default::default() }),
        }
    };

    let empty_chart = InlineObject::Graphic {
        w: 60.0,
        h: 30.0,
        alt: "Empty chart".into(),
        float: Default::default(),
        graphic: Arc::new(Graphic { kind: GraphicKind::Chart, w: 60.0, h: 30.0, items: Vec::new(), ..Default::default() }),
    };

    let u_shape = "https://example.com/shape";
    let u_described = "https://example.com/described-shape";
    let u_rot_shape = "https://example.com/rotated-shape";
    let u_freeform = "https://example.com/freeform";
    let u_group = "https://example.com/group";
    let u_canvas = "https://example.com/canvas";
    let u_rot_group = "https://example.com/rotated-group";
    let u_chart = "https://example.com/chart";
    let u_rot_chart = "https://example.com/rotated-chart";
    let u_text = "https://example.com/text-control";

    let described = Float { alt: AltText { text: "Badge".into(), ..Default::default() }, ..Default::default() };
    let rot90 = Float { rot: 90.0, ..Default::default() };
    let canvas_style = Some(CanvasStyle { fill: Some(Fill::solid(Rgb(230, 230, 250))), stroke: Some(Rgb::BLACK), stroke_width: 1.0 });

    doc.body = vec![
        object_para(rect_shape(100.0, 40.0, Default::default()), Some(u_shape)),
        object_para(rect_shape(80.0, 30.0, described), Some(u_described)),
        object_para(rect_shape(100.0, 20.0, rot90.clone()), Some(u_rot_shape)),
        object_para(freeform.clone(), Some(u_freeform)),
        object_para(group(120.0, 48.0, Default::default(), None), Some(u_group)),
        object_para(group(90.0, 36.0, Default::default(), canvas_style), Some(u_canvas)),
        object_para(group(80.0, 20.0, rot90.clone(), None), Some(u_rot_group)),
        object_para(chart(140.0, 60.0, Default::default()), Some(u_chart)),
        object_para(chart(90.0, 24.0, rot90), Some(u_rot_chart)),
        para_block(Paragraph::with_text("Ordinary text link", CharProps { link: Some(u_text.into()), ..Default::default() })),
        // Unlinked, empty, and unsafe-target controls produce no annotations.
        object_para(rect_shape(40.0, 20.0, Default::default()), None),
        object_para(empty_chart, Some("https://example.com/empty-chart")),
        object_para(group(40.0, 20.0, Default::default(), None), Some("file:///refused-group")),
        object_para(chart(40.0, 20.0, Default::default()), Some("javascript:alert(1)")),
    ];

    let read_links = |bytes: &[u8]| {
        let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).unwrap();
        let mut out = Vec::new();
        for page in pdf.pages().iter() {
            let Some(annotations) = page.raw().get::<Array>(b"Annots") else { continue };
            for annot in annotations.iter::<Dict>() {
                let uri = annot.get::<Dict>(b"A").unwrap().get::<PdfString>(b"URI").unwrap();
                let rect: Vec<_> = annot.get::<Array>(b"Rect").unwrap().iter::<f32>().map(f64::from).collect();
                out.push((String::from_utf8_lossy(uri.as_ref()).into_owned(), kurbo::Rect::new(rect[0], rect[1], rect[2], rect[3])));
            }
        }
        out
    };

    let bytes = export(&doc, &PdfOptions::default()).unwrap();
    let drawn_images = pdf_drawn_images(&bytes);
    let drawn_paths = pdf_drawn_paths(&bytes);
    let links = read_links(&bytes);

    assert_eq!(
        links.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(),
        [u_shape, u_described, u_rot_shape, u_freeform, u_group, u_canvas, u_rot_group, u_chart, u_rot_chart, u_text]
    );
    // Shape, described shape, rotated shape
    assert!(same_box(links[0].1, drawn_paths[0]), "{:?} {:?}", links[0], drawn_paths[0]);
    assert!(same_box(links[1].1, drawn_paths[1]), "{:?} {:?}", links[1], drawn_paths[1]);
    assert!(same_box(links[2].1, drawn_paths[2]), "{:?} {:?}", links[2], drawn_paths[2]);
    assert!(links[2].1.height() > links[2].1.width(), "rotated shape box should be upright: {:?}", links[2].1);
    // Freeform: union of its two subpaths (each drawn with fill and stroke)
    assert!(same_box(links[3].1, drawn_paths[3].union(drawn_paths[5])), "{:?}", links[3]);
    // Group: union of member image (drawn_images[0]) and member shape (drawn_paths[7])
    assert!(same_box(links[4].1, drawn_images[0].2.union(drawn_paths[7])), "{:?}", links[4]);
    // Drawing canvas: canvas background (drawn_paths[8])
    assert!(same_box(links[5].1, drawn_paths[8]), "{:?} {:?}", links[5], drawn_paths[8]);
    // Rotated group: union of member image (drawn_images[2]) and member shape (drawn_paths[11])
    assert!(same_box(links[6].1, drawn_images[2].2.union(drawn_paths[11])), "{:?}", links[6]);
    assert!(links[6].1.height() > links[6].1.width(), "rotated group box should be upright: {:?}", links[6].1);
    // Chart: chart background box (drawn_paths[12])
    assert!(same_box(links[7].1, drawn_paths[12]), "{:?} {:?}", links[7], drawn_paths[12]);
    // Rotated chart: chart background box (drawn_paths[15])
    assert!(same_box(links[8].1, drawn_paths[15]), "{:?} {:?}", links[8], drawn_paths[15]);
    assert!(links[8].1.height() > links[8].1.width(), "rotated chart box should be upright: {:?}", links[8].1);

    // Tagged PDF preserves the exact same link annotations.
    let tagged = export(&doc, &PdfOptions { tagged: true, ..Default::default() }).unwrap();
    assert_eq!(read_links(&tagged), links);

    // Disabling links leaves drawn visuals unchanged and emits no annotations.
    let without_links = export(&doc, &PdfOptions { links: false, ..Default::default() }).unwrap();
    assert_eq!(pdf_drawn_images(&without_links), drawn_images);
    assert_eq!(pdf_drawn_paths(&without_links), drawn_paths);
    assert!(read_links(&without_links).is_empty());
}

#[test]
fn pdf_inline_object_links_handle_invisible_graphics_adjacent_text_and_table_tags() {
    use hayro_syntax::object::{Array, Dict, Name, Object, String as PdfString};
    use wordcraft_doc::fill::Fill;
    use wordcraft_doc::graphic::{Graphic, GraphicItem, GraphicKind};
    use wordcraft_doc::para::ShapeKind;
    use wordcraft_doc::props::Rgb;

    let mut doc = Document::new();
    let link_url = "https://example.com/shared";
    let link_props = CharProps { link: Some(link_url.into()), ..Default::default() };
    let rect_shape = |w, h| InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w,
        h,
        fill: Some(Fill::solid(Rgb(40, 100, 180))),
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let invisible_graphic = InlineObject::Graphic {
        w: 60.0,
        h: 30.0,
        alt: "Invisible graphic".into(),
        float: Default::default(),
        graphic: Arc::new(Graphic {
            kind: GraphicKind::Chart,
            w: 60.0,
            h: 30.0,
            items: vec![
                GraphicItem::Shape { rect: [0.0, 0.0, 60.0, 30.0], kind: ShapeKind::Rectangle, fill: None, stroke: None, stroke_width: 0.0 },
                GraphicItem::Path { segs: Vec::new(), fill: Some(Rgb::BLACK), stroke: None, stroke_width: 1.0 },
                GraphicItem::Path {
                    segs: vec![wordcraft_doc::graphic::PathSeg::Move(0.0, 0.0), wordcraft_doc::graphic::PathSeg::Line(10.0, 10.0)],
                    fill: None,
                    stroke: None,
                    stroke_width: 0.0,
                },
            ],
            ..Default::default()
        }),
    };

    // 1. Invisible graphic items must not produce a link annotation.
    let mut inv_p = Paragraph::new();
    inv_p.insert_object(0, invisible_graphic, &CharProps { link: Some("https://example.com/invisible".into()), ..Default::default() }).unwrap();

    // 2. "Left" + <inline shape> + "Right" sharing one URL keeps three separate link rects.
    let mut wide_p = Paragraph::with_text("Left", link_props.clone());
    wide_p.insert_object(wide_p.len(), rect_shape(40.0, 16.0), &link_props).unwrap();
    wide_p.insert_text(wide_p.len(), "Right", &link_props).unwrap();

    let mut narrow_p = Paragraph::with_text("L", link_props.clone());
    narrow_p.insert_object(narrow_p.len(), rect_shape(6.0, 16.0), &link_props).unwrap();
    narrow_p.insert_text(narrow_p.len(), "R", &link_props).unwrap();

    // 3. Linked inline shape inside a table cell keeps its /Link structure element inside <Table>/<TD>.
    let mut cell_p = Paragraph::new();
    cell_p
        .insert_object(0, rect_shape(32.0, 14.0), &CharProps { link: Some("https://example.com/cell-shape".into()), ..Default::default() })
        .unwrap();
    let mut tbl = Table::new(1, 1, 200.0);
    tbl.rows[0].cells[0].blocks = vec![para_block(cell_p)];

    doc.body = vec![para_block(inv_p), para_block(wide_p), para_block(narrow_p), Arc::new(Block::Table(tbl))];

    let bytes = export(&doc, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let mut annots = Vec::new();
    for page in pdf.pages().iter() {
        let Some(arr) = page.raw().get::<Array>(b"Annots") else { continue };
        for annot in arr.iter::<Dict>() {
            let uri = annot.get::<Dict>(b"A").unwrap().get::<PdfString>(b"URI").unwrap();
            let rect: Vec<_> = annot.get::<Array>(b"Rect").unwrap().iter::<f32>().map(f64::from).collect();
            annots.push((String::from_utf8_lossy(uri.as_ref()).into_owned(), kurbo::Rect::new(rect[0], rect[1], rect[2], rect[3])));
        }
    }
    let uris: Vec<&str> = annots.iter().map(|(u, _)| u.as_str()).collect();
    assert_eq!(uris, [link_url, link_url, link_url, link_url, link_url, link_url, "https://example.com/cell-shape"]);
    // For both wide_p (indices 0,1,2) and narrow_p (indices 3,4,5), neither text link overlaps the shape rect.
    for base in [0usize, 3] {
        let shape_r = annots[base].1;
        let left_r = annots[base + 1].1;
        let right_r = annots[base + 2].1;
        assert!(left_r.x1 <= shape_r.x0 + 0.5, "left {left_r:?} overlapped shape {shape_r:?}");
        assert!(right_r.x0 >= shape_r.x1 - 0.5, "right {right_r:?} overlapped shape {shape_r:?}");
    }

    // Verify the table cell's /Link is nested inside /Table (not standalone at the Document root).
    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    let tree = root.get::<Dict>(b"StructTreeRoot").unwrap();
    let mut children: Vec<Dict> = match tree.get::<Object>(b"K") {
        Some(Object::Array(a)) => a.iter::<Dict>().collect(),
        Some(Object::Dict(d)) => vec![d],
        _ => Vec::new(),
    };
    while let [only] = children.as_slice()
        && only.get::<Name>(b"S").is_some_and(|s| s.as_str() == "Document")
    {
        children = match only.get::<Object>(b"K") {
            Some(Object::Array(a)) => a.iter::<Dict>().collect(),
            Some(Object::Dict(d)) => vec![d],
            _ => Vec::new(),
        };
    }
    let table_dict = children.iter().find(|d| d.get::<Name>(b"S").is_some_and(|s| s.as_ref() == b"Table")).expect("Table structure element");
    fn count_role(d: &Dict, role: &[u8]) -> usize {
        let mut n = usize::from(d.get::<Name>(b"S").is_some_and(|s| s.as_ref() == role));
        match d.get::<Object>(b"K") {
            Some(Object::Array(a)) => {
                for item in a.iter::<Object>() {
                    if let Object::Dict(child) = item {
                        n += count_role(&child, role);
                    }
                }
            }
            Some(Object::Dict(child)) => n += count_role(&child, role),
            _ => {}
        }
        n
    }
    let root_links: usize =
        children.iter().filter(|d| !d.get::<Name>(b"S").is_some_and(|s| s.as_ref() == b"Table")).map(|d| count_role(d, b"Link")).sum();
    let table_links = count_role(table_dict, b"Link");
    assert_eq!(root_links, 6, "only the 6 body links sit outside Table: {root_links}");
    assert_eq!(table_links, 1, "cell inline shape link must nest inside Table: {table_links}");
}

#[test]
fn pdf_rtl_text_link_keeps_intervening_object_separate_and_merges_adjacent_runs() {
    use hayro_syntax::object::{Array, Dict, String as PdfString};
    use wordcraft_doc::fill::Fill;
    use wordcraft_doc::para::ShapeKind;
    use wordcraft_doc::props::Rgb;

    let rect_shape = |w, h| InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w,
        h,
        fill: Some(Fill::solid(Rgb(40, 100, 180))),
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };

    let mut doc = Document::new();
    let text_url = "https://example.com/rtl-text";
    let shape_url = "https://example.com/rtl-shape";
    let merged_url = "https://example.com/rtl-merged";
    let text_props = CharProps { link: Some(text_url.into()), ..Default::default() };
    let shape_props = CharProps { link: Some(shape_url.into()), ..Default::default() };

    // 1. RTL paragraph: text + narrow inline shape (smaller than font size) + text.
    //    The two text links must not merge across the intervening object.
    let mut p_sep = Paragraph::with_text("שלום", text_props.clone());
    p_sep.props.bidi = Some(true);
    p_sep.insert_object(p_sep.len(), rect_shape(6.0, 16.0), &shape_props).unwrap();
    p_sep.insert_text(p_sep.len(), "עולם", &text_props).unwrap();

    // 2. RTL paragraph: two adjacent styled runs sharing one URL without an intervening object
    //    still merge into one link annotation.
    let mut p_merge = Paragraph::with_text("שלום", CharProps { link: Some(merged_url.into()), ..Default::default() });
    p_merge.props.bidi = Some(true);
    p_merge.insert_text(p_merge.len(), "עולם", &CharProps { link: Some(merged_url.into()), bold: Some(true), ..Default::default() }).unwrap();

    doc.body = vec![para_block(p_sep), para_block(p_merge)];

    let bytes = export(&doc, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let mut annots = Vec::new();
    for page in pdf.pages().iter() {
        let Some(arr) = page.raw().get::<Array>(b"Annots") else { continue };
        for annot in arr.iter::<Dict>() {
            let uri = annot.get::<Dict>(b"A").unwrap().get::<PdfString>(b"URI").unwrap();
            let rect: Vec<_> = annot.get::<Array>(b"Rect").unwrap().iter::<f32>().map(f64::from).collect();
            annots.push((String::from_utf8_lossy(uri.as_ref()).into_owned(), kurbo::Rect::new(rect[0], rect[1], rect[2], rect[3])));
        }
    }
    let uris: Vec<&str> = annots.iter().map(|(u, _)| u.as_str()).collect();
    assert_eq!(uris, [shape_url, text_url, text_url, merged_url], "RTL runs split across shape and merge when adjacent: {annots:?}");
    let shape_r = annots[0].1;
    let (a, b) = (annots[1].1, annots[2].1);
    let (left_rtl, right_rtl) = if a.x0 <= b.x0 { (a, b) } else { (b, a) };
    assert!(right_rtl.x0 >= shape_r.x1 - 0.5, "right RTL text {right_rtl:?} overlapped shape {shape_r:?}");
    assert!(left_rtl.x1 <= shape_r.x0 + 0.5, "left RTL text {left_rtl:?} overlapped shape {shape_r:?}");
}

#[test]
fn pdf_taller_text_link_does_not_expand_over_earlier_gap_object() {
    use hayro_syntax::object::{Array, Dict, String as PdfString};
    use wordcraft_doc::fill::Fill;
    use wordcraft_doc::para::ShapeKind;
    use wordcraft_doc::props::Rgb;

    let rect_shape = |w, h| InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w,
        h,
        fill: Some(Fill::solid(Rgb(40, 100, 180))),
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };

    let mut doc = Document::new();
    let text_url = "https://example.com/text";
    let shape_url = "https://example.com/shape";
    let merged_url = "https://example.com/merged";
    let raised = CharProps { size: Some(10.0), position: Some(8.5), link: Some(text_url.into()), ..Default::default() };
    let tall = CharProps { size: Some(20.0), link: Some(text_url.into()), ..Default::default() };
    let shape_props = CharProps { link: Some(shape_url.into()), ..Default::default() };

    // 1. Raised text A + small inline shape underneath + raised text B + taller unraised text C:
    //    A and B merge above the shape, while C must not expand the A+B rect downward over the shape.
    let mut p_obj = Paragraph::with_text("A", raised.clone());
    p_obj.insert_object(p_obj.len(), rect_shape(6.0, 5.0), &shape_props).unwrap();
    p_obj.insert_text(p_obj.len(), "B", &raised).unwrap();
    p_obj.insert_text(p_obj.len(), "C", &tall).unwrap();

    // 2. Without an overlapping object, raised text + taller unraised text sharing a URL still merge.
    let mut p_merge =
        Paragraph::with_text("A", CharProps { size: Some(10.0), position: Some(8.5), link: Some(merged_url.into()), ..Default::default() });
    p_merge.insert_text(p_merge.len(), "C", &CharProps { size: Some(20.0), link: Some(merged_url.into()), ..Default::default() }).unwrap();

    doc.body = vec![para_block(p_obj), para_block(p_merge)];

    let bytes = export(&doc, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let mut annots = Vec::new();
    for page in pdf.pages().iter() {
        let Some(arr) = page.raw().get::<Array>(b"Annots") else { continue };
        for annot in arr.iter::<Dict>() {
            let uri = annot.get::<Dict>(b"A").unwrap().get::<PdfString>(b"URI").unwrap();
            let rect: Vec<_> = annot.get::<Array>(b"Rect").unwrap().iter::<f32>().map(f64::from).collect();
            annots.push((String::from_utf8_lossy(uri.as_ref()).into_owned(), kurbo::Rect::new(rect[0], rect[1], rect[2], rect[3])));
        }
    }
    let uris: Vec<&str> = annots.iter().map(|(u, _)| u.as_str()).collect();
    assert_eq!(uris, [shape_url, text_url, text_url, merged_url], "taller run must not merge over earlier-gap shape: {annots:?}");
    let shape_r = annots[0].1;
    for (_, text_r) in &annots[1..3] {
        let overlaps = text_r.x0 < shape_r.x1 - 0.5 && text_r.x1 > shape_r.x0 + 0.5 && text_r.y0 < shape_r.y1 - 0.5 && text_r.y1 > shape_r.y0 + 0.5;
        assert!(!overlaps, "text link {text_r:?} overlapped earlier-gap shape {shape_r:?}");
    }
}

/// A floating picture's link becomes an annotation over the picture as drawn, as an inline
/// picture's does (#10018).
#[test]
fn pdf_floating_picture_link_covers_the_drawn_picture() {
    use hayro_syntax::object::{Array, Dict, String as PdfString};
    use wordcraft_doc::para::{Anchor, Float, Wrap};

    let mut doc = Document::new();
    let media = doc.add_media(png(), "png");
    let target = "https://example.com/floating-picture";
    let mut p = Paragraph::with_text("Anchor", CharProps::default());
    let img = InlineObject::Image {
        media,
        w: 120.0,
        h: 60.0,
        alt: "Test picture".into(),
        float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 200.0, y: 300.0, ..Default::default() },
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, img, &CharProps { link: Some(target.into()), ..Default::default() }).unwrap();
    doc.body = vec![para_block(p)];
    let bytes = export(&doc, &PdfOptions::default()).unwrap();
    let drawn = pdf_drawn_images(&bytes);
    assert_eq!(drawn.len(), 1);
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let links: Vec<_> = pdf.pages()[0]
        .raw()
        .get::<Array>(b"Annots")
        .into_iter()
        .flat_map(|a| a.iter::<Dict>().collect::<Vec<_>>())
        .map(|annot| {
            let uri = annot.get::<Dict>(b"A").unwrap().get::<PdfString>(b"URI").unwrap();
            let rect: Vec<_> = annot.get::<Array>(b"Rect").unwrap().iter::<f32>().map(f64::from).collect();
            (String::from_utf8_lossy(uri.as_ref()).into_owned(), kurbo::Rect::new(rect[0], rect[1], rect[2], rect[3]))
        })
        .collect();
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!(links[0].0, target);
    assert!(same_box(links[0].1, drawn[0].2), "{:?} {:?}", links[0], drawn[0]);
}

#[test]
fn only_safe_link_targets_become_annotations() {
    use hayro_syntax::object::{Array, Dict, String as PdfString};

    let mut d = Document::new();
    d.body =
        ["https://example.com/", "mailto:ada@example.com", "javascript:alert(1)", "file:///etc/passwd", "data:text/html,hi", r"\\server\share\f.doc"]
            .into_iter()
            .map(|url| para_block(Paragraph::with_text("Click here", CharProps { link: Some(url.into()), ..Default::default() })))
            .collect();
    let bytes = export(&d, &PdfOptions::default()).unwrap();
    assert_eq!(squash(&extract_text(&bytes)[0]).matches("Click here").count(), 6, "unlinked text stays");
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let uris: Vec<String> = pdf.pages()[0]
        .raw()
        .get::<Array>(b"Annots")
        .into_iter()
        .flat_map(|a| a.iter::<Dict>().collect::<Vec<_>>())
        .map(|a| {
            let uri = a.get::<Dict>(b"A").unwrap().get::<PdfString>(b"URI").unwrap();
            String::from_utf8_lossy(uri.as_ref()).into_owned()
        })
        .collect();
    assert_eq!(uris, ["https://example.com/", "mailto:ada@example.com"]);
}

/// A glyph's text runs to the first later glyph with a cluster past its own (the end of the text
/// without one), found in one pass: a long run of glyphs sharing a cluster used to rescan the rest
/// of the run for every glyph.
#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn cluster_ends_match_the_next_larger_cluster_in_linear_time() {
    let brute = |cl: &[usize], len: usize| -> Vec<usize> {
        (0..cl.len()).map(|i| cl.iter().skip(i + 1).copied().find(|n| *n > cl[i]).unwrap_or(len)).collect::<Vec<_>>()
    };
    for cl in [vec![], vec![0], vec![0, 0, 3, 3, 5], vec![5, 3, 3, 0], vec![2, 0, 4, 1, 1, 6, 3], vec![0, 7, 2, 2, 9, 1]] {
        assert_eq!(cluster_ends(&cl, 10), brute(&cl, 10), "{cl:?}");
    }
    // One base letter and a million combining marks in its cluster, then one more letter.
    // Milliseconds; the rescan (`brute`) took 2.9 s at 50,000 and grows with the square, so
    // about 20 minutes here.
    let n = 1_000_000;
    let mut cl = vec![0; n + 1];
    cl.push(2 * n + 2);
    let start = std::time::Instant::now();
    let ends = cluster_ends(&cl, 2 * n + 4);
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "{:?}", start.elapsed());
    assert!(ends[..=n].iter().all(|e| *e == 2 * n + 2));
    assert_eq!(ends.last(), Some(&(2 * n + 4)));
}

/// A run's baseline is the y most of its glyphs share, ties to the lower bits; a run on one
/// baseline (the common case) gives its y without counting.
#[test]
fn baseline_is_the_most_shared_y() {
    assert_eq!(baseline(&[]), None);
    assert_eq!(baseline(&[(1, 0.0, 7.5)]), Some(7.5));
    assert_eq!(baseline(&[(1, 0.0, 7.5), (2, 3.0, 7.5), (3, 6.0, 7.5)]), Some(7.5));
    assert_eq!(baseline(&[(1, 0.0, 7.5), (2, 3.0, 4.0), (3, 6.0, 7.5)]), Some(7.5));
    assert_eq!(baseline(&[(1, 0.0, 9.0), (2, 3.0, 4.0)]), Some(4.0));
    assert_eq!(baseline(&[(1, 0.0, -0.0), (2, 3.0, 0.0)]), Some(0.0));
}

/// #3614: tagging separately placed pictures must not count every preceding object again.
#[test]
fn figure_tag_lookups_do_not_rescan_long_paragraphs() {
    use wordcraft_doc::para::{AltText, Float, OBJ, Run};
    use wordcraft_geom::{Rect, Spin};
    let fixture = |n: usize| {
        let mut d = Document::new();
        let media = d.add_media(png(), "png");
        let mut p = Paragraph::new();
        // Invisible markers dominate the paragraph, not drawing or PDF compression work.
        p.text = OBJ.to_string().repeat(16 * n);
        p.objects = (0..16 * n).map(|_| InlineObject::BookmarkEnd { name: "absent".into() }).collect();
        let mut items = Vec::new();
        for i in 0..n {
            let off = p.len();
            p.text.push(OBJ);
            p.objects.push(InlineObject::Image {
                media: media.clone(),
                w: 1.0,
                h: 1.0,
                alt: format!("Figure {i}"),
                float: Float { alt: AltText { decorative: i % 2 == 0, ..Default::default() }, ..Default::default() },
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            });
            items.push(Placed::Image {
                rect: Rect::new(72.0, 72.0, 1.0, 1.0),
                media: media.clone(),
                crop: [0.0; 4],
                fx: Default::default(),
                story: StoryRef::Body,
                path: DocPath::top(0),
                off,
                spin: Spin::default(),
            });
        }
        p.runs = vec![Run { len: p.len(), props: CharProps::default() }];
        // Reuse a real empty page to isolate PDF export from pagination cost.
        let mut lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        lay.pages[0].items = items;
        d.body = vec![para_block(p)];
        (d, lay)
    };
    let ((small, small_lay), (big, big_lay)) = (fixture(1_000), fixture(8_000));
    let opts = PdfOptions { compress: false, tagged: true, ..Default::default() };
    let (t1, t8, ratio) = cost_ratio(
        8,
        || {
            std::hint::black_box(export_layout(&small, &small_lay, &opts).unwrap());
        },
        || {
            std::hint::black_box(export_layout(&big, &big_lay, &opts).unwrap());
        },
    );
    eprintln!("figure tagging n {t1:.4}s, 8n {t8:.4}s, ratio {ratio:.2}");
    assert!(ratio < 24.0, "8x the figures cost {ratio:.2}x CPU ({t1:.4}s -> {t8:.4}s)");
    let raw = String::from_utf8_lossy(&export_layout(&small, &small_lay, &opts).unwrap()).into_owned();
    assert_eq!(raw.matches("/Alt(").count(), 500);
    assert!(raw.contains("/Alt(Figure 1)"));
    assert!(!raw.contains("/Alt(Figure 0)"));
}

/// The lookup key includes the story and table path; selected/repeated pages retain each alt.
#[test]
fn figure_tags_keep_story_paths_and_reordered_pages() {
    use wordcraft_doc::graphic::{Graphic, GraphicKind};
    use wordcraft_doc::para::{AltText, Float};
    use wordcraft_doc::{Part, PartKind};
    use wordcraft_geom::{Rect, Spin};
    let mut d = Document::new();
    let media = d.add_media(png(), "png");
    let image = |alt: &str, decorative: bool| InlineObject::Image {
        media: media.clone(),
        w: 5.0,
        h: 5.0,
        alt: alt.into(),
        float: Float { alt: AltText { decorative, ..Default::default() }, ..Default::default() },
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    let para = |object| {
        let mut p = Paragraph::with_text("é", CharProps::default());
        p.insert_object(2, object, &Default::default()).unwrap();
        p
    };
    let mut lay = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let mut body = para(image("Body picture", false));
    body.insert_object(body.len(), image("Decorative", true), &Default::default()).unwrap();
    let graphic = Arc::new(Graphic { kind: GraphicKind::Diagram, ..Default::default() });
    let mut table = Table::new(1, 1, 200.0);
    table.rows[0].cells[0].blocks = vec![para_block(para(InlineObject::Graphic {
        w: 5.0,
        h: 5.0,
        alt: "Cell diagram".into(),
        float: Default::default(),
        graphic: graphic.clone(),
    }))];
    d.body = vec![para_block(body), Arc::new(Block::Table(table))];
    d.parts.insert(7, Part { kind: PartKind::Endnote, blocks: vec![para_block(para(image("Part picture", false)))], ..Default::default() });
    let placed = |story, path, off| Placed::Image {
        rect: Rect::new(72.0, 72.0, 5.0, 5.0),
        media: media.clone(),
        crop: [0.0; 4],
        fx: Default::default(),
        story,
        path,
        off,
        spin: Spin::default(),
    };
    lay.pages[0].items = vec![
        placed(StoryRef::Body, DocPath::top(0), 5),
        Placed::Graphic {
            rect: Rect::new(80.0, 72.0, 5.0, 5.0),
            graphic,
            story: StoryRef::Body,
            path: DocPath(vec![1, 0, 0, 0]),
            off: 2,
            spin: Spin::default(),
        },
        placed(StoryRef::Body, DocPath::top(0), 2),
    ];
    let mut second = lay.pages[0].clone();
    second.items = vec![placed(StoryRef::Part(7), DocPath::top(0), 2), placed(StoryRef::Body, DocPath::top(0), 2)];
    lay.pages.push(second);
    use hayro_syntax::content::ops::TypedInstruction;
    use hayro_syntax::object::{Array, Dict, Name, String as PdfString};
    // Read serialized structure elements rather than inferring their role from an alt string.
    fn described<'a>(dict: Dict<'a>, out: &mut Vec<Dict<'a>>) {
        if dict.get::<PdfString<'_>>(b"Alt").is_some() {
            out.push(dict.clone());
        }
        if let Some(kids) = dict.get::<Array<'_>>(b"K") {
            for child in kids.iter::<Dict<'_>>() {
                described(child, out);
            }
        }
    }
    for tagged in [true, false] {
        let bytes = export_layout(&d, &lay, &PdfOptions { tagged, compress: false, pages: Some(vec![1, 0, 1]), ..Default::default() }).unwrap();
        let raw = String::from_utf8_lossy(&bytes);
        assert_eq!(hayro_syntax::Pdf::new(bytes.clone()).unwrap().pages().len(), 3);
        assert_eq!(raw.matches("/Alt(Body picture)").count(), if tagged { 3 } else { 0 });
        assert_eq!(raw.matches("/Alt(Part picture)").count(), if tagged { 2 } else { 0 });
        assert_eq!(raw.matches("/Alt(Cell diagram)").count(), usize::from(tagged));
        assert!(!raw.contains("/Alt(Decorative)"));
        let pdf = hayro_syntax::Pdf::new(bytes.clone()).unwrap();
        let catalog = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()).unwrap();
        let tree = catalog.get::<Dict<'_>>(b"StructTreeRoot");
        assert_eq!(tree.is_some(), tagged);
        let mut figures = Vec::new();
        if let Some(tree) = tree {
            described(tree, &mut figures);
        }
        let expected = [["Part picture", "Body picture"], ["Cell diagram", "Body picture"], ["Part picture", "Body picture"]];
        for (i, page) in pdf.pages().iter().enumerate() {
            let alts: Vec<_> = figures
                .iter()
                .filter(|f| f.get::<Dict<'_>>(b"Pg").as_ref() == Some(page.raw()))
                .map(|f| {
                    assert_eq!(f.get::<Name<'_>>(b"S").as_deref(), Some(b"Figure".as_slice()), "described image/graphic role");
                    pdf_text_string(f.get::<PdfString<'_>>(b"Alt").unwrap().as_bytes())
                })
                .collect();
            assert_eq!(alts, if tagged { expected[i].to_vec() } else { Vec::new() }, "output page {i} alt sequence");
            let mut marked = Vec::new();
            let mut pictures = Vec::new();
            let mut ops = page.typed_operations();
            while let Some(op) = ops.next() {
                match op {
                    TypedInstruction::BeginMarkedContent(bmc) => marked.push(bmc.0.as_ref() == b"Artifact"),
                    TypedInstruction::BeginMarkedContentWithProperties(bdc) => marked.push(bdc.0.as_ref() == b"Artifact"),
                    TypedInstruction::EndMarkedContent(_) => {
                        marked.pop();
                    }
                    TypedInstruction::XObject(_) => pictures.push(marked.contains(&true)),
                    _ => {}
                }
            }
            // Only output page 1 has the cached decorative picture, painted before the body figure.
            assert_eq!(pictures, vec![tagged && i == 1, false], "cached picture Artifact roles on output page {i}");
        }
    }
}

/// The exported PDF shows a body page reference's page and Word's error for a missing bookmark,
/// as Word's export does, where the document stores "9" for both.
#[test]
fn exported_page_references_show_the_page_or_words_error() {
    use hayro_syntax::object::{Array, Dict};

    let field =
        |instr: &str| InlineObject::Field { instr: instr.into(), result: "9".into(), locked: false, dirty: false, code: false, form: String::new() };
    let mut d = Document::from_text("See \nUnlinked \nMissing \nTarget");
    for (i, instr) in [(0, r"PAGEREF Target \h"), (1, "PAGEREF Target"), (2, r"PAGEREF NoSuchMark \h")] {
        let p = d.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(i)).unwrap();
        let n = p.len();
        p.insert_object(n, field(instr), &CharProps::default()).unwrap();
    }
    let target = d.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(3)).unwrap();
    target.props.page_break_before = Some(true);
    target.insert_object(0, InlineObject::BookmarkStart { name: "Target".into() }, &CharProps::default()).unwrap();
    let bytes = export(&d, &PdfOptions::default()).unwrap();
    let text = extract_text(&bytes);
    let first = squash(&text[0]);
    assert!(first.contains("See 2"), "{first}");
    assert!(first.contains("Unlinked 2"), "{first}");
    assert!(first.contains("Missing Error! Bookmark not defined."), "{first}");
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let annotations = pdf.pages()[0].raw().get::<Array>(b"Annots").expect("the linked page reference produces an annotation");
    let destinations: Vec<_> = annotations.iter::<Dict>().filter_map(|a| a.get::<Array>(b"Dest")).collect();
    assert_eq!(destinations.len(), 1, "only the linked, existing bookmark has a destination");
    let linked_page = destinations[0].raw_iter().next().unwrap().as_obj_ref().map(Into::into);
    assert_eq!(linked_page, pdf.pages()[1].raw().obj_id());
}

#[test]
fn the_author_is_left_out_when_personal_information_is_removed() {
    let mut d = Document::from_text("Private");
    d.core.creator = "Ada Writer".into();
    let opts = PdfOptions { tagged: false, compress: false, ..Default::default() };
    let raw = |d: &Document| String::from_utf8_lossy(&export(d, &opts).unwrap()).to_string();
    assert!(raw(&d).contains("Ada Writer"));
    d.settings.remove_personal_info = true;
    assert!(!raw(&d).contains("Ada Writer"), "the creator stays out of the PDF");
}

/// A page with text and three pictures that don't draw: garbage, a PNG cut off in its data and a
/// metafile that is only its header. The export is the same bytes as before strict export
/// existed (#6005): each is a grey box, and the rest of the page is untouched.
#[test]
fn undecodable_pictures_keep_their_grey_box_bytes() {
    let mut whole = png();
    let cut = whole.len() - 24;
    whole.truncate(cut);
    let mut d = Document::new();
    d.core.created = "2024-01-02T03:04:05Z".into();
    let mut p = Paragraph::new();
    for (bytes, ext) in [(b"this is not a picture at all".to_vec(), "bin"), (whole, "png"), (vec![1, 0, 0, 0, 88, 0, 0, 0], "emf")] {
        let media = d.add_media(bytes, ext);
        let n = p.len();
        let obj = InlineObject::Image {
            media,
            w: 60.0,
            h: 40.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        p.insert_object(n, obj, &CharProps::default()).unwrap();
    }
    d.body = vec![para_block(p)];
    let opts = PdfOptions { compress: false, ..Default::default() };
    let a = export(&d, &opts).unwrap();
    assert_eq!(a, export(&d, &opts).unwrap(), "the export must be deterministic for the golden hash to mean anything");
    let text = String::from_utf8_lossy(&a);
    assert!(text.contains("0.8157 0.8157 0.8157") || text.contains(".81"), "the grey box is drawn: {}", text.len());
    // FNV-1a of the file, recorded from the export before the shared decode check existed.
    let h = a.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3));
    assert_eq!(h, 0x1edbbffab353d744, "{h:#x}");
}

/// A page with a chart label and an equation, exported without compression. Chart and equation
/// runs carry the text each glyph shows since strict export (#6005); this pins the PDF they
/// produce, ToUnicode maps included, to what they were before.
#[test]
fn chart_and_equation_text_keep_their_pdf_bytes() {
    use wordcraft_doc::graphic::{Graphic, GraphicItem, GraphicKind, TextAlign};
    let mut d = Document::from_text("Body text");
    d.core.created = "2024-01-02T03:04:05Z".into();
    let items = vec![GraphicItem::Text {
        rect: [0.0, 100.0, 216.0, 20.0],
        text: "Revenue 2024".into(),
        size: 10.0,
        color: wordcraft_doc::props::Rgb::BLACK,
        bold: false,
        align: TextAlign::Center,
        font: None,
        angle: 0.0,
    }];
    let graphic = Graphic { kind: GraphicKind::Chart, items, ..Default::default() };
    let obj = InlineObject::Graphic { w: 216.0, h: 144.0, alt: String::new(), float: Default::default(), graphic: Arc::new(graphic) };
    d.insert_object(&wordcraft_doc::Pos::body(0, 0), obj, &CharProps::default()).unwrap();
    let linear = "x^2+1/2";
    let math = wordcraft_doc::math::Math { nodes: wordcraft_doc::math::parse_linear(linear), ..Default::default() };
    let n = d.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().len();
    d.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .insert_object(n, InlineObject::Equation { linear: linear.into(), display: false, math }, &CharProps::default())
        .unwrap();
    let opts = PdfOptions { compress: false, ..Default::default() };
    let a = export(&d, &opts).unwrap();
    assert_eq!(a, export(&d, &opts).unwrap(), "the export must be deterministic for the golden hash to mean anything");
    // What the ToUnicode maps say each glyph shows, across all fonts: the text of the body, the
    // chart label and the equation (a mathematical italic x is one character beyond the BMP).
    // Recorded on the code before strict export: the maps are the same. (The whole file's hash
    // is not pinned: it follows the fonts the host resolves, which differ between runs.)
    let text = String::from_utf8_lossy(&a).into_owned();
    let mut shown = std::collections::BTreeSet::new();
    for block in text.split("beginbfchar").skip(1) {
        for line in block.split("endbfchar").next().unwrap_or("").lines() {
            let Some((_, to)) = line.trim().split_once("> <") else { continue };
            let units: Vec<u16> =
                to.trim_end_matches('>').as_bytes().chunks(4).filter_map(|c| u16::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect();
            shown.insert(String::from_utf16_lossy(&units));
        }
    }
    // The equation's x is the mathematical italic 𝑥 when the math face has that alphabet. A host
    // without a math font (no STIX Two Math, Latin Modern Math…) sets math in a text face that
    // lacks it, and the layout draws the plain letter slanted instead (`math/nodes.rs`), which the
    // body's "x" already maps.
    let (math_face, _) = wordcraft_fonts::math::resolve_math("Cambria Math");
    let equation_x = if math_face.covers('\u{1D465}') { "\u{1D465}" } else { "x" };
    let expected: std::collections::BTreeSet<String> =
        ["B", "o", "d", "y", " ", "t", "e", "x", "R", "v", "n", "u", "2", "0", "4", "+", "1", equation_x].into_iter().map(String::from).collect();
    assert_eq!(shown, expected, "math face: {}", math_face.family);
}

#[test]
fn tables_are_tagged_with_table_tr_th_and_td() {
    use wordcraft_doc::{Cell, Row, Table, props::RowProps};
    let mut d = Document::from_text("A table.");
    let header = Row {
        props: RowProps { header: true, ..Default::default() },
        cells: vec![Cell::with_text("Head"), Cell::with_text("Col2")],
        ..Default::default()
    };
    let body = Row { cells: vec![Cell::with_text("Cell10"), Cell::with_text("Cell11")], ..Default::default() };
    let t = Table { grid: vec![120.0, 120.0], rows: vec![header, body], ..Default::default() };
    d.body.push(Arc::new(wordcraft_doc::Block::Table(t)));
    let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { tagged: true, compress: false, ..Default::default() }).unwrap()).into_owned();
    assert!(raw.contains("/S/Table") || raw.contains("/S /Table"), "missing /S /Table in:\n{raw}");
    assert!(raw.contains("/S/TR") || raw.contains("/S /TR"), "missing /S /TR in:\n{raw}");
    assert!(raw.contains("/S/TH") || raw.contains("/S /TH"), "missing /S /TH in:\n{raw}");
    assert!(raw.contains("/S/TD") || raw.contains("/S /TD"), "missing /S /TD in:\n{raw}");
    assert!(raw.contains("/Scope/Column") || raw.contains("/Scope /Column"), "missing /Scope /Column on TH");
}

/// Only the run of header rows at the top of the table are headers, as layout counts them: a
/// header-flagged row further down is a body row, so its cells are TD and not TH.
#[test]
fn a_header_row_below_the_top_of_the_table_is_tagged_td() {
    use wordcraft_doc::{Cell, Row, Table, props::RowProps};
    let mut d = Document::from_text("A table.");
    let header = Row {
        props: RowProps { header: true, ..Default::default() },
        cells: vec![Cell::with_text("Head"), Cell::with_text("Col2")],
        ..Default::default()
    };
    let body = Row { cells: vec![Cell::with_text("Cell10"), Cell::with_text("Cell11")], ..Default::default() };
    let later_header = Row {
        props: RowProps { header: true, ..Default::default() },
        cells: vec![Cell::with_text("Mid"), Cell::with_text("Mid2")],
        ..Default::default()
    };
    let t = Table { grid: vec![120.0, 120.0], rows: vec![header, body, later_header], ..Default::default() };
    d.body.push(Arc::new(wordcraft_doc::Block::Table(t)));
    let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { tagged: true, compress: false, ..Default::default() }).unwrap()).into_owned();
    let count = |tag: &str| raw.matches(&format!("/S/{tag}")).count() + raw.matches(&format!("/S /{tag}")).count();
    assert_eq!(count("TH"), 2, "only the top header row's cells are TH");
    assert_eq!(count("TD"), 4, "the body row and the later header row are TD");
}

/// A blank cell still gets its TD or TH, so a filled cell after it keeps its column.
#[test]
fn blank_table_cells_keep_their_td_and_th() {
    use wordcraft_doc::{Cell, Row, Table, props::RowProps};
    let mut d = Document::from_text("A table.");
    let header = Row {
        props: RowProps { header: true, ..Default::default() },
        cells: vec![Cell::with_text(""), Cell::with_text("Col2")],
        ..Default::default()
    };
    let body = Row { cells: vec![Cell::with_text(""), Cell::with_text("Cell11")], ..Default::default() };
    let t = Table { grid: vec![120.0, 120.0], rows: vec![header, body], ..Default::default() };
    d.body.push(Arc::new(wordcraft_doc::Block::Table(t)));
    let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { tagged: true, compress: false, ..Default::default() }).unwrap()).into_owned();
    let count = |tag: &str| raw.matches(&format!("/S/{tag}")).count() + raw.matches(&format!("/S /{tag}")).count();
    assert_eq!(count("TH"), 2, "both header cells, including the blank one");
    assert_eq!(count("TD"), 2, "both body cells, including the blank one");
}

/// A row whose cells are all blank is still a row: its TR and its cells are in the tree.
#[test]
fn an_all_blank_row_keeps_its_cells() {
    use wordcraft_doc::{Cell, Row, Table};
    let mut d = Document::from_text("A table.");
    let blank = Row { cells: vec![Cell::with_text(""), Cell::with_text("")], ..Default::default() };
    let filled = Row { cells: vec![Cell::with_text("A"), Cell::with_text("B")], ..Default::default() };
    let t = Table { grid: vec![120.0, 120.0], rows: vec![blank, filled], ..Default::default() };
    d.body.push(Arc::new(wordcraft_doc::Block::Table(t)));
    let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { tagged: true, compress: false, ..Default::default() }).unwrap()).into_owned();
    let count = |tag: &str| raw.matches(&format!("/S/{tag}")).count() + raw.matches(&format!("/S /{tag}")).count();
    assert_eq!(count("TR"), 2, "both rows, including the all-blank one");
    assert_eq!(count("TD"), 4, "every body cell");
}

#[test]
fn link_annotations_are_tagged_with_link_and_objr() {
    use hayro_syntax::object::{Array, Dict, Name, Object};

    let mut p = Paragraph::with_text("Visit ", CharProps::default());
    let link_props = CharProps { link: Some("https://example.com".into()), ..Default::default() };
    p.insert_text(p.len(), "Example", &link_props).unwrap();
    p.insert_text(p.len(), " now", &CharProps::default()).unwrap();
    let mut d = Document::new();
    d.core.title = "Link test".into();
    d.body = vec![para_block(p)];

    let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let page = &pdf.pages()[0];
    let annots = page.raw().get::<Array>(b"Annots").expect("page Annots");
    let annot = annots.iter::<Dict>().next().expect("link annotation");
    assert!(annot.get::<i32>(b"StructParent").is_some(), "link annotation missing /StructParent");
    let annot_id = format!("{:?}", annot.obj_id().expect("indirect annotation"));

    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    let struct_tree = root.get::<Dict>(b"StructTreeRoot").expect("StructTreeRoot");

    fn find_links(dict: &Dict, out: &mut Vec<(bool, Option<String>)>) {
        if dict.get::<Name>(b"S").is_some_and(|s| s.as_ref() == b"Link") {
            let mut has_mcid = false;
            let mut objr = None;
            if let Some(k) = dict.get::<Array>(b"K") {
                for item in k.iter::<Object>() {
                    match item {
                        Object::Number(_) => has_mcid = true,
                        Object::Dict(d) if d.get::<Name>(b"Type").is_some_and(|t| t.as_ref() == b"OBJR") => {
                            objr = d.get::<Dict>(b"Obj").and_then(|o| o.obj_id()).map(|id| format!("{id:?}"));
                        }
                        _ => {}
                    }
                }
            }
            out.push((has_mcid, objr));
        }
        if let Some(k) = dict.get::<Array>(b"K") {
            for item in k.iter::<Object>() {
                if let Object::Dict(child) = item {
                    find_links(&child, out);
                }
            }
        } else if let Some(child) = dict.get::<Dict>(b"K") {
            find_links(&child, out);
        }
    }

    let mut links = Vec::new();
    find_links(&struct_tree, &mut links);
    assert!(!links.is_empty(), "StructTreeRoot has no /Link structure element (annot {annot_id})");
    assert!(
        links.iter().any(|(mcid, objr)| *mcid && objr.as_deref() == Some(&annot_id)),
        "Link element missing MCID or OBJR for {annot_id}: {links:?}"
    );
}

/// Linked text split by unlinked text keeps reading order: two Link elements, not one that
/// swallows the later run ahead of the text between.
#[test]
fn separated_link_runs_are_separate_link_elements() {
    use hayro_syntax::object::{Array, Dict, Name, Object};

    let link_props = CharProps { link: Some("https://example.com".into()), ..Default::default() };
    let mut p = Paragraph::with_text("A", link_props.clone());
    p.insert_text(p.len(), ".", &CharProps::default()).unwrap();
    p.insert_text(p.len(), "B", &link_props).unwrap();
    let mut d = Document::new();
    d.body = vec![para_block(p)];

    let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    let tree = root.get::<Dict>(b"StructTreeRoot").expect("StructTreeRoot");

    fn count(dict: &Dict) -> usize {
        let mut n = usize::from(dict.get::<Name>(b"S").is_some_and(|s| s.as_ref() == b"Link"));
        if let Some(k) = dict.get::<Array>(b"K") {
            for item in k.iter::<Object>() {
                if let Object::Dict(c) = item {
                    n += count(&c);
                }
            }
        } else if let Some(c) = dict.get::<Dict>(b"K") {
            n += count(&c);
        }
        n
    }
    assert_eq!(count(&tree), 2, "each separated link run needs its own Link element");
}

#[test]
fn header_and_footer_link_annotations_are_tagged_on_every_page() {
    use hayro_syntax::object::{Array, Dict, Name, Object};

    let header_props = CharProps { link: Some("https://header.example.com".into()), ..Default::default() };
    let footer_props = CharProps { link: Some("https://footer.example.com".into()), ..Default::default() };
    let body_props = CharProps { link: Some("https://body.example.com".into()), ..Default::default() };

    let mut d = Document::new();
    d.core.title = "Header and footer links".into();
    let header_id = d.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("Header site", header_props))]);
    let footer_id = d.add_part(wordcraft_doc::PartKind::Footer, vec![para_block(Paragraph::with_text("Footer site", footer_props))]);
    d.last_section.headers.default = Some(header_id);
    d.last_section.footers.default = Some(footer_id);

    let mut p1 = Paragraph::with_text("Visit ", CharProps::default());
    p1.insert_text(p1.len(), "Body", &body_props).unwrap();
    let mut p2 = Paragraph::with_text("Second page", CharProps::default());
    p2.props.page_break_before = Some(true);
    d.body = vec![para_block(p1), para_block(p2)];

    let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    assert_eq!(pdf.pages().len(), 2, "expected two pages");

    // Collect every link annotation across both pages and check /StructParent on each.
    let mut expected_annots: Vec<(usize, String, i32)> = Vec::new();
    for (page_idx, page) in pdf.pages().iter().enumerate() {
        let annots = page.raw().get::<Array>(b"Annots").expect("page Annots");
        for annot in annots.iter::<Dict>() {
            let sp = annot.get::<i32>(b"StructParent").expect("link annotation missing /StructParent");
            let id = format!("{:?}", annot.obj_id().expect("indirect annotation"));
            expected_annots.push((page_idx, id, sp));
        }
    }
    assert_eq!(expected_annots.len(), 5, "page 1 has header+body+footer links, page 2 has header+footer links");

    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    let struct_tree = root.get::<Dict>(b"StructTreeRoot").expect("StructTreeRoot");

    fn find_links(dict: &Dict, out: &mut Vec<(bool, Option<String>)>) {
        if dict.get::<Name>(b"S").is_some_and(|s| s.as_ref() == b"Link") {
            let mut has_mcid = false;
            let mut objr = None;
            if let Some(k) = dict.get::<Array>(b"K") {
                for item in k.iter::<Object>() {
                    match item {
                        Object::Number(_) => has_mcid = true,
                        Object::Dict(d) if d.get::<Name>(b"Type").is_some_and(|t| t.as_ref() == b"OBJR") => {
                            objr = d.get::<Dict>(b"Obj").and_then(|o| o.obj_id()).map(|id| format!("{id:?}"));
                        }
                        _ => {}
                    }
                }
            }
            out.push((has_mcid, objr));
        }
        if let Some(k) = dict.get::<Array>(b"K") {
            for item in k.iter::<Object>() {
                if let Object::Dict(child) = item {
                    find_links(&child, out);
                }
            }
        } else if let Some(child) = dict.get::<Dict>(b"K") {
            find_links(&child, out);
        }
    }

    let mut links = Vec::new();
    find_links(&struct_tree, &mut links);
    assert_eq!(links.len(), expected_annots.len(), "every link annotation needs a /Link structure element: {links:?}");
    for (page_idx, annot_id, _) in &expected_annots {
        assert!(
            links.iter().any(|(_, objr)| objr.as_deref() == Some(annot_id.as_str())),
            "page {page_idx} annotation {annot_id} has no /Link OBJR in StructTreeRoot: {links:?}"
        );
    }
    // The 4 header/footer links stay outside artifact content (OBJR only); the body link also holds its MCID.
    assert_eq!(links.iter().filter(|(mcid, _)| !*mcid).count(), 4, "header/footer links hold only OBJR: {links:?}");
    assert_eq!(links.iter().filter(|(mcid, _)| *mcid).count(), 1, "body link holds MCID and OBJR: {links:?}");

    // Verify /ParentTree maps every annotation's /StructParent to a /Link structure element.
    let parent_tree = struct_tree.get::<Dict>(b"ParentTree").expect("ParentTree");
    let nums = parent_tree.get::<Array>(b"Nums").expect("ParentTree Nums");
    let num_items: Vec<Object> = nums.iter::<Object>().collect();
    for (page_idx, annot_id, sp) in &expected_annots {
        let mut parent_role = None;
        for pair in num_items.as_chunks::<2>().0 {
            if let [Object::Number(k), Object::Dict(elem)] = pair
                && k.as_i64() == i64::from(*sp)
            {
                parent_role = elem.get::<Name>(b"S").map(|s| s.as_str().to_string());
                break;
            }
        }
        assert_eq!(
            parent_role.as_deref(),
            Some("Link"),
            "page {page_idx} annotation {annot_id} /StructParent {sp} must point to /Link in /ParentTree"
        );
    }

    // Verify reading order under Document: page 1 header link -> body P -> page 1 footer link -> page 2 header link -> body P -> page 2 footer link.
    let mut tops: Vec<Dict> = match struct_tree.get::<Object>(b"K") {
        Some(Object::Array(a)) => a.iter::<Dict>().collect(),
        Some(Object::Dict(d)) => vec![d],
        _ => Vec::new(),
    };
    while let [only] = tops.as_slice()
        && only.get::<Name>(b"S").is_some_and(|s| s.as_str() == "Document")
    {
        tops = match only.get::<Object>(b"K") {
            Some(Object::Array(a)) => a.iter::<Dict>().collect(),
            Some(Object::Dict(d)) => vec![d],
            _ => Vec::new(),
        };
    }
    let top_roles: Vec<String> = tops.iter().map(|d| d.get::<Name>(b"S").map(|s| s.as_str().to_string()).unwrap_or_default()).collect();
    assert_eq!(top_roles, vec!["Div", "P", "Div", "Div", "P", "Div"], "header link before body, footer link after body");
}

/// A two-row table whose tall first row pushes the second onto page 2, in a document whose header
/// and footer hold links when `links` is set.
fn two_page_table(rows: [Vec<wordcraft_doc::Cell>; 2], links: bool) -> Document {
    use wordcraft_doc::Row;
    use wordcraft_doc::props::{HeightRule, RowProps};

    let mut d = Document::new();
    if links {
        let header_props = CharProps { link: Some("https://header.example.com".into()), ..Default::default() };
        let footer_props = CharProps { link: Some("https://footer.example.com".into()), ..Default::default() };
        let header_id = d.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("Header site", header_props))]);
        let footer_id = d.add_part(wordcraft_doc::PartKind::Footer, vec![para_block(Paragraph::with_text("Footer site", footer_props))]);
        d.last_section.headers.default = Some(header_id);
        d.last_section.footers.default = Some(footer_id);
    }
    let [first, second] = rows;
    let grid = vec![200.0; first.len()];
    let tall =
        Row { props: RowProps { height: Some(640.0), height_rule: HeightRule::Exact, ..Default::default() }, cells: first, ..Default::default() };
    let next = Row { cells: second, ..Default::default() };
    d.body = vec![Arc::new(Block::Table(Table { grid, rows: vec![tall, next], ..Default::default() }))];
    d
}

/// A table that continues onto the next page: the rows there are read after page 1's footer link
/// and page 2's header link, as a continued paragraph is (#8928).
#[test]
fn table_rows_on_the_next_page_are_read_after_the_footer_and_header_links() {
    use hayro_syntax::object::{Dict, Name, Object};
    use wordcraft_doc::Cell;

    let d = two_page_table([vec![Cell::with_text("Page one")], vec![Cell::with_text("Page two")]], true);
    let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    assert_eq!(pdf.pages().len(), 2, "the second row goes to page 2");
    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    let struct_tree = root.get::<Dict>(b"StructTreeRoot").expect("StructTreeRoot");
    fn kids<'a>(d: &Dict<'a>) -> Vec<Dict<'a>> {
        match d.get::<Object>(b"K") {
            Some(Object::Array(a)) => a.iter::<Dict>().collect(),
            Some(Object::Dict(d)) => vec![d],
            _ => Vec::new(),
        }
    }
    let mut tops: Vec<Dict> = kids(&struct_tree);
    while let [only] = tops.as_slice()
        && only.get::<Name>(b"S").is_some_and(|s| s.as_str() == "Document")
    {
        tops = kids(only);
    }
    let top_roles: Vec<String> = tops.iter().map(|d| d.get::<Name>(b"S").map(|s| s.as_str().to_string()).unwrap_or_default()).collect();
    // Page 1 header link, page 1 rows, page 1 footer link, page 2 header link, page 2 rows,
    // page 2 footer link.
    assert_eq!(top_roles, vec!["Div", "Table", "Div", "Div", "Table", "Div"], "page 2's rows come after the links between the pages");
}

/// A cell merged down across that split keeps no row span reaching into the next page's table,
/// and keeps its span when the table stays whole.
#[test]
fn a_merge_across_a_split_table_spans_only_its_own_part() {
    use wordcraft_doc::Cell;
    use wordcraft_doc::props::VMerge;

    let merged = |vmerge, text| {
        let mut c = Cell::with_text(text);
        c.props.vmerge = vmerge;
        c
    };
    let row_spans = |rows, links| {
        let d = two_page_table(rows, links);
        let raw = String::from_utf8_lossy(&export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap()).into_owned();
        raw.matches("/RowSpan").count()
    };
    let one_merge =
        || [vec![merged(VMerge::Restart, "Merged"), Cell::with_text("Page one")], vec![merged(VMerge::Continue, ""), Cell::with_text("Page two")]];
    assert!(row_spans(one_merge(), false) > 0, "the whole table keeps its row span");
    assert_eq!(row_spans(one_merge(), true), 0, "a split table's first part doesn't span into the second");
    // A row of only merged cells has no content of its own to tag.
    let all_merged =
        [vec![merged(VMerge::Restart, "A"), merged(VMerge::Restart, "B")], vec![merged(VMerge::Continue, ""), merged(VMerge::Continue, "")]];
    assert!(row_spans(all_merged, false) > 0, "a merge over a row of only merged cells keeps its span");

    // A header row repeated at the top of page 2: the table's rows are `head`, two body rows and
    // a tall last row on page 2.
    use wordcraft_doc::props::{HeightRule, RowProps};
    use wordcraft_doc::{Row, Table};
    let with_header = |head: Cell, body: [Vec<Cell>; 2]| {
        let mut d = two_page_table([vec![Cell::with_text("Head")], vec![Cell::with_text("Page two")]], true);
        if let Some(Block::Table(t)) = d.body.first_mut().map(Arc::make_mut) {
            let row = |cells, props| Row { cells, props, ..Default::default() };
            let [one, two] = body;
            t.grid = vec![200.0, 200.0];
            t.rows = vec![
                row(vec![head, Cell::with_text("Col")], RowProps { header: true, ..Default::default() }),
                row(one, RowProps::default()),
                row(two, RowProps::default()),
                row(
                    vec![Cell::with_text("Page two"), Cell::with_text("Three")],
                    RowProps { height: Some(600.0), height_rule: HeightRule::Exact, ..Default::default() },
                ),
            ];
        }
        let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
        assert_eq!(hayro_syntax::Pdf::new(bytes.clone()).unwrap().pages().len(), 2, "the last row goes to page 2");
        String::from_utf8_lossy(&bytes).matches("/RowSpan").count()
    };
    let spans = with_header(Cell::with_text("Head"), one_merge());
    assert!(spans > 0, "a repeated header row doesn't cut a merge wholly on page 1");
    // A table in the header row is drawn whole on each page: each copy keeps its own span.
    let mut head = Cell::with_text("");
    let inner = Table { grid: vec![80.0, 80.0], rows: one_merge().map(|cells| Row { cells, ..Default::default() }).to_vec(), ..Default::default() };
    head.blocks.insert(0, Arc::new(Block::Table(inner)));
    let plain = [vec![Cell::with_text("One"), Cell::with_text("1")], vec![Cell::with_text("Two"), Cell::with_text("2")]];
    assert!(with_header(head, plain) > 1, "each copy of a table in a repeated header row keeps its span");
    // A middle row long enough to run over three pages: the first part holds it and the row above,
    // and no part holds all three merged rows.
    let mut long = Cell::with_text("");
    long.blocks = (0..120).map(|i| para_block(Paragraph::with_text(&format!("Line {i}"), CharProps::default()))).collect();
    let rows = [
        vec![merged(VMerge::Restart, "Merged"), Cell::with_text("Top")],
        vec![merged(VMerge::Continue, ""), long],
        vec![merged(VMerge::Continue, ""), Cell::with_text("Bottom")],
    ];
    let mut d = two_page_table([vec![Cell::with_text("x")], vec![Cell::with_text("y")]], true);
    if let Some(Block::Table(t)) = d.body.first_mut().map(Arc::make_mut) {
        t.grid = vec![200.0, 200.0];
        t.rows = rows.into_iter().map(|cells| Row { cells, ..Default::default() }).collect();
    }
    let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    assert!(hayro_syntax::Pdf::new(bytes.clone()).unwrap().pages().len() >= 3, "the middle row runs over three pages");
    let raw = String::from_utf8_lossy(&bytes);
    assert_eq!(raw.matches("/RowSpan").count(), 1, "the first part keeps its span over the row that breaks");
    assert!(raw.contains("/RowSpan 2"), "a span doesn't reach past its part's rows");
}

/// When a row breaks across pages and header or footer links split the table into parts, the
/// second Table part's TR still emits empty TD cells for columns that finished on page 1 so the
/// continuing cells stay in their columns (#10164).
#[test]
fn a_row_breaking_across_pages_keeps_its_column_positions() {
    use hayro_syntax::object::{Dict, Name, Object};
    use wordcraft_doc::props::{RowProps, VMerge};
    use wordcraft_doc::{Cell, Row};

    fn kids<'a>(d: &Dict<'a>) -> Vec<Dict<'a>> {
        match d.get::<Object>(b"K") {
            Some(Object::Array(a)) => a.iter::<Dict>().collect(),
            Some(Object::Dict(d)) => vec![d],
            _ => Vec::new(),
        }
    }
    fn role(d: &Dict<'_>) -> String {
        d.get::<Name>(b"S").map(|s| s.as_str().to_string()).unwrap_or_default()
    }
    fn collect_tables<'a>(d: &Dict<'a>, out: &mut Vec<Dict<'a>>) {
        if role(d) == "Table" {
            out.push(d.clone());
            return;
        }
        for k in kids(d) {
            collect_tables(&k, out);
        }
    }
    fn has_content(d: &Dict<'_>) -> bool {
        match d.get::<Object>(b"K") {
            Some(Object::Array(a)) => a.iter::<Object>().next().is_some(),
            Some(_) => true,
            None => false,
        }
    }
    fn attr_i32(d: &Dict<'_>, key: &[u8]) -> Option<i32> {
        match d.get::<Object>(b"A") {
            Some(Object::Dict(a)) => a.get::<i32>(key),
            Some(Object::Array(arr)) => arr.iter::<Dict>().find_map(|a| a.get::<i32>(key)),
            _ => None,
        }
    }

    let mut tall = Cell::with_text("");
    tall.blocks = (0..50).map(|i| para_block(Paragraph::with_text(&format!("Line {i}"), CharProps::default()))).collect();

    // 1. 3-column table with repeated header row and a breaking body row whose 3rd column continues.
    let mut d = two_page_table([vec![Cell::with_text("x")], vec![Cell::with_text("y")]], true);
    if let Some(Block::Table(t)) = d.body.first_mut().map(Arc::make_mut) {
        t.grid = vec![140.0, 140.0, 140.0];
        t.rows = vec![
            Row {
                props: RowProps { header: true, ..Default::default() },
                cells: vec![Cell::with_text("H1"), Cell::with_text("H2"), Cell::with_text("H3")],
                ..Default::default()
            },
            Row { cells: vec![Cell::with_text("A"), Cell::with_text("B"), tall.clone()], ..Default::default() },
        ];
    }
    let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    assert_eq!(pdf.pages().len(), 2, "the third column breaks onto page 2");
    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    let struct_tree = root.get::<Dict>(b"StructTreeRoot").expect("StructTreeRoot");
    let mut tables = Vec::new();
    collect_tables(&struct_tree, &mut tables);
    assert_eq!(tables.len(), 2, "header/footer links split the table into two Table elements");

    let part2_rows = kids(&tables[1]);
    assert_eq!(part2_rows.len(), 2, "part 2 has repeated header row and continued body row");
    let part2_header_cells = kids(&part2_rows[0]);
    assert_eq!(part2_header_cells.iter().map(role).collect::<Vec<_>>(), vec!["TH", "TH", "TH"]);
    let part2_body_cells = kids(&part2_rows[1]);
    assert_eq!(part2_body_cells.iter().map(role).collect::<Vec<_>>(), vec!["TD", "TD", "TD"]);
    assert!(!has_content(&part2_body_cells[0]), "column 1 finished on page 1 so its placeholder TD is empty");
    assert!(!has_content(&part2_body_cells[1]), "column 2 finished on page 1 so its placeholder TD is empty");
    assert!(has_content(&part2_body_cells[2]), "column 3 holds the continued text in the 3rd TD");

    // 2. A VMerge::Continue cell whose Restart was on page 1 gets a placeholder TD in part 2
    // (not covered in part 2) while staying omitted in part 1.
    let mut merged_start = Cell::with_text("M");
    merged_start.props.vmerge = VMerge::Restart;
    let mut merged_cont = Cell::with_text("");
    merged_cont.props.vmerge = VMerge::Continue;

    let mut d2 = two_page_table([vec![Cell::with_text("x")], vec![Cell::with_text("y")]], true);
    if let Some(Block::Table(t)) = d2.body.first_mut().map(Arc::make_mut) {
        t.grid = vec![130.0, 130.0, 130.0];
        t.rows = vec![
            Row { cells: vec![merged_start, Cell::with_text("Top1"), Cell::with_text("Top2")], ..Default::default() },
            Row { cells: vec![merged_cont, Cell::with_text("Mid"), tall], ..Default::default() },
        ];
    }
    let bytes2 = export(&d2, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf2 = hayro_syntax::Pdf::new(bytes2).unwrap();
    assert_eq!(pdf2.pages().len(), 2, "the merged row breaks onto page 2");
    let root2 = pdf2.xref().get::<Dict>(pdf2.xref().root_id()).unwrap();
    let struct_tree2 = root2.get::<Dict>(b"StructTreeRoot").expect("StructTreeRoot");
    let mut tables2 = Vec::new();
    collect_tables(&struct_tree2, &mut tables2);
    assert_eq!(tables2.len(), 2);

    let p1_rows = kids(&tables2[0]);
    assert_eq!(p1_rows.len(), 2);
    // In part 1, row 0's col 0 has RowSpan 2 covering row 1's col 0, so row 1 has 2 TDs.
    assert_eq!(attr_i32(&kids(&p1_rows[0])[0], b"RowSpan"), Some(2));
    assert_eq!(kids(&p1_rows[1]).len(), 2);

    let p2_rows = kids(&tables2[1]);
    assert_eq!(p2_rows.len(), 1);
    // In part 2, row 0 is absent, so row 1's col 0 is not covered and needs an empty TD before col 1 and col 2.
    let p2_cells = kids(&p2_rows[0]);
    assert_eq!(p2_cells.len(), 3);
    assert!(!has_content(&p2_cells[0]));
    assert!(!has_content(&p2_cells[1]));
    assert!(has_content(&p2_cells[2]));

    // 3. A spanned cell that finishes on page 1 keeps its ColSpan on its part-2 placeholder TD.
    let mut span_col = Cell::with_text("Wide");
    span_col.props.span = 2;
    let mut d3 = two_page_table([vec![Cell::with_text("x")], vec![Cell::with_text("y")]], true);
    if let Some(Block::Table(t)) = d3.body.first_mut().map(Arc::make_mut) {
        t.grid = vec![120.0, 120.0, 120.0];
        let mut tall3 = Cell::with_text("");
        tall3.blocks = (0..50).map(|i| para_block(Paragraph::with_text(&format!("Line {i}"), CharProps::default()))).collect();
        t.rows = vec![Row { cells: vec![span_col, tall3], ..Default::default() }];
    }
    let bytes3 = export(&d3, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf3 = hayro_syntax::Pdf::new(bytes3).unwrap();
    assert_eq!(pdf3.pages().len(), 2);
    let root3 = pdf3.xref().get::<Dict>(pdf3.xref().root_id()).unwrap();
    let struct_tree3 = root3.get::<Dict>(b"StructTreeRoot").expect("StructTreeRoot");
    let mut tables3 = Vec::new();
    collect_tables(&struct_tree3, &mut tables3);
    assert_eq!(tables3.len(), 2);
    let p2_span_cells = kids(&kids(&tables3[1])[0]);
    assert_eq!(p2_span_cells.len(), 2);
    assert_eq!(attr_i32(&p2_span_cells[0], b"ColSpan"), Some(2));
    assert!(!has_content(&p2_span_cells[0]));
    assert!(has_content(&p2_span_cells[1]));
}

/// Neighbouring table cells carrying the same link URL keep separate Link elements, MCIDs, and
/// OBJRs inside their own TD cells (both in RTL tables and when a right-aligned first cell puts
/// the two runs within one em of each other).
#[test]
fn table_cell_links_with_same_target_stay_in_their_own_cells() {
    use hayro_syntax::object::{Array, Dict, Name, Object};
    use wordcraft_doc::props::{Align, TableProps};
    use wordcraft_doc::{Cell, Row, Table};

    let link_props = CharProps { link: Some("https://example.com".into()), ..Default::default() };
    let make_cell = |text: &str, align: Option<Align>| {
        let mut p = Paragraph::with_text(text, link_props.clone());
        p.props.align = align;
        Cell { blocks: vec![para_block(p)], ..Cell::empty() }
    };

    for (name, bidi_visual, first_align) in [("rtl", true, None), ("ltr-right-aligned", false, Some(Align::Right))] {
        let row = Row { cells: vec![make_cell("First", first_align), make_cell("Second", None)], ..Default::default() };
        let table = Table {
            props: TableProps { bidi_visual, cell_margins: Some([0.0, 5.4, 0.0, 5.4]), ..Default::default() },
            grid: vec![120.0, 120.0],
            rows: vec![row],
            ..Default::default()
        };
        let mut d = Document::new();
        d.body = vec![Arc::new(Block::Table(table))];

        let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
        let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
        let annots = pdf.pages()[0].raw().get::<Array>(b"Annots").expect("page Annots");
        let annot_ids: Vec<String> = annots.iter::<Dict>().map(|a| format!("{:?}", a.obj_id().expect("indirect annot"))).collect();
        assert_eq!(annot_ids.len(), 2, "{name}: expected two link annotations, got {annot_ids:?}");

        let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
        let struct_tree = root.get::<Dict>(b"StructTreeRoot").expect("StructTreeRoot");

        fn children<'a>(dict: &Dict<'a>) -> Vec<Object<'a>> {
            match dict.get::<Object>(b"K") {
                Some(Object::Array(a)) => a.iter::<Object>().collect(),
                Some(other) => vec![other],
                None => Vec::new(),
            }
        }
        fn collect_links(d: &Dict, out: &mut Vec<(bool, Option<String>)>) {
            if d.get::<Name>(b"S").is_some_and(|s| s.as_ref() == b"Link") {
                let mut has_mcid = false;
                let mut objr = None;
                for item in children(d) {
                    match item {
                        Object::Number(_) => has_mcid = true,
                        Object::Dict(o) if o.get::<Name>(b"Type").is_some_and(|t| t.as_ref() == b"OBJR") => {
                            objr = o.get::<Dict>(b"Obj").and_then(|obj| obj.obj_id()).map(|id| format!("{id:?}"));
                        }
                        _ => {}
                    }
                }
                out.push((has_mcid, objr));
            }
            for item in children(d) {
                if let Object::Dict(c) = item {
                    collect_links(&c, out);
                }
            }
        }
        fn collect_tds(dict: &Dict, out: &mut Vec<Vec<(bool, Option<String>)>>) {
            if dict.get::<Name>(b"S").is_some_and(|s| s.as_ref() == b"TD") {
                let mut cell_links = Vec::new();
                collect_links(dict, &mut cell_links);
                out.push(cell_links);
                return;
            }
            for item in children(dict) {
                if let Object::Dict(c) = item {
                    collect_tds(&c, out);
                }
            }
        }

        let mut tds = Vec::new();
        collect_tds(&struct_tree, &mut tds);
        assert_eq!(tds.len(), 2, "{name}: expected 2 TD cells, got {tds:?}");
        assert_eq!(tds[0].len(), 1, "{name}: first TD should hold 1 Link: {tds:?}");
        assert_eq!(tds[1].len(), 1, "{name}: second TD should hold 1 Link: {tds:?}");
        assert!(tds[0][0].0 && tds[1][0].0, "{name}: both cell Links must hold an MCID: {tds:?}");
        let objr0 = tds[0][0].1.as_deref().expect("first TD Link OBJR");
        let objr1 = tds[1][0].1.as_deref().expect("second TD Link OBJR");
        assert_ne!(objr0, objr1, "{name}: cells must reference distinct OBJR annotations: {tds:?}");
        assert!(annot_ids.iter().any(|id| id == objr0) && annot_ids.iter().any(|id| id == objr1), "{name}: OBJRs must match page Annots");
    }
}

/// A split heading has one heading tag, with its continuation read after the intervening footer and header.
#[test]
fn spanning_heading_has_one_heading_tag_and_keeps_link_order() {
    use hayro_syntax::object::{Array, Dict, Name, Object};

    let mut d = Document::new();
    let linked = |text: &str, target: &str| {
        Paragraph::with_text(text, CharProps { link: Some(format!("https://{target}.example.com")), ..Default::default() })
    };
    let header = d.add_part(wordcraft_doc::PartKind::Header, vec![para_block(linked("Header", "header"))]);
    let footer = d.add_part(wordcraft_doc::PartKind::Footer, vec![para_block(linked("Footer", "footer"))]);
    d.last_section.headers.default = Some(header);
    d.last_section.footers.default = Some(footer);
    let mut heading = linked("First page\u{c}Second page", "body");
    heading.props.outline_level = Some(0);
    d.body = vec![para_block(heading)];

    let bytes = export(&d, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    assert_eq!(pdf.pages().len(), 2);
    let mut expected = Vec::new();
    for page in pdf.pages().iter() {
        let annots: Vec<Dict> = page.raw().get::<Array>(b"Annots").unwrap().iter::<Dict>().collect();
        assert_eq!(annots.len(), 3, "each page has header, body and footer links");
        // Header and footer are drawn before the body, but read around it.
        for i in [0, 2, 1] {
            expected.push(format!("{:?}", annots[i].obj_id().unwrap()));
        }
    }
    fn collect(o: Object<'_>, links: &mut Vec<String>) {
        match o {
            Object::Array(a) => a.iter::<Object>().for_each(|o| collect(o, links)),
            Object::Dict(d) => {
                if d.get::<Name>(b"Type").is_some_and(|t| t.as_ref() == b"OBJR") {
                    links.push(format!("{:?}", d.get::<Dict>(b"Obj").unwrap().obj_id().unwrap()));
                } else if let Some(k) = d.get::<Object>(b"K") {
                    collect(k, links);
                }
            }
            _ => {}
        }
    }
    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    let tree = root.get::<Dict>(b"StructTreeRoot").unwrap();
    let mut actual = Vec::new();
    collect(tree.get::<Object>(b"K").unwrap(), &mut actual);
    assert_eq!(heading_one_tags(&pdf), 1, "the second page continues the heading text without a duplicate heading tag");
    assert_eq!(actual, expected, "links must follow page reading order across a split paragraph");
}

/// Verifies that Thai text with stacked marks and composite vowels extracts cleanly
/// without control characters or cross-cluster word corruption (#5883).
#[test]
fn thai_text_extracts_correctly() {
    let original = "ห้อง ก๋วยเตี๋ยว น้ำ ที่นี่";
    let d = Document::from_text(original);
    let bytes = export(&d, &PdfOptions::default()).unwrap();

    // 1. Full extraction preserves the original source spelling (`U+0E33`) via `/ActualText`:
    let text = extract_text(&bytes).concat();
    // No control characters or replacement characters in the extracted text (#5883).
    assert!(!text.chars().any(|c| (c as u32) < 0x20 || c == '\u{FFFD}'), "{text:?}");
    // Each word decodes to its own text, and specifically 'นี่' does not decode as 'น้ำ'.
    assert!(text.contains("ห้อง"), "{text:?}");
    assert!(text.contains("ก๋วยเตี๋ยว"), "{text:?}");
    assert!(text.contains("น้ำ"), "{text:?}");
    assert!(text.contains("ที่นี่"), "{text:?}");
    assert!(!text.contains("ที่น้ำ"), "{text:?}");
    assert_eq!(text.trim(), original);

    // 2. Raw ToUnicode extraction without `/ActualText` yields decomposed NIKHAHIT + SARA AA:
    let raw = extract_raw_tounicode_text(&bytes).concat();
    let raw_expected = "ห้อง ก๋วยเตี๋ยว น\u{0E49}\u{0E4D}\u{0E32} ที่นี่";
    // No control characters or replacement characters in raw ToUnicode (#5883).
    assert!(!raw.chars().any(|c| (c as u32) < 0x20 || c == '\u{FFFD}'), "{raw:?}");
    assert!(raw.contains("ห้อง"), "{raw:?}");
    assert!(raw.contains("ก๋วยเตี๋ยว"), "{raw:?}");
    assert!(raw.contains("ที่"), "{raw:?}");
    assert!(raw.contains("นี่"), "{raw:?}");
    assert!(!raw.contains("ที่น้ำ"), "{raw:?}");
    assert!(raw.contains("น\u{0E49}\u{0E4D}\u{0E32}"), "{raw:?}");
    assert_eq!(raw.trim(), raw_expected);
    // Tone marks and vowels are present in ToUnicode CMap:
    assert!(raw.contains('\u{0E49}'), "ToUnicode missing MAI THO: {raw:?}");
    assert!(raw.contains('\u{0E48}'), "ToUnicode missing MAI EK: {raw:?}");
    assert!(raw.contains('\u{0E4B}'), "ToUnicode missing MAI CHATTAWA: {raw:?}");
    assert!(raw.contains('\u{0E35}'), "ToUnicode missing SARA II: {raw:?}");
}

/// #5883: Thai SARA AM in untagged paths (footers via `draw()`, and `tagged: false` exports)
/// still emits `/ActualText` so viewers extract the original `U+0E33` spelling.
#[test]
fn thai_sara_am_in_footer_and_untagged_export_preserves_actual_text() {
    let body_phrase = "บริษัท จำกัด";
    let footer_phrase = "น้ำดื่ม";
    let mut d = Document::from_text(body_phrase);
    let footer_para = Paragraph::with_text(footer_phrase, Default::default());
    let footer_id = d.add_part(wordcraft_doc::PartKind::Footer, vec![Arc::new(Block::Para(footer_para))]);
    d.last_section.footers.default = Some(footer_id);

    let tagged_bytes = export(&d, &PdfOptions::default()).unwrap();
    let tagged_text = extract_text(&tagged_bytes).concat();
    assert!(tagged_text.contains(body_phrase), "tagged export must preserve body SARA AM: {tagged_text:?}");
    assert!(tagged_text.contains(footer_phrase), "tagged export must preserve footer SARA AM: {tagged_text:?}");

    let untagged_bytes = export(&d, &PdfOptions { tagged: false, ..PdfOptions::default() }).unwrap();
    let untagged_text = extract_text(&untagged_bytes).concat();
    assert!(untagged_text.contains(body_phrase), "untagged export must preserve body SARA AM: {untagged_text:?}");
    assert!(untagged_text.contains(footer_phrase), "untagged export must preserve footer SARA AM: {untagged_text:?}");
}

/// Verifies that Lao text with composite vowels (`\u{0EB3}`) extracts cleanly
/// without control characters or cluster corruption (#5883).
#[test]
fn lao_text_extracts_correctly() {
    let original = "ສະບາຍດີ ນ້ຳດື່ມ";
    let d = Document::from_text(original);
    let bytes = export(&d, &PdfOptions::default()).unwrap();

    let text = extract_text(&bytes).concat();
    assert!(!text.chars().any(|c| (c as u32) < 0x20 || c == '\u{FFFD}'), "{text:?}");
    assert!(text.contains("ສະບາຍດີ"), "{text:?}");
    assert!(text.contains("ນ້ຳດື່ມ"), "{text:?}");
    assert_eq!(text.trim(), original);

    let raw = extract_raw_tounicode_text(&bytes).concat();
    let raw_expected = "ສະບາຍດີ ນ\u{0EC9}\u{0ECD}\u{0EB2}ດື່ມ";
    assert!(!raw.chars().any(|c| (c as u32) < 0x20 || c == '\u{FFFD}'), "{raw:?}");
    assert!(raw.contains("ສະບາຍດີ"), "{raw:?}");
    assert!(raw.contains("ນ\u{0EC9}\u{0ECD}\u{0EB2}ດື່ມ"), "{raw:?}");
    assert!(!raw.contains("ນ້ຳາດື່ມ"), "SARA AA must not be duplicated: {raw:?}");
    assert_eq!(raw.trim(), raw_expected);
}

/// A font glyph shared by `นำ` and `น้ำ` preserves the original spelling in Full extraction
/// and extracts cleanly through raw ToUnicode without `/ActualText` (#5883).
#[test]
fn thai_repeated_sara_am_raw_tounicode_is_exact() {
    let original = "นำ น้ำ";
    let d = Document::from_text(original);
    let bytes = export(&d, &PdfOptions::default()).unwrap();
    assert_eq!(extract_text(&bytes).concat().trim(), original);
    let raw = extract_raw_tounicode_text(&bytes).concat();
    let expected = "น\u{0E4D}\u{0E32} น\u{0E49}\u{0E4D}\u{0E32}";
    assert_eq!(raw.trim(), expected, "{raw:?}");
}

/// A document containing both `ນຳ` and `ນ້ຳ` preserves the original spelling in Full extraction
/// and extracts cleanly through raw ToUnicode without duplicating Lao NIKHAHIT (`\u{0ECD}`) (#5883).
#[test]
fn lao_repeated_sara_am_raw_tounicode_has_no_extra_nikhahit() {
    let original = "ນຳ ນ້ຳ";
    let d = Document::from_text(original);
    let bytes = export(&d, &PdfOptions::default()).unwrap();
    assert_eq!(extract_text(&bytes).concat().trim(), original);
    let raw = extract_raw_tounicode_text(&bytes).concat();
    assert!(!raw.chars().any(|c| (c as u32) < 0x20 || c == '\u{FFFD}'), "{raw:?}");
    for word in raw.split_whitespace() {
        assert!(word.chars().filter(|&c| c == '\u{0ECD}').count() <= 1, "extra U+0ECD in {word:?} ({raw:?})");
    }
    assert!(raw.contains("ນ\u{0EC9}\u{0ECD}\u{0EB2}"), "{raw:?}");
}

/// A document containing both SARA AM (`ำ`) and standalone SARA AA (`า`) (such as `ทำงาน` and `น้ำตา`)
/// keeps original spelling in Full extraction without duplicating SARA AA in ToUnicode extractors (#5883).
#[test]
fn thai_sara_am_and_standalone_sara_aa_extract_cleanly() {
    let original = "ทำงาน น้ำตา";
    let d = Document::from_text(original);
    let bytes = export(&d, &PdfOptions::default()).unwrap();
    assert_eq!(extract_text(&bytes).concat().trim(), original);
    let raw = extract_raw_tounicode_text(&bytes).concat();
    assert!(!raw.chars().any(|c| (c as u32) < 0x20 || c == '\u{FFFD}'), "{raw:?}");
    assert!(raw.contains("ท\u{0E4D}างาน"), "{raw:?}");
    assert!(!raw.contains("ทำางาน"), "SARA AA must not be duplicated: {raw:?}");
    assert!(raw.contains("น\u{0E49}\u{0E4D}\u{0E32}ตา"), "{raw:?}");
    assert!(!raw.contains("น้ำาตา"), "SARA AA must not be duplicated: {raw:?}");
    let expected = "ท\u{0E4D}างาน น\u{0E49}\u{0E4D}\u{0E32}ตา";
    assert_eq!(raw.trim(), expected);
}

/// Verifies that mixed RTL and LTR text preserves correct visual and extraction ordering
/// across cluster and direction boundaries (#5883).
#[test]
fn mixed_rtl_ltr_text_extracts_correctly() {
    let mut p = Paragraph::with_text("Hello ", CharProps::default());
    p.props.bidi = Some(true);
    p.insert_text(p.len(), "עברית", &CharProps::default()).unwrap();
    p.insert_text(p.len(), " World ", &CharProps::default()).unwrap();
    p.insert_text(p.len(), "שלום", &CharProps::default()).unwrap();
    p.insert_text(p.len(), " 123", &CharProps::default()).unwrap();
    let mut d = Document::new();
    d.body = vec![para_block(p)];
    let bytes = export(&d, &PdfOptions::default()).unwrap();
    let words = viewer_words(&bytes);
    for w in ["Hello", "עברית", "World", "שלום", "123"] {
        assert!(words.iter().any(|x| x == w), "{w:?} not extracted intact from {words:?}");
    }
    assert_eq!(words, ["123", "שלום", "World", "עברית", "Hello"]);
}

/// Verifies that Devanagari text with pre-base vowel signs (such as 'ि' U+093F)
/// preserves logical character order and ActualText spans during PDF export (#5883).
#[test]
fn devanagari_prebase_vowels_extract_in_logical_order() {
    let d = Document::from_text("किताब दिन हिंदी नमस्ते");
    let bytes = export(&d, &PdfOptions::default()).unwrap();
    let text = extract_text(&bytes).concat();
    assert!(!text.chars().any(|c| (c as u32) < 0x20 || c == '\u{FFFD}'), "{text:?}");
    assert!(text.contains("किताब"), "{text:?}");
    assert!(text.contains("दिन"), "{text:?}");
    assert!(text.contains("हिंदी"), "{text:?}");
    assert!(text.contains("नमस्ते"), "{text:?}");
    assert_eq!(text.trim(), "किताब दिन हिंदी नमस्ते");
}

/// A linked inline picture's Link structure element holds the picture's Figure and the
/// annotation's OBJR, so the link and the picture are read as one (#10017).
#[test]
fn a_linked_picture_figure_is_inside_its_link_element() {
    use hayro_syntax::object::{Array, Dict, Name, Object};

    let mut doc = Document::new();
    let media = doc.add_media(png(), "png");
    let mut p = Paragraph::with_text("See ", CharProps::default());
    let img = InlineObject::Image {
        media,
        w: 90.,
        h: 45.,
        alt: "Test picture".into(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(p.len(), img, &CharProps { link: Some("https://example.com/picture".into()), ..Default::default() }).unwrap();
    doc.body = vec![para_block(p)];

    let bytes = export(&doc, &PdfOptions { compress: false, tagged: true, ..Default::default() }).unwrap();
    let pdf = hayro_syntax::Pdf::new(bytes).unwrap();
    let annots = pdf.pages()[0].raw().get::<Array>(b"Annots").expect("page Annots");
    let annot = annots.iter::<Dict>().next().expect("picture link annotation");
    let annot_id = format!("{:?}", annot.obj_id().expect("indirect annotation"));
    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
    let tree = root.get::<Dict>(b"StructTreeRoot").expect("StructTreeRoot");

    fn kids<'a>(dict: &Dict<'a>) -> Vec<Object<'a>> {
        match (dict.get::<Array>(b"K"), dict.get::<Dict>(b"K")) {
            (Some(k), _) => k.iter::<Object>().collect(),
            (None, Some(d)) => vec![Object::Dict(d)],
            _ => Vec::new(),
        }
    }
    fn has_figure(dict: &Dict) -> bool {
        kids(dict).into_iter().any(|o| match o {
            Object::Dict(d) => d.get::<Name>(b"S").is_some_and(|s| s.as_ref() == b"Figure") || has_figure(&d),
            _ => false,
        })
    }
    /// Each Link element: (its OBJR's annotation, whether a Figure is inside it).
    fn links(dict: &Dict, out: &mut Vec<(Option<String>, bool)>) {
        if dict.get::<Name>(b"S").is_some_and(|s| s.as_ref() == b"Link") {
            let objr = kids(dict).into_iter().find_map(|o| match o {
                Object::Dict(d) if d.get::<Name>(b"Type").is_some_and(|t| t.as_ref() == b"OBJR") => {
                    d.get::<Dict>(b"Obj").and_then(|o| o.obj_id()).map(|id| format!("{id:?}"))
                }
                _ => None,
            });
            out.push((objr, has_figure(dict)));
        }
        for o in kids(dict) {
            if let Object::Dict(d) = o {
                links(&d, out);
            }
        }
    }
    let mut found = Vec::new();
    links(&tree, &mut found);
    assert!(
        found.iter().any(|(objr, figure)| objr.as_deref() == Some(annot_id.as_str()) && *figure),
        "the picture's Link ({annot_id}) holds no Figure: {found:?}"
    );
    assert!(found.iter().all(|(_, figure)| *figure), "a Link holding only its annotation: {found:?}");
}

/// What a reader sees of the catalog's `/ViewerPreferences`, the Info title and the page count.
struct ViewerView {
    display_doc_title: Option<bool>,
    title: Option<String>,
    pages: usize,
}

fn viewer_view(bytes: &[u8]) -> ViewerView {
    use hayro_syntax::object::{Dict, String as PdfString};
    let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).expect("the export parses");
    let catalog = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()).expect("catalog");
    let display_doc_title = catalog.get::<Dict<'_>>(b"ViewerPreferences").and_then(|vp| vp.get::<bool>(b"DisplayDocTitle"));
    let info = pdf.xref().info_id().and_then(|id| pdf.xref().get::<Dict<'_>>(id));
    let title = info.and_then(|i| i.get::<PdfString<'_>>(b"Title")).map(|t| String::from_utf8_lossy(t.as_bytes()).into_owned());
    ViewerView { display_doc_title, title, pages: pdf.pages().len() }
}

/// The offsets after each `startxref` keyword, in file order.
fn startxrefs(bytes: &[u8]) -> Vec<usize> {
    let raw = String::from_utf8_lossy(bytes);
    raw.match_indices("startxref").map(|(at, key)| raw[at + key.len()..].split_whitespace().next().unwrap().parse().unwrap()).collect()
}

#[test]
fn titled_pdf_asks_viewers_to_show_the_title() {
    for compress in [false, true] {
        for (doc_title, opt_title) in [("Annual report", None), ("", Some("Title from options")), ("Doc title", Some("Override"))] {
            let mut d = Document::from_text("Body text");
            d.core.title = doc_title.into();
            let opts = PdfOptions { title: opt_title.map(str::to_owned), compress, tagged: true, ..Default::default() };
            let bytes = export(&d, &opts).unwrap();
            let label = format!("compress={compress} title={doc_title:?} override={opt_title:?}");

            let view = viewer_view(&bytes);
            assert_eq!(view.display_doc_title, Some(true), "{label}");
            assert!(view.title.is_some_and(|t| !t.is_empty()), "{label}: the Info title is kept");
            assert_eq!(view.pages, 1, "{label}");

            // An update, not a rewrite: the earlier revision is still the same bytes, and the new
            // cross-reference section follows the old one through `/Prev`.
            let marks = startxrefs(&bytes);
            assert_eq!(marks.len(), 2, "{label}");
            assert!(bytes[marks[1]..].starts_with(b"xref"), "{label}");
            assert!(bytes[marks[0]..].starts_with(b"xref"), "{label}");
            let raw = String::from_utf8_lossy(&bytes[marks[1]..]).into_owned();
            assert!(raw.contains(&format!("/Prev {}", marks[0])), "{label}");
            assert!(String::from_utf8_lossy(&bytes).contains("/DisplayDocTitle true"), "{label}");
        }
    }
}

#[test]
fn untitled_pdf_leaves_the_viewer_preferences_out() {
    for compress in [false, true] {
        for (doc_title, opt_title) in [("", None), ("  \t", None), ("Doc title", Some("  ")), ("Doc title", Some(""))] {
            let mut d = Document::from_text("Body text");
            d.core.title = doc_title.into();
            let opts = PdfOptions { title: opt_title.map(str::to_owned), compress, ..Default::default() };
            let bytes = export(&d, &opts).unwrap();
            let view = viewer_view(&bytes);
            assert_eq!(view.display_doc_title, None, "compress={compress} {doc_title:?} {opt_title:?}");
            assert_eq!(view.title, None);
            assert_eq!(startxrefs(&bytes).len(), 1, "no update is appended");
            assert!(!String::from_utf8_lossy(&bytes).contains("DisplayDocTitle"));
        }
    }
}

#[test]
fn viewer_preferences_update_leaves_unexpected_files_alone() {
    let mut d = Document::from_text("Body text");
    d.core.title = "Titled".into();
    let bytes = export(&d, &PdfOptions::default()).unwrap();

    // A second pass over an updated file changes nothing.
    assert_eq!(crate::viewer_prefs::display_doc_title(bytes.clone()), bytes);

    // Input that is not what krilla writes comes back as it came, and never panics.
    let mut cases: Vec<Vec<u8>> = vec![Vec::new(), b"startxref".to_vec(), b"%PDF-1.7\nstartxref\n99999\n%%EOF".to_vec()];
    for cut in [10, bytes.len() / 2, bytes.len() - 3] {
        cases.push(bytes[..cut].to_vec());
    }
    for case in cases {
        assert_eq!(crate::viewer_prefs::display_doc_title(case.clone()), case);
    }
}
