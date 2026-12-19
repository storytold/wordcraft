//! Best-effort PDF reflow into ordinary editable paragraphs and inline pictures.
//! PDF drawing coordinates are evidence for reading order, not a word-processing model.

use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use hayro_cmap::BfString;
use hayro_interpret::CacheKey;
use hayro_interpret::font::Glyph;
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, ImageData, InterpreterCache, InterpreterSettings, Paint, PathDrawMode, SoftMask,
    interpret_page,
};
use hayro_syntax::object::{Dict, Name};
use hayro_syntax::{DecodeLimits, LoadPdfError, Pdf};
use kurbo::{Affine, BezPath, Point, Rect};
use wordcraft_doc::para::{InlineObject, Run};
use wordcraft_doc::props::TextColor;
use wordcraft_doc::{CharProps, Document, Paragraph, Rgb, para_block};

/// Maximum encoded input size accepted by the reflow importer.
pub const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_PAGES: usize = 500;
const MAX_GLYPHS: usize = 1_000_000;
const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
const MAX_FONTS: usize = 4096;
const MAX_PAGE_GLYPHS: usize = 100_000;
const MAX_IMAGE_PIXELS: u64 = 16_000_000;
const MAX_TOTAL_PIXELS: u64 = 64_000_000;
const MAX_IMAGES: usize = 1000;

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("PDF import needs a password")]
    NeedsPassword,
    #[error("the PDF password is incorrect")]
    WrongPassword,
    #[error("invalid or unsupported PDF")]
    Invalid,
    #[error("PDF import limit exceeded: {0}")]
    Limit(&'static str),
    #[error("PDF contains no extractable text or supported pictures; outlined text requires OCR")]
    NoContent,
    #[error("PDF picture could not be imported: {0}")]
    Image(String),
}

/// Conversion details for UI, CLI and MCP callers. Warnings describe information not retained.
#[derive(Debug, Default)]
pub struct ImportSummary {
    pub pages: usize,
    pub text_characters: usize,
    pub images: usize,
    pub warnings: Vec<String>,
    /// The PDF was encrypted and unlocked with a password, so its contents were protected: the
    /// converted copy must not be written anywhere unprotected before the user chooses to save it.
    pub password_protected: bool,
}

/// Refuse a picture whose compressed data declares more pixels than the import allows, before
/// anything decodes it. A JPEG, JPEG 2000 or JBIG2 stream carries its own dimensions, which can
/// be far larger than the picture's `/Width` and `/Height`; the decoder allocates for its own, so
/// the check in [`Collector::draw_image`] would come after the memory is spent. Only the codec
/// headers are read here, for a codec that is the stream's first filter. A codec behind another
/// filter (`[/FlateDecode /JPXDecode]`) is bounded while it decodes instead: [`open`] sets the
/// document's JPEG 2000 and JBIG2 pixel limit to [`MAX_IMAGE_PIXELS`], and a JPEG decodes at no
/// more than the picture's `/Width` and `/Height`, which `draw_image` checks first.
fn check_codec_dimensions(pdf: &Pdf) -> Result<(), ImportError> {
    use hayro_syntax::Filter;
    use hayro_syntax::object::dict::keys::{DECODE_PARMS, DP, JBIG2_GLOBALS, SUBTYPE};
    use hayro_syntax::object::{Array, Object, Stream};
    for object in pdf.objects() {
        let Object::Stream(stream) = object else { continue };
        let dict = stream.dict();
        if !dict.get::<Name<'_>>(SUBTYPE).is_some_and(|n| n.as_str() == "Image") {
            continue;
        }
        let Some(first) = stream.filters().first().copied() else { continue };
        let data = stream.raw_data();
        let size = match first {
            Filter::DctDecode => jpeg_dimensions(&data),
            Filter::JpxDecode => {
                let settings = hayro_jpeg2000::DecodeSettings { resolve_palette_indices: false, strict: false, target_resolution: None };
                hayro_jpeg2000::Image::new(&data, &settings).ok().map(|i| (i.width(), i.height()))
            }
            Filter::Jbig2Decode => {
                let params = dict
                    .get::<Dict<'_>>(DP)
                    .or_else(|| dict.get::<Dict<'_>>(DECODE_PARMS))
                    .or_else(|| dict.get::<Array<'_>>(DP).or_else(|| dict.get::<Array<'_>>(DECODE_PARMS)).and_then(|a| a.iter::<Dict<'_>>().next()));
                let globals = params.and_then(|p| p.get::<Stream<'_>>(JBIG2_GLOBALS)).and_then(|g| g.decoded().ok());
                hayro_jbig2::Image::new_embedded(&data, globals.as_deref()).ok().map(|i| (i.width(), i.height()))
            }
            _ => None,
        };
        if let Some((w, h)) = size
            && u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS
        {
            return Err(picture_limit());
        }
    }
    Ok(())
}

/// The limit a picture's size or count went past.
fn picture_limit() -> ImportError {
    ImportError::Limit("picture size/count (16 MP each, 64 MP total, 1000 pictures)")
}

/// Width and height from a JPEG's start-of-frame marker, without decoding it.
fn jpeg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = data.windows(2).position(|w| w == [0xFF, 0xD8])? + 2;
    while i + 4 <= data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = data[i + 1];
        if marker == 0xFF || marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            i += if marker == 0xFF { 1 } else { 2 };
            continue;
        }
        let len = usize::from(u16::from_be_bytes([data[i + 2], data[i + 3]]));
        let sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if sof {
            let h = u16::from_be_bytes([*data.get(i + 5)?, *data.get(i + 6)?]);
            let w = u16::from_be_bytes([*data.get(i + 7)?, *data.get(i + 8)?]);
            return Some((u32::from(w), u32::from(h)));
        }
        if marker == 0xDA || len < 2 {
            return None;
        }
        i += 2 + len;
    }
    None
}

