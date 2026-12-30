//! Pixel-budget arithmetic shared by every crate that decodes or allocates rasters: sizes are
//! checked before anything is allocated, so a hostile header or request cannot exhaust memory.

use std::sync::atomic::{AtomicU64, Ordering};

/// Bytes a decoded picture may take as RGBA8 (what the `image` crate's default decode budget is).
/// The default of [`decode_budget`], and the least it can be set to.
pub const MAX_DECODED_BYTES: u64 = 512 * 1024 * 1024;

/// The most [`decode_budget`] can be raised to. On 64-bit targets it is what the largest picture
/// every output draws needs: a square at the PDF export's 30,000-pixel side
/// (`wordcraft_layout::MAX_PDF_PICTURE_SIDE`) at the 8 bytes a pixel an 8-bit picture peaks at
/// ([`decode_fits`]); a larger budget would let pictures show on screen that PDFs still leave out.
/// 32-bit targets (the web) keep to the 1 GiB the shared image decoders allow there, since the
/// address space holds the document and history as well.
pub const MAX_DECODE_BUDGET: u64 = if cfg!(target_pointer_width = "64") { 30_000 * 30_000 * 8 } else { 1 << 30 };

/// Bytes a picture of the document may take to decode at its peak (File › Options › Advanced ›
/// Picture memory limit): every crate that draws or edits a document's pictures checks against it.
static DECODE_BUDGET: AtomicU64 = AtomicU64::new(MAX_DECODED_BYTES);

/// Bytes one picture may take to decode at its peak: [`MAX_DECODED_BYTES`] unless the user raised
/// it ([`set_decode_budget`]).
pub fn decode_budget() -> u64 {
    DECODE_BUDGET.load(Ordering::Relaxed)
}

/// Sets [`decode_budget`] for the whole process, kept within [`MAX_DECODED_BYTES`] and
/// [`MAX_DECODE_BUDGET`]; returns the value set. A higher budget lets larger pictures show, and a
/// document with a hostile picture take that much more memory.
pub fn set_decode_budget(bytes: u64) -> u64 {
    let bytes = bytes.clamp(MAX_DECODED_BYTES, MAX_DECODE_BUDGET);
    DECODE_BUDGET.store(bytes, Ordering::Relaxed);
    bytes
}

/// The side of the largest square 8-bit picture whose decode fits `budget` bytes ([`decode_fits`]):
/// the size the setting shows beside its memory.
pub fn budget_square_side(budget: u64) -> u32 {
    let side = (budget / 8).isqrt();
    u32::try_from(side).unwrap_or(u32::MAX)
}

/// The pixel size a `w` × `h` picture is brought down to so that it shows: its decode fits
/// `budget` bytes ([`decode_fits`]) and no side is past `max_side`. Both sides shrink by one ratio,
/// as closely as whole pixels allow; a picture that already shows keeps its size.
pub fn fit_within(w: u32, h: u32, budget: u64, max_side: u32) -> (u32, u32) {
    let (w, h, max_side) = (w.max(1), h.max(1), max_side.max(1));
    let longest = w.max(h);
    let (w, h) = if longest > max_side { (scaled(w, max_side, longest), scaled(h, max_side, longest)) } else { (w, h) };
    fit_pixels(w, h, budget / 8)
}

/// `n × num / den`, rounded down, at least 1.
fn scaled(n: u32, num: u32, den: u32) -> u32 {
    let v = u64::from(n) * u64::from(num) / u64::from(den.max(1));
    u32::try_from(v).unwrap_or(u32::MAX).max(1)
}

/// `w` × `h` with each side multiplied by `ratio` (0 to 1), rounded, each side at least 1 and at
/// most its own.
pub fn reduced_size(w: u32, h: u32, ratio: f64) -> (u32, u32) {
    let ratio = if ratio.is_finite() { ratio.clamp(0.0, 1.0) } else { 1.0 };
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "A rounded value within 0..=side, which a u32 holds.")]
    let side = |n: u32| ((f64::from(n) * ratio).round() as u32).clamp(1, n.max(1));
    (side(w), side(h))
}

/// Pixels an inch on the page of a picture of `pixels` shown at `shown` points, `visible` of each
/// side in its frame (the width and height of its crop window, as drawing takes them: below 1 for
/// a crop, above for a picture cropped outward): the lower of its two sides'. None when it isn't
/// shown at a size.
pub fn shown_ppi(pixels: (u32, u32), shown: (f32, f32), visible: (f64, f64)) -> Option<f64> {
    let along = |px: u32, pt: f32, share: f64| {
        let inches = f64::from(pt) / 72.0;
        let visible = f64::from(px) * share;
        (inches > 0.0 && visible > 0.0).then_some(visible / inches)
    };
    let ppi = along(pixels.0, shown.0, visible.0)?.min(along(pixels.1, shown.1, visible.1)?);
    ppi.is_finite().then_some(ppi)
}

