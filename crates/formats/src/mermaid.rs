//! Mermaid diagrams in Markdown: render a fenced `mermaid` block to a PNG picture.
//!
//! The diagram text is parsed and laid out by the pure-Rust `mermaid-svg` crate (an MIT
//! dependency), then drawn to a transparent pixmap with `craft-svg` (the Craft SVG/`usvg`/
//! `resvg` pipeline). Text is shaped with WordCraft's bundled OFL fonts, so rendering is the
//! same on every platform and does not depend on installed fonts. The picture is inserted into
//! the document as an ordinary inline picture, with its source diagram type as alternative
//! text, so it prints, exports to PDF and DOCX, and saves with the document like any other
//! picture. A diagram that cannot be rendered stays as a grouped, non-proofed code block.
//!
//! Input is hostile: source bytes and the output raster size are bounded, and any failure (or a
//! panic in the third-party renderer) falls back to the original code instead of failing the
//! import.

use std::sync::{Arc, OnceLock};

use craft_svg::tree::usvg::fontdb;
use craft_svg::tree::{self, draw, usvg};

/// Most bytes one Mermaid block may have. Larger blocks stay as code with a warning.
pub const MAX_SOURCE_BYTES: usize = 128 * 1024;
/// Most Mermaid blocks one Markdown file may render. Later blocks stay as code with a warning.
pub const MAX_BLOCKS: usize = 128;
/// Pixels per SVG CSS pixel (`viewBox` unit) in the rasterised picture. Two gives a crisp
/// picture on high-density screens without making ordinary diagrams large files.
const RASTER_SCALE: f64 = 2.0;
/// Longest side of a rendered diagram, in pixels.
const MAX_RASTER_SIDE: f64 = 2_400.0;
/// Most pixels in a rendered diagram; very large diagrams are scaled down to fit.
const MAX_RASTER_PIXELS: f64 = 4_000_000.0;
/// Allocation budget for drawing one diagram, bytes.
const DRAW_BUDGET: u64 = 256 << 20;
/// CSS pixels to PostScript points (96 dpi to 72 dpi).
const PX_TO_PT: f64 = 0.75;
/// PNG text metadata key holding the Mermaid source a diagram picture was rendered from.
pub const MERMAID_PNG_KEY: &str = "wordcraft:mermaid";
/// PNG text metadata key holding a fingerprint of the picture's pixels, so an unrelated or
/// edited PNG carrying a `wordcraft:mermaid` text key is not mistaken for a generated diagram.
pub const MERMAID_PIXELS_KEY: &str = "wordcraft:mermaid-pixels";
/// Longest side of a rendered diagram on the page, in points.
const MAX_PICTURE_SIDE_PT: f64 = 2_000.0;
/// Smallest longest side of a rendered diagram on the page, in points.
const MIN_PICTURE_SIDE_PT: f64 = 1.0;
/// Packet diagrams draw every bit as a cell. These bounds keep a short packet source from asking
/// for an enormous SVG: the renderer's work is rows x bits per row x fields.
const MAX_PACKET_FIELDS: usize = 256;
const MAX_PACKET_BITS_PER_ROW: u32 = 512;
const MAX_PACKET_ROWS: u64 = 64;
const MAX_PACKET_CELLS: u64 = 2_048;

/// A rendered Mermaid diagram: PNG bytes and its size on the page, in points.
pub struct Rendered {
    pub png: Vec<u8>,
    pub width_pt: f32,
    pub height_pt: f32,
}

/// Draw a Mermaid diagram as a PNG picture.
///
/// The source's first non-empty line names the diagram kind (`flowchart TD`, `sequenceDiagram`,
/// `pie`, ...), or is empty for the parser's default. Errors are user-readable and mean the
/// block should stay as source code.
pub fn render(source: &str) -> Result<Rendered, String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!("the Mermaid source is {} KB, over the {} KB limit", source.len() / 1024, MAX_SOURCE_BYTES / 1024));
    }
    if source.trim().is_empty() {
        return Err("the Mermaid block is empty".into());
    }
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render_inner(source))) {
        Ok(result) => result,
        Err(_) => Err("the diagram renderer stopped unexpectedly".into()),
    }
}