/// Load the PDF with the import's own picture limit: a JPEG 2000 or JBIG2 picture that would
/// decode to more than [`MAX_IMAGE_PIXELS`] is refused by the decoder, wherever it sits in the
/// stream's filter chain, before its pixels are allocated.
fn open(bytes: &[u8], password: &str) -> Result<Pdf, LoadPdfError> {
    Pdf::new_with_password_and_limits(bytes.to_vec(), password, DecodeLimits::default().with_max_image_pixels(MAX_IMAGE_PIXELS))
}

/// Identify PDF content even when the filename has no extension or a misleading one: a `%PDF-`
/// header at the start, after a UTF-8 byte-order mark and blank space, or one at the start of a
/// line after a short wrapper (a mail or transfer prefix) within the first 1024 bytes. The parser
/// finds such a header too. A wrapped header must give a version (`%PDF-1.7`) and the file must
/// end as a PDF does (`%%EOF` near its end), so text that only quotes a header stays text.
pub fn is_pdf(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    let head = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head);
    if head.trim_ascii_start().starts_with(b"%PDF-") {
        return true;
    }
    let versioned = |at: &[u8]| {
        at.starts_with(b"%PDF-") && at.get(5).is_some_and(u8::is_ascii_digit) && at.get(6) == Some(&b'.') && at.get(7).is_some_and(u8::is_ascii_digit)
    };
    let wrapped = (1..head.len()).any(|i| matches!(head[i - 1], b'\n' | b'\r') && versioned(&head[i..]));
    wrapped && bytes[bytes.len().saturating_sub(1024)..].windows(5).any(|w| w == b"%%EOF")
}

