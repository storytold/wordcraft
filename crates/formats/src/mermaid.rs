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
    // Keep the source in the PNG's text metadata so exporting Markdown can restore the diagram
    // fence, even after the document was edited (the picture bytes travel with the document).
    image.meta.text.push((MERMAID_PNG_KEY.to_string(), source.to_string()));
    let png = craft_image_codecs::encode(&image, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default())
        .map_err(|e| format!("the diagram picture could not be encoded: {e}"))?;
    let width_pt = (w * PX_TO_PT).clamp(1.0, 2_000.0) as f32;
    let height_pt = (h * PX_TO_PT).clamp(1.0, 2_000.0) as f32;
    Ok(Rendered { png, width_pt, height_pt })
}

/// Pixel size and scale for a diagram `w` x `h` CSS pixels, bounded so huge diagrams cannot
/// allocate an unbounded bitmap.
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
    let width_px = (w * scale).ceil();
    let height_px = (h * scale).ceil();
    if !width_px.is_finite() || !height_px.is_finite() || width_px < 1.0 || height_px < 1.0 {
        return Err("the diagram is too small to draw".into());
    }
    if width_px > f64::from(u32::MAX) || height_px > f64::from(u32::MAX) {
        return Err("the diagram is too large to draw".into());
    }
    Ok((width_px as u32, height_px as u32, scale))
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