fn render_inner(source: &str) -> Result<Rendered, String> {
    // Parse once to check the work the SVG renderer would do before it builds the SVG.
    let diagram = mermaid_svg::parse(source).map_err(|e| format!("the Mermaid syntax could not be read: {e}"))?;
    preflight_diagram(&diagram)?;
    // Render from source so preamble themes and directives apply exactly as `mermaid_svg::render` does.
    let svg = mermaid_svg::render(source).map_err(|e| format!("the Mermaid syntax could not be read: {e}"))?;
    let options = usvg_options();
    let limits = tree::Limits { bytes: 8 << 20, depth: 64, tree_depth: 64, xml_nodes: 200_000, embedded_bytes: 0, ..Default::default() };
    let parsed = tree::parse_text(&svg, &limits, &options).map_err(|e| format!("the diagram drawing could not be read: {e}"))?;
    let size = parsed.size();
    let (w, h) = (f64::from(size.width()), f64::from(size.height()));
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return Err("the diagram has no usable size".into());
    }
    let (width_px, height_px, scale) = raster_size(w, h)?;
    let ts = draw::tiny_skia::Transform::from_scale(scale as f32, scale as f32);
    let pixmap =
        draw::render(&parsed, ts, width_px, height_px, 0, DRAW_BUDGET).map_err(|e| format!("the diagram could not be drawn: {}", e.message))?;
    let mut image = craft_image_codecs::Image::from_u8(width_px, height_px, craft_image_codecs::ChannelLayout::Rgba, pixmap.data().to_vec())
        .map_err(|e| format!("the diagram picture could not be built: {e}"))?;
    // Keep the source and pixel fingerprint in the PNG's text metadata so exporting Markdown
    // can restore the diagram fence, even after the document was edited (the picture bytes
    // travel with the document). The fingerprint rejects unrelated PNGs that happen to carry
    // the source key.
    let fingerprint = pixel_fingerprint(width_px, height_px, pixmap.data());
    image.meta.text.push((MERMAID_PNG_KEY.to_string(), source.to_string()));
    image.meta.text.push((MERMAID_PIXELS_KEY.to_string(), fingerprint));
    let png = craft_image_codecs::encode(&image, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default())
        .map_err(|e| format!("the diagram picture could not be encoded: {e}"))?;
    let (width_pt, height_pt) = picture_size(w, h)?;
    Ok(Rendered { png, width_pt, height_pt })
}

/// Source of a generated diagram picture, if `bytes` is a PNG carrying valid Mermaid source
/// metadata and a matching pixel fingerprint. Other pictures, even those with a forged or stray
/// `wordcraft:mermaid` text key, return `None` and stay ordinary pictures on export.
pub fn source_from_png(bytes: &[u8]) -> Option<String> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let keyword = MERMAID_PNG_KEY.as_bytes();
    if !bytes.windows(keyword.len()).any(|window| window == keyword) {
        return None;
    }
    let image = craft_image_codecs::decode(bytes).ok()?;
    if image.layout() != craft_image_codecs::ChannelLayout::Rgba {
        return None;
    }
    let pixels = image.as_u8()?;
    let expected = pixel_fingerprint(image.width(), image.height(), pixels);
    let text = image.meta.text;
    let source = text.iter().find(|(key, _)| key == MERMAID_PNG_KEY)?.1.clone();
    let stored = &text.iter().find(|(key, _)| key == MERMAID_PIXELS_KEY)?.1;
    if *stored != expected || !valid_diagram_source(&source) {
        return None;
    }
    Some(source)
}

/// Whether `source` is a Mermaid diagram our renderer accepts, within the same bounds import
/// uses. Used to validate metadata read back from a picture. The parser is wrapped in the same
/// panic guard as rendering, so malformed metadata leaves the picture as an ordinary image.
fn valid_diagram_source(source: &str) -> bool {
    if source.len() > MAX_SOURCE_BYTES || source.trim().is_empty() {
        return false;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| mermaid_svg::parse(source).is_ok_and(|diagram| preflight_diagram(&diagram).is_ok())))
        .unwrap_or_default()
}

