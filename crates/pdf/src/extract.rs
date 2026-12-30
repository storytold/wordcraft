//! Extract Unicode text from PDF bytes (for export verification).

use hayro_cmap::BfString;
use hayro_interpret::font::Glyph;
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask, interpret_page,
};
use hayro_syntax::Pdf;

/// What one page yielded: its text, the text outside page furniture, and how much of the page
/// its own pictures cover (so a scan can be told from a figure beside real text).
struct PageText {
    /// Every glyph drawn, page furniture (headers, footers, watermarks) included.
    all: String,
    /// Glyphs outside artifact-marked content: the document's own text, not its furniture.
    content: String,
    /// A picture outside artifact-marked content was drawn: a scan, photograph or figure.
    image: bool,
    /// Page-space area covered by pictures outside artifact-marked content, clamped finite.
    image_area: f64,
    /// The page's own area (its intersected crop box), used to judge picture coverage.
    page_area: f64,
    /// Something outside artifacts was drawn that carries no searchable text: shapes (text a
    /// font couldn't be embedded for is written as shapes) or glyphs with no Unicode mapping.
    unsearchable_marks: bool,
}

/// What makes a stroke the same glyph as a fill: its font, glyph and text, and the exact
/// placement the interpreter drew it with. The stroke pass of fill-and-stroke text replays the
/// fill pass, so each matches bit for bit.
#[derive(PartialEq)]
struct GlyphIdentity {
    font: u128,
    glyph: u32,
    text: Option<String>,
    transform: [u64; 6],
}

/// Collects a page's text as the interpreter draws it: all of it, the part outside artifacts, and how much picture it holds.
struct Extractor {
    all: String,
    content: String,
    image: bool,
    image_area: f64,
    /// Marked-content nesting, innermost last; `true` where the sequence is an artifact.
    marks: Vec<bool>,
    /// The page's box: a picture counts only where it lands on the page.
    page: kurbo::Rect,
    /// The clip in force at each depth of the clip stack, innermost last (page space).
    clips: Vec<kurbo::Rect>,
    /// See [`PageText::unsearchable_marks`].
    unsearchable_marks: bool,
    /// The glyphs filled since the last stroke pass, in order: a fill-and-stroke operation's fills
    /// end it, and its stroke pass repeats them.
    fill_pass: Vec<GlyphIdentity>,
    /// The stroke pass under way: where its fills start in `fill_pass` and how many it matched. A
    /// stroke that isn't the next of them is stroke-only text, which is text like any other.
    stroke_pass: Option<(usize, usize)>,
}

impl Extractor {
    /// Whether drawing is inside an `Artifact` marked-content sequence (headers, footers, watermarks).
    fn in_artifact(&self) -> bool {
        self.marks.iter().any(|artifact| *artifact)
    }
}