/// Import without changing or writing the original PDF. No scripts or external resources run.
pub fn read(bytes: &[u8], password: Option<&str>) -> Result<(Document, ImportSummary), ImportError> {
    if bytes.len() > MAX_BYTES {
        return Err(ImportError::Limit("64 MiB input"));
    }
    let pdf = open(bytes, password.unwrap_or("")).map_err(|e| match e {
        LoadPdfError::Decryption(hayro_syntax::DecryptionError::PasswordProtected) => {
            if password.is_some() {
                ImportError::WrongPassword
            } else {
                ImportError::NeedsPassword
            }
        }
        _ => ImportError::Invalid,
    })?;
    if pdf.pages().is_empty() || pdf.pages().len() > MAX_PAGES {
        return Err(ImportError::Limit("1–500 pages"));
    }
    check_codec_dimensions(&pdf)?;
    let mut doc = Document::new();
    doc.body.clear();
    let unlocked = pdf.is_encrypted() && password.is_some_and(|p| !p.is_empty());
    let mut summary = ImportSummary { pages: pdf.pages().len(), password_protected: unlocked, ..Default::default() };
    if unlocked {
        summary.warnings.push("To protect the converted document, set a password when saving it. The PDF password only unlocks the source.".into());
    }
    let mut pixels = 0;
    let mut glyphs = 0;
    let mut text_bytes = 0;
    let mut has_graphics = false;
    let mut missing_unicode = false;
    let mut complex_layout = false;
    let mut skipped_pictures = false;
    let mut picture_only = false;
    let interpretation_warning = Arc::new(AtomicBool::new(false));
    for (index, page) in pdf.pages().iter().enumerate() {
        // Release per-page interpretation caches rather than retaining decoded resources for all pages.
        let cache = InterpreterCache::new();
        let warning = interpretation_warning.clone();
        let settings = InterpreterSettings {
            render_annotations: false,
            warning_sink: Arc::new(move |_| {
                warning.store(true, Ordering::Relaxed);
            }),
            ..Default::default()
        };
        let (w, h) = page.render_dimensions();
        if !w.is_finite() || !h.is_finite() || w > 14_400.0 || h > 14_400.0 {
            return Err(ImportError::Limit("page dimensions"));
        }
        let mut context = Context::new(
            Affine::new(page.initial_transform(true).as_coeffs()),
            Rect::new(0.0, 0.0, f64::from(w), f64::from(h)),
            &cache,
            pdf.xref(),
            settings,
        );
        let mut collector = Collector::new(pixels, summary.images, MAX_TEXT_BYTES - text_bytes);
        collector.register_type1_fonts(&page.resources().fonts);
        if let Some(error) = collector.error.take() {
            return Err(error);
        }
        interpret_page(page, &mut context, &mut collector);
        if let Some(error) = collector.error.take() {
            return Err(error);
        }
        pixels = collector.pixels;
        text_bytes += collector.text_bytes;
        glyphs += collector.glyphs.len();
        if glyphs > MAX_GLYPHS {
            return Err(ImportError::Limit("one million text glyphs"));
        }
        summary.text_characters += collector.glyphs.iter().map(|g| g.text.chars().count()).sum::<usize>();
        summary.images += collector.pictures.len();
        picture_only |= collector.glyphs.is_empty() && !collector.pictures.is_empty();
        has_graphics |= collector.has_graphics;
        missing_unicode |= collector.missing_unicode;
        complex_layout |= collector.complex_layout;
        skipped_pictures |= collector.skipped_pictures;
        let paragraphs = reflow(collector, &mut doc)?;
        for (i, mut paragraph) in paragraphs.into_iter().enumerate() {
            if index > 0 && i == 0 {
                paragraph.props.page_break_before = Some(true);
            }
            doc.body.push(para_block(paragraph));
        }
    }
    if summary.text_characters == 0 && summary.images == 0 {
        return Err(ImportError::NoContent);
    }
    summary.warnings.push(
        "PDF layout is reconstructed approximately. Tables, columns, forms, links, annotations and document structure are not reconstructed.".into(),
    );
    if picture_only {
        summary.warnings.push("Some pages have no extractable text. Their pictures remain images; OCR is not performed.".into());
    }
    if has_graphics {
        summary.warnings.push("Vector drawings, rules and decorative backgrounds are not imported.".into());
    }
    if missing_unicode {
        summary.warnings.push("Some characters have no usable Unicode mapping and were replaced with �.".into());
    }
    if complex_layout {
        summary.warnings.push(
            "Rotated, right-to-left or unusually positioned content needs review after conversion to horizontal text and inline pictures.".into(),
        );
    }
    if skipped_pictures {
        summary.warnings.push("Some pictures with no area, or too large to place, were left out.".into());
    }
    if interpretation_warning.load(Ordering::Relaxed) {
        summary.warnings.push("The PDF interpreter reported unsupported or unreadable content; inspect the converted document.".into());
    }
    doc.ensure_nonempty();
    Ok((doc, summary))
}