/// The per-side ratio (at most 1) that brings a picture down to `ppi` pixels an inch on the page
/// ([`shown_ppi`]): the side with fewer pixels an inch decides, so neither falls below `ppi`. 1
/// when it is already at or below `ppi`, or isn't shown at a size.
pub fn ratio_for_ppi(pixels: (u32, u32), shown: (f32, f32), visible: (f64, f64), ppi: f32) -> f64 {
    shown_ppi(pixels, shown, visible).map_or(1.0, |now| (f64::from(ppi) / now).min(1.0))
}

/// Most pixels one page raster may hold (400 MB of RGBA8); larger requests are scaled down.
pub const MAX_RASTER_PIXELS: u64 = 100_000_000;

/// Bytes of a `w`×`h` RGBA8 raster, None on overflow.
pub fn rgba_bytes(w: u32, h: u32) -> Option<u64> {
    u64::from(w).checked_mul(u64::from(h))?.checked_mul(4)
}

/// Whether a `w`×`h` RGBA8 raster fits `budget` bytes.
pub fn rgba_fits(w: u32, h: u32, budget: u64) -> bool {
    w > 0 && h > 0 && rgba_bytes(w, h).is_some_and(|b| b <= budget)
}

/// Whether decoding a `w`×`h` picture fits `budget` bytes at its peak: the decoder's buffer and
/// the RGBA conversion (or its premultiplied copy) are alive together, so two RGBA buffers. For a
/// decoder whose buffer isn't four bytes a pixel, see [`decode_peak_fits`].
pub fn decode_fits(w: u32, h: u32, budget: u64) -> bool {
    decode_peak_fits(w, h, 4, budget)
}

/// [`decode_fits`] for a decoder that hands back `native` bytes a pixel (8 for 16-bit RGBA, 16 for
/// float RGBA): its buffer lives alongside the RGBA8 conversion, then the conversion alongside its
/// premultiplied copy, so the peak is the larger of `native + 4` and `8` bytes a pixel.
pub fn decode_peak_fits(w: u32, h: u32, native: u64, budget: u64) -> bool {
    let per_pixel = native.saturating_add(4).max(8);
    w > 0 && h > 0 && u64::from(w).checked_mul(u64::from(h)).and_then(|p| p.checked_mul(per_pixel)).is_some_and(|b| b <= budget)
}

