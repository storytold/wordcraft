//! Open PDF pages as pictures in an untitled document (#8810).
use std::sync::Arc;

use craft_pdf::{interpret::InterpreterSettings, raster};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use wordcraft_doc::{
    CharProps, Document, Paragraph, SectionProps,
    para::{Anchor, Float, InlineObject, Wrap},
    para_block,
};

/// Bound the file read and base64 decode as well as the parser's input.
pub const MAX_PDF_IMPORT_BYTES: usize = 32 * 1024 * 1024;
const MAX_PAGES: usize = 100;
const MAX_PICTURE_BYTES: usize = 64 * 1024 * 1024;

/// Render each page independently at 144 dpi. Don't install a partial document if a page
/// can't be read, the renderer reports lost content, or the document exceeds a limit.
pub fn import_pdf_images(bytes: Vec<u8>) -> Result<Document, String> {
    let limits = craft_pdf::OpenOptions {
        max_input_bytes: MAX_PDF_IMPORT_BYTES,
        decode_limits: craft_pdf::syntax::DecodeLimits::default()
            .with_max_decoded_stream(32 * 1024 * 1024)
            .with_max_decoded_image(64 * 1024 * 1024)
            .with_max_image_pixels(16_000_000),
    };
    let pdf = craft_pdf::open_with_options(Arc::new(bytes), None, &limits).map_err(|e| e.to_string())?;
    let pages = pdf.pages();
    if !(1..=MAX_PAGES).contains(&pages.len()) {
        return Err(format!("Open PDF as Pictures requires a PDF with 1 to {MAX_PAGES} pages"));
    }
    let options = raster::Options { scale: [2.0; 2], background: [255; 4], max_coverage: Some(32_000_000), ..Default::default() };
    // Preflight every page before allocating the first raster. Bound the total decoded
    // picture area too, as the editor may need to display several pages at once.
    let mut total = 0;
    for (i, page) in pages.iter().enumerate() {
        let [w, h] = raster::dimensions(page, &options).map_err(|e| format!("PDF page {}: {e}", i + 1))?;
        let area = u64::from(w) * u64::from(h);
        total += area;
        if area > 12_000_000 || total > 64_000_000 {
            return Err("PDF pictures exceed 12 megapixels per page or 64 megapixels in total".into());
        }
    }

    let mut doc = Document::new();
    doc.body.clear();
    let settings = InterpreterSettings::default();
    let mut remaining = MAX_PICTURE_BYTES;
    for (i, page) in pages.iter().enumerate() {
        let label = format!("PDF page {}", i + 1);
        let raster = raster::render(page, &raster::RenderCache::new(), &settings, &options).map_err(|e| format!("{label}: {e}"))?;
        if !raster.diagnostics.is_empty() {
            return Err(format!("{label} could not be rendered completely"));
        }
        let mut png = Vec::new();
        // Opaque white makes the renderer's premultiplied samples straight RGBA as well.
        PngEncoder::new(&mut png)
            .write_image(raster.bytes(), raster.width, raster.height, ExtendedColorType::Rgba8)
            .map_err(|e| format!("{label}: {e}"))?;
        remaining = remaining.checked_sub(png.len()).ok_or("PDF pictures exceed 64 MiB")?;
        let media = doc.add_media(png, "png");

        // One section per page gives mixed paper sizes and orientations their own sheet.
        // Fit unusual sizes inside the editor's page range without stretching the image.
        let (width, height) = page.render_dimensions();
        let sheet =
            SectionProps { page_w: width.clamp(216.0, 1584.0), page_h: height.clamp(216.0, 1584.0), landscape: width > height, ..Default::default() };
        let scale = (sheet.page_w / width).min(sheet.page_h / height).min(1.0);
        let (w, h) = (width * scale, height * scale);
        let float = Float {
            wrap: Wrap::InFrontOfText,
            h_rel: Anchor::Page,
            v_rel: Anchor::Page,
            x: (sheet.page_w - w) / 2.0,
            y: (sheet.page_h - h) / 2.0,
            ..Default::default()
        };
        let picture = InlineObject::Image { media, w, h, alt: label, float, crop: [0.0; 4], fx: Default::default(), ole: None };
        let mut p = Paragraph::new();
        p.insert_object(0, picture, &CharProps::default()).map_err(|_| "Could not insert a PDF page picture")?;
        if i + 1 == pages.len() {
            doc.last_section = sheet;
        } else {
            p.section = Some(Box::new(sheet));
        }
        doc.body.push(para_block(p));
    }
    Ok(doc)
}