struct TextGlyph {
    text: String,
    x: f64,
    y: f64,
    end: f64,
    size: f32,
    font: Arc<CharProps>,
    color: Option<TextColor>,
}

struct Picture {
    y: f64,
    x: f64,
    width: f32,
    height: f32,
    bytes: Vec<u8>,
}

/// What makes a stroke the same glyph as a fill: its font, glyph and text, and the exact
/// placement and size the interpreter drew it with. The stroke pass of a fill-and-stroke operation
/// replays the fill pass, so each matches bit for bit; text stroked by a separate operation at
/// another size or with another glyph does not.
#[derive(PartialEq)]
struct GlyphIdentity {
    font: u128,
    glyph: u32,
    text: String,
    transform: [u64; 6],
}

struct Collector {
    glyphs: Vec<TextGlyph>,
    /// The glyphs filled since the last stroke pass, in drawing order, with their index in
    /// `glyphs`. The interpreter fills a whole fill-and-stroke text-showing operation, then strokes
    /// the same glyphs again in the same order, so that operation's fills end this list.
    fill_pass: Vec<(GlyphIdentity, usize)>,
    /// The stroke pass under way: where its operation's fills start in `fill_pass` and how many
    /// it has matched. A stroke that is not the next of them, by its identity
    /// ([`GlyphIdentity`]), is stroke-only text.
    stroke_pass: Option<(usize, usize)>,
    pictures: Vec<Picture>,
    fonts: HashMap<u128, Arc<CharProps>>,
    pixels: u64,
    previous_images: usize,
    text_bytes: usize,
    max_text_bytes: usize,
    error: Option<ImportError>,
    has_graphics: bool,
    missing_unicode: bool,
    complex_layout: bool,
    /// A picture with no area, or one too large to place, was left out.
    skipped_pictures: bool,
}

impl Collector {
    // The interpreter exposes embedded TrueType metadata through Glyph::font_data, but not
    // Type1/standard-font metadata. Its documented cache key identifies the resource dictionary.
    fn register_type1_fonts(&mut self, fonts: &Dict<'_>) {
        for (name, _) in fonts.entries() {
            let Some(font) = fonts.get::<Dict<'_>>(name.as_str()) else { continue };
            if !font.get::<Name<'_>>(b"Subtype").is_some_and(|n| matches!(n.as_str(), "Type1" | "MMType1")) {
                continue;
            }
            let Some(base) = font.get::<Name<'_>>(b"BaseFont") else { continue };
            let base = base.as_str().split_once('+').map_or(base.as_str(), |(_, name)| name);
            let descriptor = font.get::<Dict<'_>>(b"FontDescriptor");
            let weight = descriptor.as_ref().and_then(|d| d.get::<u32>(b"FontWeight")).unwrap_or(400);
            let flags = descriptor.as_ref().and_then(|d| d.get::<u32>(b"Flags")).unwrap_or(0);
            let family = ["-BoldOblique", "-BoldItalic", "-Oblique", "-Italic", "-Bold", "-Roman"]
                .iter()
                .find_map(|suffix| base.strip_suffix(suffix))
                .unwrap_or(base);
            // Only a font this registers counts toward the limit, as in `draw_glyph`.
            let key = font.cache_key();
            if !self.fonts.contains_key(&key) && self.fonts.len() >= MAX_FONTS {
                self.error = Some(ImportError::Limit("4096 fonts per page"));
                return;
            }
            self.fonts.insert(
                key,
                Arc::new(CharProps {
                    font: Some(family.to_string()),
                    bold: Some(weight >= 600 || base.contains("Bold")),
                    italic: Some(flags & 64 != 0 || base.contains("Italic") || base.contains("Oblique")),
                    ..Default::default()
                }),
            );
        }
    }

    /// The glyph a stroke repeats, when it is the stroke pass of fill-and-stroke text: the next
    /// glyph of the pass under way, or the start of a pass over the latest fills that begin with
    /// it (an operation's fills are the last ones drawn before its strokes). `None`: stroke-only
    /// text, which ends any pass.
    fn stroke_of_fill(&mut self, identity: &GlyphIdentity) -> Option<usize> {
        let next = self.stroke_pass.and_then(|(start, done)| self.fill_pass.get(start + done)).filter(|(f, _)| f == identity);
        if let (Some((_, i)), Some((_, done))) = (next, self.stroke_pass.as_mut()) {
            *done += 1;
            return Some(*i);
        }
        match self.fill_pass.iter().rposition(|(f, _)| f == identity) {
            Some(start) => {
                self.stroke_pass = Some((start, 1));
                self.fill_pass.get(start).map(|(_, i)| *i)
            }
            None => {
                self.fill_pass.clear();
                self.stroke_pass = None;
                None
            }
        }
    }

    fn new(pixels: u64, previous_images: usize, max_text_bytes: usize) -> Self {
        Self {
            glyphs: Vec::new(),
            fill_pass: Vec::new(),
            stroke_pass: None,
            pictures: Vec::new(),
            fonts: HashMap::new(),
            pixels,
            previous_images,
            text_bytes: 0,
            max_text_bytes,
            error: None,
            has_graphics: false,
            missing_unicode: false,
            complex_layout: false,
            skipped_pictures: false,
        }
    }
}