/// `w`×`h` shrunk (aspect kept, each side at least 1) until it holds at most `max_pixels`.
pub fn fit_pixels(w: u32, h: u32, max_pixels: u64) -> (u32, u32) {
    let (w, h) = (w.max(1), h.max(1));
    let max_pixels = max_pixels.max(1);
    let area = u64::from(w) * u64::from(h);
    if area <= max_pixels {
        return (w, h);
    }
    #[expect(clippy::cast_precision_loss, reason = "Floating point only approximates the scale; the integer clamps below enforce every bound.")]
    let scale = (max_pixels as f64 / area as f64).sqrt();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "The scale is finite and within 0..=1; truncation floors a positive dimension before clamping."
    )]
    let new_height = ((f64::from(h) * scale) as u64).clamp(1, u64::from(h));
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "The scale is finite and within 0..=1; truncation floors a positive dimension before clamping."
    )]
    let new_width = ((f64::from(w) * scale) as u64).clamp(1, u64::from(w)).min(max_pixels / new_height).max(1);
    let new_height = new_height.min(max_pixels / new_width).max(1);
    #[expect(clippy::cast_possible_truncation, reason = "Both dimensions are clamped to their original u32 values above.")]
    (new_width as u32, new_height as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_budget_boundary() {
        assert_eq!(rgba_bytes(16, 8), Some(512));
        assert!(rgba_fits(16, 8, 512));
        assert!(!rgba_fits(16, 8, 511));
        assert!(!rgba_fits(0, 8, 512), "empty is not a picture");
        assert!(decode_fits(16, 8, 1024));
        assert!(!decode_fits(16, 8, 1023), "decode + conversion hold two buffers");
        assert!(!decode_fits(0, 8, u64::MAX));
    }

    /// A 16-bit RGBA decode (8 bytes a pixel) lives alongside its 4-byte RGBA8 conversion: 12 bytes
    /// a pixel at the peak, not the 8 two RGBA8 buffers take.
    #[test]
    fn wide_decoder_buffers_are_charged_at_their_size() {
        assert!(decode_peak_fits(16, 8, 4, 1024), "RGBA8: two RGBA8 buffers");
        assert!(decode_peak_fits(16, 8, 1, 1024), "grey: the premultiplied copy is the peak");
        assert!(!decode_peak_fits(16, 8, 8, 1024), "RGBA16 needs 1536 bytes");
        assert!(decode_peak_fits(16, 8, 8, 1536));
        assert!(!decode_peak_fits(16, 8, 16, 2559), "RGBA32F: 20 bytes a pixel");
        assert!(!decode_peak_fits(u32::MAX, u32::MAX, u64::MAX, u64::MAX), "overflow is refused");
    }

    /// The size shown beside the setting is one whose decode fits it, and one pixel more a side
    /// does not.
    #[test]
    fn the_square_side_of_a_budget_is_the_largest_that_fits() {
        for budget in [MAX_DECODED_BYTES, MAX_DECODED_BYTES * 3 + 7, MAX_DECODE_BUDGET] {
            let side = budget_square_side(budget);
            assert!(decode_fits(side, side, budget) && !decode_fits(side + 1, side + 1, budget), "{budget}: {side}");
        }
    }

    /// The size a picture is brought down to shows (within the budget and the side limit), keeps
    /// its shape, and is not needlessly small; one that shows keeps its size.
    #[test]
    fn a_picture_fitted_within_a_budget_shows_and_keeps_its_shape() {
        for (w, h, side) in [(40_000, 30_000, 30_000), (9_000, 9_000, 30_000), (60_000, 500, 30_000), (12_000, 8_000, 5_000)] {
            let (fw, fh) = fit_within(w, h, MAX_DECODED_BYTES, side);
            assert!(decode_fits(fw, fh, MAX_DECODED_BYTES) && fw.max(fh) <= side, "{w} × {h} → {fw} × {fh}");
            let (aspect, fitted) = (f64::from(w) / f64::from(h), f64::from(fw) / f64::from(fh));
            assert!((fitted / aspect - 1.0).abs() < 0.01, "{w} × {h} → {fw} × {fh}");
            let grown = reduced_size(w, h, (f64::from(fw) + 2.0) / f64::from(w));
            assert!(!decode_fits(grown.0, grown.1, MAX_DECODED_BYTES) || grown.0.max(grown.1) > side, "{w} × {h} → {fw} × {fh}: not the largest");
        }
        assert_eq!(fit_within(800, 600, MAX_DECODED_BYTES, 30_000), (800, 600));
    }

    /// A picture with more pixels an inch than asked comes down to it on the side with fewer, a
    /// crop counting what it hides; one with fewer stays as it is.
    #[test]
    fn the_ratio_for_a_resolution_counts_the_size_shown_and_the_crop() {
        // 4400 pixels across 2 inches: 2200 ppi, ten times 220.
        let r = ratio_for_ppi((4400, 4400), (144.0, 144.0), (1.0, 1.0), 220.0);
        assert!((r - 0.1).abs() < 1e-6, "{r}");
        let cropped = ratio_for_ppi((4400, 4400), (144.0, 144.0), (0.5, 1.0), 220.0);
        assert!(cropped > r, "half the width shown across the same inches holds fewer pixels an inch: {cropped}");
        let stretched = ratio_for_ppi((4400, 4400), (144.0, 288.0), (1.0, 1.0), 220.0);
        assert!(stretched > r, "the taller side has fewer pixels an inch and decides: {stretched}");
        assert!((ratio_for_ppi((400, 300), (288.0, 216.0), (1.0, 1.0), 220.0) - 1.0).abs() < f64::EPSILON, "below 220 ppi already");
        assert!((ratio_for_ppi((400, 300), (0.0, 0.0), (1.0, 1.0), 220.0) - 1.0).abs() < f64::EPSILON, "no size shown");
    }

    #[test]
    fn fit_pixels_keeps_normal_sizes_and_shrinks_huge_ones() {
        assert_eq!(fit_pixels(612, 792, MAX_RASTER_PIXELS), (612, 792));
        let (w, h) = fit_pixels(16_000, 16_000, 1_000_000);
        assert!(u64::from(w) * u64::from(h) <= 1_000_000 && w >= 900, "{w}x{h}");
        let (w, h) = fit_pixels(16_000, 1, 100);
        assert!(u64::from(w) * u64::from(h) <= 100 && h == 1, "{w}x{h}");
        assert_eq!(fit_pixels(0, 5, 10).0, 1);
    }
}