impl Device<'_> for Extractor {
    /// Ignored: masks don't change the text.
    fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
    /// Ignored: blend modes don't change the text.
    fn set_blend_mode(&mut self, _: BlendMode) {}
    /// A shape outside artifacts carries no text: a page of nothing else isn't a blank page (text
    /// set in a font that couldn't be embedded is drawn as shapes).
    fn draw_path(&mut self, _: &kurbo::BezPath, _: kurbo::Affine, _: &Paint<'_>, _: &PathDrawMode) {
        if !self.in_artifact() {
            self.unsearchable_marks = true;
        }
    }
    /// Narrow the area pictures can show in to the clip's bounds.
    fn push_clip_path(&mut self, clip: &ClipPath) {
        let inner = self.clips.last().copied().unwrap_or(self.page);
        let bounds = kurbo::Shape::bounding_box(&clip.path);
        let clipped = if bounds.is_finite() { inner.intersect(bounds) } else { inner };
        self.clips.push(clipped);
    }
    /// Ignored: groups don't change the text.
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
    /// Record a glyph's Unicode text; one with no mapping counts as U+FFFD. The stroke pass of
    /// fill-and-stroke text repeats its fill pass and adds nothing; stroke-only text is recorded.
    fn draw_glyph(&mut self, g: &Glyph<'_>, transform: kurbo::Affine, glyph_transform: kurbo::Affine, _: &Paint<'_>, mode: &GlyphDrawMode) {
        let unicode = g.as_unicode();
        let (font, glyph) = match g {
            Glyph::Outline(o) => (o.font_cache_key(), o.glyph_id().to_u32()),
            Glyph::Type3(_) => (0, 0),
        };
        let text = unicode.as_ref().map(|u| match u {
            BfString::Char(c) => c.to_string(),
            BfString::String(s) => s.clone(),
        });
        let identity = GlyphIdentity { font, glyph, text, transform: (transform * glyph_transform).as_coeffs().map(f64::to_bits) };
        if matches!(mode, GlyphDrawMode::Stroke(_)) {
            let next = self.stroke_pass.is_some_and(|(start, done)| self.fill_pass.get(start + done).is_some_and(|f| *f == identity));
            if next {
                if let Some((_, done)) = self.stroke_pass.as_mut() {
                    *done += 1;
                }
                return;
            }
            // The start of a stroke pass over the latest fills, or stroke-only text.
            match self.fill_pass.iter().rposition(|f| *f == identity) {
                Some(start) => {
                    self.stroke_pass = Some((start, 1));
                    return;
                }
                None => {
                    self.fill_pass.clear();
                    self.stroke_pass = None;
                }
            }
        } else if self.stroke_pass.take().is_some() {
            // A fill after a stroke pass starts the next operation.
            self.fill_pass.clear();
        }
        if matches!(mode, GlyphDrawMode::Fill) {
            self.fill_pass.push(identity);
        }
        let artifact = self.in_artifact();
        if unicode.is_none() && !artifact {
            self.unsearchable_marks = true;
        }
        match unicode {
            Some(BfString::Char(c)) => {
                self.all.push(c);
                if !artifact {
                    self.content.push(c);
                }
            }
            Some(BfString::String(s)) => {
                self.all.push_str(&s);
                if !artifact {
                    self.content.push_str(&s);
                }
            }
            None => {
                self.all.push('\u{FFFD}');
                if !artifact {
                    self.content.push('\u{FFFD}');
                }
            }
        }
    }
    /// Note a picture outside artifacts and add the page area it covers.
    fn draw_image(&mut self, image: Image<'_, '_>, transform: kurbo::Affine) {
        // Page furniture can carry a logo or watermark image; that is not document content.
        if !self.in_artifact() {
            self.image = true;
            // Only what shows: the picture's placed bounds within the clip in force and the page.
            let shown = self.clips.last().copied().unwrap_or(self.page).intersect(self.page);
            let area = placed_image_area(&image, transform, shown);
            if area.is_finite() && area > 0.0 {
                self.image_area = (self.image_area + area).min(MAX_AREA);
            }
        }
    }
    /// Leave the innermost clip.
    fn pop_clip_path(&mut self) {
        self.clips.pop();
    }
    /// Ignored: groups don't change the text.
    fn pop_transparency_group(&mut self) {}
    // Headers, footers and watermarks are written inside an `Artifact` marked-content sequence.
    /// Enter a marked-content sequence, noting whether it is an artifact.
    fn begin_marked_content(&mut self, tag: &[u8], _: Option<i32>) {
        self.marks.push(tag == b"Artifact");
    }
    /// Leave the innermost marked-content sequence.
    fn end_marked_content(&mut self) {
        self.marks.pop();
    }
}

/// Cap on a page's counted picture area, so a hostile transform can't overflow the sum.
const MAX_AREA: f64 = 1.0e12;

/// The page-space area a picture covers within `shown` (the clip in force, on the page). The
/// interpreter's transform maps the picture's own pixel space to the page, so the placed
/// rectangle's bounding box is the picture's extent. Anything non-finite or empty counts as no
/// coverage.
fn placed_image_area(image: &Image<'_, '_>, transform: kurbo::Affine, shown: kurbo::Rect) -> f64 {
    let w = image.width() as f64;
    let h = image.height() as f64;
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return 0.0;
    }
    let corners = [
        transform * kurbo::Point::new(0.0, 0.0),
        transform * kurbo::Point::new(w, 0.0),
        transform * kurbo::Point::new(0.0, h),
        transform * kurbo::Point::new(w, h),
    ];
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for p in corners {
        if !p.x.is_finite() || !p.y.is_finite() {
            return 0.0;
        }
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    let visible = kurbo::Rect::new(min_x, min_y, max_x, max_y).intersect(shown);
    let area = visible.width().max(0.0) * visible.height().max(0.0);
    if area.is_finite() { area.max(0.0) } else { 0.0 }
}