impl Device<'_> for Collector {
    fn draw_glyph(&mut self, glyph: &Glyph<'_>, transform: Affine, glyph_transform: Affine, paint: &Paint<'_>, mode: &GlyphDrawMode) {
        if self.error.is_some() {
            return;
        }
        let t = transform * glyph_transform;
        let [a, b, c, d, x, y] = t.as_coeffs();
        let size = (c.hypot(d) * 1000.0) as f32;
        if !t.as_coeffs().iter().all(|v| v.is_finite()) || !(0.1..=1440.0).contains(&size) {
            self.complex_layout = true;
            return;
        }
        self.complex_layout |= b.abs() > a.abs() * 0.1 || a < 0.0;
        let text = match glyph.as_unicode() {
            Some(BfString::Char(c)) => c.to_string(),
            Some(BfString::String(s)) => s,
            None => {
                self.missing_unicode = true;
                "�".into()
            }
        };
        if text.len() > 1024 {
            self.error = Some(ImportError::Limit("Unicode mapping length"));
            return;
        }
        self.complex_layout |= text.chars().any(wordcraft_fonts::is_rtl);
        // Object markers and control characters cannot be placed in paragraph text literally.
        let text: String = text.chars().filter(|c| !c.is_control() && *c != '\u{fffc}').collect();
        if text.is_empty() {
            return;
        }
        // Fill+stroke draws one glyph twice, the whole operation filled before it is stroked;
        // stroke-only text must still be editable.
        let (font_key, glyph_id) = match glyph {
            Glyph::Outline(g) => (g.font_cache_key(), g.glyph_id().to_u32()),
            Glyph::Type3(_) => (0, 0),
        };
        let identity = GlyphIdentity { font: font_key, glyph: glyph_id, text: text.clone(), transform: t.as_coeffs().map(f64::to_bits) };
        if matches!(mode, GlyphDrawMode::Stroke(_)) {
            if let Some(filled) = self.stroke_of_fill(&identity).and_then(|i| self.glyphs.get_mut(i)) {
                Arc::make_mut(&mut filled.font).bold = Some(true);
                return;
            }
        } else if self.stroke_pass.take().is_some() {
            // A fill after a stroke pass starts the next operation.
            self.fill_pass.clear();
        }
        // Only a glyph that adds to the page counts toward its limit: a stroke that matched its
        // fill above adds nothing.
        if self.glyphs.len() >= MAX_PAGE_GLYPHS {
            self.error = Some(ImportError::Limit("100,000 glyphs per page"));
            return;
        }
        if self.text_bytes + text.len() > self.max_text_bytes {
            self.error = Some(ImportError::Limit("8 MiB decoded text"));
            return;
        }
        self.text_bytes += text.len();
        let (font, advance) = if let Glyph::Outline(g) = glyph {
            if self.fonts.len() >= MAX_FONTS && !self.fonts.contains_key(&g.font_cache_key()) {
                self.error = Some(ImportError::Limit("4096 fonts per page"));
                return;
            }
            let font = self
                .fonts
                .entry(g.font_cache_key())
                .or_insert_with(|| {
                    let mut props = CharProps::default();
                    if let Some(data) = g.font_data() {
                        props.bold = Some(data.weight.is_some_and(|w| w >= 600));
                        props.italic = Some(data.is_italic);
                        props.font = data.postscript_name.map(|name| name.split_once('+').map_or(name.clone(), |(_, family)| family.to_string()));
                    }
                    Arc::new(props)
                })
                .clone();
            (font, g.advance_width().map(f64::from).unwrap_or(500.0))
        } else {
            (Arc::new(CharProps::default()), 500.0)
        };
        let end = (t * Point::new(advance, 0.0)).x;
        if matches!(mode, GlyphDrawMode::Fill) {
            self.fill_pass.push((identity, self.glyphs.len()));
        }
        self.glyphs.push(TextGlyph { text, x, y, end, size, font, color: text_color(paint) });
    }

    fn draw_image(&mut self, image: Image<'_, '_>, transform: Affine) {
        if self.error.is_some() {
            return;
        }
        let count = u64::from(image.width()) * u64::from(image.height());
        if count == 0 {
            self.skipped_pictures = true;
            return;
        }
        let bounds = transform.transform_rect_bbox(Rect::new(0.0, 0.0, f64::from(image.width()), f64::from(image.height())));
        // A degenerate placement (a zero-scale `cm` for a hidden placeholder) or one too large for
        // the document's f32 sizes leaves this picture out, whatever its size, before anything
        // decodes it or counts it against the picture limits; the rest of the import carries on.
        let (width, height) = (bounds.width() as f32, bounds.height() as f32);
        if !bounds.is_finite() || !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            self.skipped_pictures = true;
            return;
        }
        if count > MAX_IMAGE_PIXELS || self.pixels + count > MAX_TOTAL_PIXELS || self.previous_images + self.pictures.len() >= MAX_IMAGES {
            self.error = Some(picture_limit());
            return;
        }
        let mut decoded = None;
        // The decoder may return more pixels than the picture's `/Width` and `/Height` (a JPEG
        // 2000 or JBIG2 stream gives its own size): set when it returned more than one picture may have.
        let mut too_large = false;
        match image {
            Image::Raster(image) => image.with_rgba(
                |data, alpha| {
                    let (w, h) = (data.width(), data.height());
                    if u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS {
                        too_large = true;
                        return;
                    }
                    let mut rgba = match data {
                        ImageData::Rgb(data) => image::RgbImage::from_raw(w, h, data.data).map(|i| image::DynamicImage::ImageRgb8(i).into_rgba8()),
                        ImageData::Luma(data) => image::GrayImage::from_raw(w, h, data.data).map(|i| image::DynamicImage::ImageLuma8(i).into_rgba8()),
                    };
                    if let (Some(rgba), Some(alpha)) = (&mut rgba, alpha) {
                        if u64::from(alpha.width) * u64::from(alpha.height) > MAX_IMAGE_PIXELS {
                            too_large = true;
                            return;
                        }
                        let Some(alpha) = image::GrayImage::from_raw(alpha.width, alpha.height, alpha.data) else { return };
                        let alpha = if alpha.dimensions() == (w, h) {
                            alpha
                        } else {
                            image::imageops::resize(&alpha, w, h, image::imageops::FilterType::Triangle)
                        };
                        for (pixel, opacity) in rgba.pixels_mut().zip(alpha.into_raw()) {
                            pixel.0[3] = opacity;
                        }
                    }
                    decoded = rgba;
                },
                None,
            ),
            Image::Stencil(image) => image.with_stencil(
                |mask, paint| {
                    if u64::from(mask.width) * u64::from(mask.height) > MAX_IMAGE_PIXELS {
                        too_large = true;
                        return;
                    }
                    let color = match text_color(paint) {
                        Some(TextColor::Rgb(c)) => c,
                        _ => Rgb::BLACK,
                    };
                    let mut rgba = image::RgbaImage::new(mask.width, mask.height);
                    for (pixel, alpha) in rgba.pixels_mut().zip(mask.data) {
                        *pixel = image::Rgba([color.0, color.1, color.2, alpha]);
                    }
                    decoded = Some(rgba);
                },
                None,
            ),
        }
        if too_large {
            self.error = Some(picture_limit());
            return;
        }
        let Some(mut decoded) = decoded else {
            self.error = Some(ImportError::Image("unsupported or invalid image data".into()));
            return;
        };
        // The total counts the pixels kept, the decoded picture's, when it is larger than its
        // dictionary says.
        let kept = count.max(u64::from(decoded.width()) * u64::from(decoded.height()));
        if self.pixels + kept > MAX_TOTAL_PIXELS {
            self.error = Some(picture_limit());
            return;
        }
        self.pixels += kept;
        let [a, b, c, d, _, _] = transform.as_coeffs();
        // Preserve axis-aligned mirrors and quarter turns, including a page's /Rotate.
        if b.abs() < 1e-6 && c.abs() < 1e-6 {
            if a < 0.0 {
                image::imageops::flip_horizontal_in_place(&mut decoded);
            }
            if d < 0.0 {
                image::imageops::flip_vertical_in_place(&mut decoded);
            }
        } else if a.abs() < 1e-6 && d.abs() < 1e-6 {
            decoded = image::imageops::rotate90(&decoded);
            if c > 0.0 {
                image::imageops::flip_horizontal_in_place(&mut decoded);
            }
            if b < 0.0 {
                image::imageops::flip_vertical_in_place(&mut decoded);
            }
        } else {
            self.complex_layout = true;
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        if let Err(e) = decoded.write_to(&mut bytes, image::ImageFormat::Png) {
            self.error = Some(ImportError::Image(e.to_string()));
            return;
        }
        self.pictures.push(Picture { x: bounds.x0, y: bounds.y0, width, height, bytes: bytes.into_inner() });
    }

    fn draw_path(&mut self, _: &BezPath, _: Affine, _: &Paint<'_>, _: &PathDrawMode) {
        self.has_graphics = true;
    }
    fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
    fn set_blend_mode(&mut self, _: BlendMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn pop_clip_path(&mut self) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
    fn pop_transparency_group(&mut self) {}
}