/// Stable 64-bit FNV-1a fingerprint of an RGBA picture's dimensions and pixels.
fn pixel_fingerprint(width: u32, height: u32, pixels: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in width.to_le_bytes().into_iter().chain(height.to_le_bytes()).chain(pixels.iter().copied()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Reject diagrams whose syntax parses to an unreasonable amount of drawing work before the SVG
/// renderer builds it. Packet fields are bounded by rows and cells, not just by source bytes.
fn preflight_diagram(diagram: &mermaid_svg::Diagram) -> Result<(), String> {
    let mermaid_svg::Diagram::Packet(packet) = diagram else { return Ok(()) };
    if packet.fields.len() > MAX_PACKET_FIELDS {
        return Err(format!("the packet diagram has {} fields, over the {MAX_PACKET_FIELDS} limit", packet.fields.len()));
    }
    let bits_per_row = packet.config.bits_per_row;
    if bits_per_row == 0 || bits_per_row > MAX_PACKET_BITS_PER_ROW {
        return Err(format!("the packet diagram asks for {bits_per_row} bits per row, over the {MAX_PACKET_BITS_PER_ROW} limit"));
    }
    let last_bit = packet.fields.iter().map(|f| f.end).max().unwrap_or(0);
    let rows = u64::from(last_bit) / u64::from(bits_per_row) + 1;
    if rows > MAX_PACKET_ROWS {
        return Err(format!("the packet diagram has {rows} rows, over the {MAX_PACKET_ROWS} limit"));
    }
    let cells = rows.saturating_mul(u64::from(bits_per_row));
    if cells > MAX_PACKET_CELLS {
        return Err(format!("the packet diagram has {cells} bit cells, over the {MAX_PACKET_CELLS} limit"));
    }
    Ok(())
}

/// Page size in points for a diagram `w` x `h` CSS pixels, scaling both axes by one factor so an
/// extreme aspect ratio is kept.
fn picture_size(w: f64, h: f64) -> Result<(f32, f32), String> {
    let raw_w = w * PX_TO_PT;
    let raw_h = h * PX_TO_PT;
    let side = raw_w.max(raw_h);
    if !raw_w.is_finite() || !raw_h.is_finite() || raw_w <= 0.0 || raw_h <= 0.0 || side <= 0.0 {
        return Err("the diagram has no usable size".into());
    }
    let scale = if side > MAX_PICTURE_SIDE_PT {
        MAX_PICTURE_SIDE_PT / side
    } else if side < MIN_PICTURE_SIDE_PT {
        MIN_PICTURE_SIDE_PT / side
    } else {
        1.0
    };
    let (width_pt, height_pt) = (raw_w * scale, raw_h * scale);
    if !width_pt.is_finite() || !height_pt.is_finite() || width_pt <= 0.0 || height_pt <= 0.0 {
        return Err("the diagram has no usable size".into());
    }
    Ok((width_pt as f32, height_pt as f32))
}

/// Pixel size and scale for a diagram `w` x `h` CSS pixels, bounded so huge diagrams cannot
/// allocate an unbounded bitmap. The cap is checked against the rounded-up pixel dimensions.
fn raster_size(w: f64, h: f64) -> Result<(u32, u32, f64), String> {
    let mut scale = RASTER_SCALE;
    let side = w.max(h);
    if side * scale > MAX_RASTER_SIDE {
        scale = MAX_RASTER_SIDE / side;
    }
    let area = w * h * scale * scale;
    if area > MAX_RASTER_PIXELS {
        scale *= (MAX_RASTER_PIXELS / area).sqrt();
    }
    for _ in 0..8 {
        let width_px = (w * scale).ceil();
        let height_px = (h * scale).ceil();
        if !width_px.is_finite() || !height_px.is_finite() || width_px < 1.0 || height_px < 1.0 {
            return Err("the diagram is too small to draw".into());
        }
        if width_px > f64::from(u32::MAX) || height_px > f64::from(u32::MAX) {
            return Err("the diagram is too large to draw".into());
        }
        let pixels = width_px * height_px;
        if pixels <= MAX_RASTER_PIXELS {
            return Ok((width_px as u32, height_px as u32, scale));
        }
        scale *= (MAX_RASTER_PIXELS / pixels).sqrt().min(0.999);
    }
    Err("the diagram is too large to draw".into())
}

/// Alternative text for the inserted picture: names it a Mermaid diagram and quotes the source's
/// first line (its diagram kind and title).
pub fn alt_text(source: &str) -> String {
    let first = source.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("%%")).unwrap_or("diagram");
    let first: String = first.chars().take(80).collect();
    wordcraft_doc::para::cap_alt(&format!("Mermaid diagram: {first}"))
}

fn usvg_options() -> usvg::Options<'static> {
    usvg::Options { font_family: "Source Sans 3".into(), fontdb: bundled_fonts(), ..Default::default() }
}