/// Per page, the text inside and outside artifact-marked content, and whether the page drew a
/// picture of its own.
fn extract_pages(bytes: &[u8]) -> Result<Vec<PageText>, String> {
    if bytes.len() < 8 || !bytes.starts_with(b"%PDF") {
        return Err("not a PDF".into());
    }
    let pdf = Pdf::new(bytes.to_vec()).map_err(|e| format!("{e:?}"))?;
    let cache = InterpreterCache::new();
    let mut out = Vec::new();
    for page in pdf.pages().iter() {
        let mut ctx = Context::new(kurbo::Affine::IDENTITY, kurbo::Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), InterpreterSettings::default());
        let box_ = page.intersected_crop_box();
        let page_rect = kurbo::Rect::new(box_.x0, box_.y0, box_.x1, box_.y1);
        let mut ex = Extractor {
            all: String::new(),
            content: String::new(),
            image: false,
            image_area: 0.0,
            marks: Vec::new(),
            page: page_rect,
            clips: Vec::new(),
            unsearchable_marks: false,
            fill_pass: Vec::new(),
            stroke_pass: None,
        };
        interpret_page(page, &mut ctx, &mut ex);
        let page_area = (box_.width().max(0.0) * box_.height().max(0.0)).min(MAX_AREA);
        out.push(PageText {
            all: ex.all,
            content: ex.content,
            image: ex.image,
            image_area: ex.image_area,
            page_area,
            unsearchable_marks: ex.unsearchable_marks,
        });
    }
    Ok(out)
}

/// Unicode extracted from every page (empty strings for pages with no text), page furniture
/// included. [`extract_verdict`] is what judges a PDF's text layer, leaving furniture out.
pub fn extract_page_text(bytes: &[u8]) -> Result<Vec<String>, String> {
    Ok(extract_pages(bytes)?.into_iter().map(|p| p.all).collect())
}

/// How much of a page a picture has to cover before a page with only a little text on it is read
/// as a scan rather than a text page with a small figure.
const SCAN_COVERAGE: f64 = 0.15;
/// What a PDF's text layer looks like once every page is considered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Every page carries its own extractable text, or is blank or furniture-only.
    Searchable,
    /// The document carries no extractable text of its own and no picture that could hold some:
    /// nothing is extractable, so it is read as not searchable.
    NotSearchable,
    /// A page draws a picture that dominates it, so the page's own text (if any) cannot verify the
    /// picture's content.
    Uncertain,
}

/// Judge a PDF's text layer page by page.
///
/// A page counts as carrying a text layer when it has any extractable character of its own outside
/// artifact-marked furniture — a word, a number or a symbol all count; there is no minimum document
/// length, so a fully extractable one-line (or numeric) document is searchable.
///
/// Coverage is what matters, not a single page: a page that draws a picture of its own (a scan,
/// photograph or figure, outside page furniture) and covers most of the page cannot be certified
/// searchable from unrelated text on the same page (a caption, page number, or long paragraph
/// beside the scan) — so a searchable cover followed by scanned body pages is **not** certified
/// searchable, and a scan that is the whole document (with no text layer anywhere) is uncertain
/// too, not confidently without a text layer. Blank and furniture-only pages are allowed.
pub fn extract_verdict(bytes: &[u8]) -> Verdict {
    extract_verdict_detail(bytes).verdict
}

/// Per-page detail for [`extract_verdict`]: which pages could not be certified searchable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerdictDetail {
    pub verdict: Verdict,
    /// 1-based page numbers dominated by a picture whose text layer could not be verified.
    pub unverifiable_pages: Vec<usize>,
}