fn text_color(paint: &Paint<'_>) -> Option<TextColor> {
    match paint {
        Paint::Color(c) => {
            let [r, g, b, _] = c.to_rgba().to_rgba8();
            Some(TextColor::Rgb(Rgb(r, g, b)))
        }
        Paint::Pattern(_) => None,
    }
}

struct Line {
    glyphs: Vec<TextGlyph>,
    x: f64,
    y: f64,
    end: f64,
    size: f32,
}

/// Sort once, then build lines and runs in linear passes (no repeated paragraph insertion).
fn reflow(mut collector: Collector, doc: &mut Document) -> Result<Vec<Paragraph>, ImportError> {
    collector.glyphs.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    let mut rows: Vec<Line> = Vec::new();
    for glyph in collector.glyphs {
        if let Some(row) = rows.last_mut()
            && (glyph.y - row.y).abs() <= f64::from(row.size.min(glyph.size)) * 0.25
        {
            row.x = row.x.min(glyph.x);
            row.end = row.end.max(glyph.end);
            row.glyphs.push(glyph);
        } else {
            rows.push(Line { x: glyph.x, y: glyph.y, end: glyph.end, size: glyph.size, glyphs: vec![glyph] });
        }
    }
    for row in &mut rows {
        row.glyphs.sort_by(|a, b| a.x.total_cmp(&b.x));
    }
    let max_width = rows.iter().map(|r| r.end - r.x).fold(0.0_f64, f64::max);
    collector.pictures.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    let mut pictures = collector.pictures.into_iter().peekable();
    let mut paragraphs: Vec<Paragraph> = Vec::new();
    let mut previous: Option<(f64, f64, f64, f32)> = None;
    for row in rows {
        while pictures.peek().is_some_and(|p| p.y <= row.y) {
            if let Some(picture) = pictures.next() {
                paragraphs.push(picture_paragraph(picture, doc)?);
            }
            previous = None;
        }
        let continues = previous.is_some_and(|(x, y, end, size)| {
            row.y > y
                && row.y - y < f64::from(size) * 1.6
                && (row.x - x).abs() < f64::from(size) * 0.6
                && (row.size - size).abs() < 0.5
                && end - x > max_width * 0.75
        });
        if !continues {
            paragraphs.push(Paragraph::new());
        }
        if let Some(p) = paragraphs.last_mut() {
            let mut end = None;
            for glyph in &row.glyphs {
                let mut props = (*glyph.font).clone();
                props.size = Some(glyph.size);
                props.color = glyph.color;
                let gap = end.is_some_and(|e| glyph.x - e > f64::from(glyph.size) * 0.2);
                let line_start = continues && end.is_none();
                if line_start && join_hyphenated(p, &glyph.text) {
                    // The word was split across the lines: it continues with no space.
                } else if (line_start || gap) && !p.text.ends_with(char::is_whitespace) && !glyph.text.starts_with(char::is_whitespace) {
                    append(p, " ", &props);
                }
                append(p, &glyph.text, &props);
                end = Some(glyph.end);
            }
        }
        previous = Some((row.x, row.y, row.end, row.size));
    }
    for picture in pictures {
        paragraphs.push(picture_paragraph(picture, doc)?);
    }
    if paragraphs.is_empty() {
        paragraphs.push(Paragraph::new());
    }
    Ok(paragraphs)
}