/// Font database holding WordCraft's bundled fonts, shared by all diagram renders. Maps the CSS
/// generic families to bundled faces so SVG text in any diagram resolves deterministically,
/// including on WebAssembly where there are no system fonts.
fn bundled_fonts() -> Arc<fontdb::Database> {
    static FONTS: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    Arc::clone(FONTS.get_or_init(|| {
        let mut db = fontdb::Database::new();
        for bytes in wordcraft_fonts::bundled() {
            db.load_font_data((*bytes).to_vec());
        }
        db.set_sans_serif_family("Source Sans 3");
        db.set_serif_family("Source Serif 4");
        db.set_monospace_family("JetBrains Mono");
        db.set_cursive_family("Source Sans 3");
        db.set_fantasy_family("Source Sans 3");
        Arc::new(db)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_size_keeps_extreme_aspect_ratio() {
        let (width, height) = picture_size(5_000.0, 100.0).unwrap();
        assert!(width <= MAX_PICTURE_SIDE_PT as f32 + 0.01, "{width}");
        assert!((width / height - 50.0).abs() < 0.01, "{width}x{height}");
        let (width, height) = picture_size(0.01, 0.01).unwrap();
        assert!(width >= MIN_PICTURE_SIDE_PT as f32 - 0.01 && height >= MIN_PICTURE_SIDE_PT as f32 - 0.01, "{width}x{height}");
        assert!((width / height - 1.0).abs() < 0.01, "{width}x{height}");
        assert!(picture_size(0.0, 10.0).is_err() && picture_size(f64::NAN, 10.0).is_err());
    }

    #[test]
    fn raster_size_caps_rounded_pixel_area() {
        for (w, h) in [(1_400.0, 1_400.0), (999.7, 3_999.1), (3.3, 3.3), (5_000.0, 100.0), (1_414.213, 1_414.213)] {
            let (width_px, height_px, scale) = raster_size(w, h).unwrap();
            assert!(u64::from(width_px) * u64::from(height_px) <= MAX_RASTER_PIXELS as u64, "{w}x{h}: {width_px}x{height_px}");
            assert!(width_px <= MAX_RASTER_SIDE as u32 && height_px <= MAX_RASTER_SIDE as u32, "{w}x{h}");
            assert!(scale > 0.0 && scale.is_finite(), "{w}x{h}: {scale}");
        }
    }

    #[test]
    fn packet_preflight_rejects_unbounded_field_ranges() {
        let diagram = mermaid_svg::parse("packet-beta\n    0-100000000: \"x\"\n").unwrap();
        let error = preflight_diagram(&diagram).unwrap_err();
        assert!(error.contains("rows"), "{error}");
        let normal = mermaid_svg::parse("packet-beta\n    0-15: \"Source Port\"\n    16-31: \"Destination Port\"\n").unwrap();
        assert!(preflight_diagram(&normal).is_ok());
    }

    #[test]
    fn source_from_png_ignores_metadata_that_panics_the_parser() {
        let mut image = craft_image_codecs::Image::from_u8(1, 1, craft_image_codecs::ChannelLayout::Rgba, vec![255; 4]).unwrap();
        let fingerprint = pixel_fingerprint(1, 1, image.as_u8().unwrap());
        image.meta.text.push((MERMAID_PNG_KEY.into(), "architecture-beta\n  group x] [\n".into()));
        image.meta.text.push((MERMAID_PIXELS_KEY.into(), fingerprint));
        let png = craft_image_codecs::encode(&image, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap();
        assert!(source_from_png(&png).is_none());
    }
}