/// Judge a PDF's text layer and record pages whose scan coverage could not be verified.
pub fn extract_verdict_detail(bytes: &[u8]) -> VerdictDetail {
    let Ok(pages) = extract_pages(bytes) else {
        return VerdictDetail { verdict: Verdict::NotSearchable, unverifiable_pages: Vec::new() };
    };
    let mut any_text = false;
    let mut uncertain = false;
    let mut unverifiable_pages = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        match page_coverage(page) {
            Coverage::Covered => {}
            Coverage::Uncertain => {
                uncertain = true;
                unverifiable_pages.push(index + 1);
            }
        }
        if has_text_layer(&page.content) {
            any_text = true;
        }
    }
    if uncertain {
        // A page dominated by a picture cannot be certified from unrelated text on it — and that
        // holds whether or not the document carries a text layer anywhere. A scan with only a
        // caption or a page number, or no extractable text at all, is an unverified picture, not a
        // document confidently without a text layer.
        return VerdictDetail { verdict: Verdict::Uncertain, unverifiable_pages };
    }
    if !any_text {
        return VerdictDetail { verdict: Verdict::NotSearchable, unverifiable_pages: Vec::new() };
    }
    VerdictDetail { verdict: Verdict::Searchable, unverifiable_pages: Vec::new() }
}

/// One page's text coverage: its own words against any picture that dominates it.
enum Coverage {
    Covered,
    Uncertain,
}

/// Whether a page's own text covers it, or a picture dominates it so its text can't be trusted.
fn page_coverage(page: &PageText) -> Coverage {
    // A page whose only marks are shapes or unmapped glyphs isn't blank: its words (a body written as
    // shapes when its font couldn't be embedded) can't be found, and text on another page doesn't
    // make them searchable. A picture on the page, however small, doesn't either.
    if page.unsearchable_marks && !has_text_layer(&page.content) {
        return Coverage::Uncertain;
    }
    if !page.image {
        // A page with its own text, or a blank or furniture-only page, never leaves a gap; the
        // document-wide "any text at all" rule is what rejects a PDF with no text layer.
        return Coverage::Covered;
    }
    let coverage = if page.page_area > 0.0 && page.image_area.is_finite() { (page.image_area / page.page_area).clamp(0.0, 1.0) } else { 1.0 };
    if coverage < SCAN_COVERAGE {
        // A small figure; the text beside it is the page's own content.
        return Coverage::Covered;
    }
    // A page-dominating picture (a scan) cannot be certified searchable from any extractable text on
    // the same page — captions, page numbers, or long paragraphs beside the scan do not verify the
    // image's content.
    Coverage::Uncertain
}

/// Does the page carry any extractable text of its own (outside artifact-marked furniture)? Any
/// non-whitespace character counts — a word, a number or a symbol — because a text layer is present
/// whatever the characters. Whether that text certifies a page-dominating picture is a different
/// question, answered by [`page_coverage`]: text on the same page never verifies the picture.
fn has_text_layer(content: &str) -> bool {
    // A glyph with no Unicode mapping is extracted as U+FFFD: nothing in it can be searched.
    content.chars().any(|c| !c.is_whitespace() && c != char::REPLACEMENT_CHARACTER)
}

#[cfg(test)]
mod text_layer_tests {
    use super::has_text_layer;