/// Join a word hyphenated across two lines; `true` when the next line's text follows with no
/// space. After a hyphen between letters, a lower-case letter means the word was split to fit
/// the line: the hyphen goes and the word reads whole again ("Chev-" + "ron" is "Chevron", as in
/// a justified court opinion). A capital keeps the hyphen ("Anglo-" + "Saxon"). A compound split
/// at its own hyphen ("self-" + "employed") loses it, as the reader can't tell the two apart.
fn join_hyphenated(p: &mut Paragraph, next: &str) -> bool {
    let Some(hyphen) = p.text.chars().next_back().filter(|c| matches!(c, '-' | '\u{AD}' | '\u{2010}')) else { return false };
    let before = p.text[..p.text.len() - hyphen.len_utf8()].chars().next_back();
    let Some(first) = next.chars().next() else { return false };
    if !before.is_some_and(char::is_alphabetic) || !first.is_alphabetic() {
        return false;
    }
    if first.is_lowercase() {
        p.text.truncate(p.text.len() - hyphen.len_utf8());
        if let Some(run) = p.runs.last_mut() {
            run.len = run.len.saturating_sub(hyphen.len_utf8());
            if run.len == 0 {
                p.runs.pop();
            }
        }
    }
    true
}

fn append(p: &mut Paragraph, text: &str, props: &CharProps) {
    p.text.push_str(text);
    if let Some(run) = p.runs.last_mut()
        && &run.props == props
    {
        run.len += text.len();
    } else {
        p.runs.push(Run { len: text.len(), props: props.clone() });
    }
    if p.runs.len() == 1 {
        p.mark = props.clone();
    }
}

fn picture_paragraph(picture: Picture, doc: &mut Document) -> Result<Paragraph, ImportError> {
    let scale = (doc.last_section.text_width() / picture.width).min((doc.last_section.text_height() - 24.0) / picture.height).min(1.0);
    let media = doc.add_media(picture.bytes, "png");
    let mut p = Paragraph::new();
    p.insert_object(
        0,
        InlineObject::Image {
            media,
            w: picture.width * scale,
            h: picture.height * scale,
            alt: "Imported PDF picture".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .map_err(|e| ImportError::Image(e.to_string()))?;
    Ok(p)
}

#[cfg(test)]
mod tests;