    #[test]
    fn unmapped_glyphs_are_not_a_text_layer() {
        assert!(!has_text_layer("\u{FFFD}\u{FFFD} \u{FFFD}\n"), "only unmapped glyphs: nothing to search");
        assert!(!has_text_layer(" \n\t"));
        assert!(has_text_layer("\u{FFFD}Brief\u{FFFD}"), "a mapped word is a text layer");
        assert!(has_text_layer("§ 12"));
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::{Verdict, extract_page_text, extract_verdict_detail};

    /// A PDF of one page per content stream, with Helvetica as `/F1` and an `/Im` picture of
    /// `w` x `h` RGB pixels: original synthetic test input.
    fn pdf(streams: &[&str], (w, h): (u32, u32)) -> Vec<u8> {
        let n = streams.len();
        let kids = (0..n).map(|i| format!("{} 0 R", 5 + i * 2)).collect::<Vec<_>>().join(" ");
        let pixels = "\u{7f}".repeat((w * h * 3) as usize);
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Count {n} /Kids [{kids}] >>"),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            format!(
                "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n{pixels}\nendstream",
                pixels.len()
            ),
        ];
        for (i, content) in streams.iter().enumerate() {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> /XObject << /Im 4 0 R >> >> /Contents {} 0 R >>",
                6 + i * 2
            ));
            objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
        }
        let mut bytes = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
        }
        let start = bytes.len();
        bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
        for offset in &offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF", offsets.len() + 1).as_bytes());
        bytes
    }

    /// A page whose only marks are shapes (a body drawn as outlines when its font couldn't be
    /// embedded) is not a blank page: the cover's text doesn't make it searchable.
    #[test]
    fn a_page_of_shapes_is_not_certified_by_another_pages_text() {
        let bytes = pdf(&["BT /F1 12 Tf 72 720 Td (Cover) Tj ET", "72 700 m 300 700 l 300 680 l h f"], (1, 1));
        let detail = extract_verdict_detail(&bytes);
        assert_eq!(detail.verdict, Verdict::Uncertain);
        assert_eq!(detail.unverifiable_pages, vec![2]);
        // A genuinely blank page still passes.
        let blank = pdf(&["BT /F1 12 Tf 72 720 Td (Cover) Tj ET", ""], (1, 1));
        assert_eq!(extract_verdict_detail(&blank).verdict, Verdict::Searchable);
    }

    /// A small picture (a seal, a logo) beside a body drawn as outlines doesn't make the page
    /// searchable either; the same picture on a page with its own words, or alone, still passes.
    #[test]
    fn a_small_picture_does_not_certify_a_page_of_shapes() {
        let cover = "BT /F1 12 Tf 72 720 Td (Cover) Tj ET";
        let seal = "q 40 0 0 40 500 720 cm /Im Do Q";
        let shapes = format!("72 700 m 300 700 l 300 680 l h f {seal}");
        let detail = extract_verdict_detail(&pdf(&[cover, &shapes], (1, 1)));
        assert_eq!(detail.verdict, Verdict::Uncertain);
        assert_eq!(detail.unverifiable_pages, vec![2]);
        let words = format!("BT /F1 12 Tf 72 700 Td (Body) Tj ET {shapes}");
        assert_eq!(extract_verdict_detail(&pdf(&[cover, &words], (1, 1))).verdict, Verdict::Searchable);
        assert_eq!(extract_verdict_detail(&pdf(&[cover, seal], (1, 1))).verdict, Verdict::Searchable);
    }

    /// Stroke-only text (`1 Tr`) is text: a document of it has a text layer.
    #[test]
    fn stroke_only_text_is_extracted() {
        let bytes = pdf(&["BT /F1 12 Tf 1 Tr 72 720 Td (Outlined words) Tj ET"], (1, 1));
        assert!(extract_page_text(&bytes).unwrap()[0].contains("Outlined words"));
        assert_eq!(extract_verdict_detail(&bytes).verdict, Verdict::Searchable);
        // Fill-and-stroke text reads once, not twice.
        let both = pdf(&["BT /F1 12 Tf 0 Tr 72 720 Td (Plain ) Tj 2 Tr (Twice) Tj ET"], (1, 1));
        assert_eq!(extract_page_text(&both).unwrap()[0].matches("Twice").count(), 1, "after filled text too");
    }

    /// A large picture clipped to a small figure covers only the figure: with its caption, the
    /// page is a text page, not a scan.
    #[test]
    fn a_clipped_picture_counts_only_what_shows() {
        let bytes = pdf(&["BT /F1 12 Tf 72 720 Td (Figure 1: a detail) Tj ET q 100 400 80 40 re W n 800 0 0 400 100 400 cm /Im Do Q"], (8, 4));
        assert_eq!(extract_verdict_detail(&bytes).verdict, Verdict::Searchable);
        // Unclipped, the same picture dominates the page.
        let unclipped = pdf(&["BT /F1 12 Tf 72 720 Td (Figure 1: a detail) Tj ET q 400 0 0 400 100 300 cm /Im Do Q"], (8, 4));
        assert_eq!(extract_verdict_detail(&unclipped).verdict, Verdict::Uncertain);
    }
}
