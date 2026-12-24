//! Decoding a raster picture straight to a smaller size, holding about the output and one band of
//! the source at a time, never the whole decoded picture: how a picture too large to decode is
//! brought down to one that can be.
//!
//! **Bound for craft-libs `image-codecs`** (as its `reduce` module). This folder depends only on
//! `craft-image-codecs`, `craft-jpeg` and `std`, takes and returns their types, and keeps its
//! tests to them; WordCraft's policy (what size to ask for, what to do when there is no route)
//! lives in [`super::decode_shrunk`]. It is kept the same as the craft-libs copy but for
//! stand-ins for what that rev of image-codecs lacks: [`jpeg`]'s scan check and sample fix-up, and
//! the TIFF group's cap, the JPEG group's size and what keeps unused metadata in bounds in
//! [`bands`].
//!
//! Routes, cheapest first:
//! - PNG that isn't interlaced: [`craft_image_codecs::decode_png_rows`].
//! - JPEG that is sequential, 8-bit and upright: [`craft_image_codecs::JpegBands`].
//! - TIFF with no extra samples: [`craft_image_codecs::TiffBands`].
//! - Any other JPEG (progressive, turned by its EXIF orientation): [`craft_jpeg::decode_reduced`]
//!   at 1/2, 1/4 or 1/8, which holds the file's coefficients, then averaged to the exact size.
//!
//! Every band goes through [`craft_image_codecs::convert_samples`] to 8-bit RGBA and into an
//! area average ([`bands::BoxAccumulator`]); transparency is averaged premultiplied, so edges
//! don't take the colour of transparent pixels.

use craft_image_codecs::{CodecError, DecodeOptions, Format, Image, Limits, detect};

mod bands;
mod jpeg;
#[cfg(test)]
mod tests;

/// How [`decode_reduced`] read the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Route {
    /// A band of rows at a time from the format's own banded decoder.
    Banded,
    /// A JPEG decoded at `1 / 2^shrink` of its size from its coefficients, then averaged.
    JpegReduced { shrink: u8 },
}

/// A picture [`decode_reduced`] made.
#[derive(Debug)]
#[non_exhaustive]
pub struct Reduced {
    /// Upright, 8 bits a sample: grey or RGB as the source is, with alpha when it has one; the
    /// source's ICC profile when it was grey or RGB, its PNG colour description, and the
    /// decoder's warnings (a cut file's missing rows come out transparent, or black).
    pub image: Image,
    /// How it was read.
    pub route: Route,
}

/// `bytes` decoded straight to `width` × `height` (upright pixels; each side at most the
/// source's), without the whole decoded picture ever being held.
///
/// `opts.limits` checks the source as the whole-picture decoder would (its sides, pixels and
/// plausibility), and its `max_alloc` bounds what this holds at once: the output, the decoder's
/// band and the conversion of that band, or a JPEG's coefficients on the [`Route::JpegReduced`]
/// route, the ICC profile, and a PNG's text while it is read. A JPEG's or TIFF's other metadata
/// is copied as the file is opened and let go before the rest is held.
/// `opts.keep_orientation` keeps the pixels as stored.
///
/// `Ok(None)`: the picture has no such route (another format, an interlaced PNG, a TIFF with
/// extra samples, a JPEG that can't be reduced by at least half): decode it whole, if it fits.
///
/// # Errors
///
/// The decoders' errors for damaged data, and [`CodecError::LimitExceeded`] when what the route
/// holds at once would pass `opts.limits.max_alloc`, or the output passes `opts.limits`.
pub fn decode_reduced(bytes: &[u8], width: u32, height: u32, opts: &DecodeOptions) -> Result<Option<Reduced>, CodecError> {
    if width == 0 || height == 0 {
        return Err(CodecError::InvalidImage("a reduced picture needs at least one pixel a side".into()));
    }
    let reduced = match detect(bytes) {
        Some(Format::Png) => bands::png(bytes, (width, height), opts)?.map(|image| (image, Route::Banded)),
        Some(Format::Jpeg) => match bands::jpeg(bytes, (width, height), opts)? {
            Some(image) => Some((image, Route::Banded)),
            None => jpeg::reduced(bytes, (width, height), opts)?.map(|(image, shrink)| (image, Route::JpegReduced { shrink })),
        },
        Some(Format::Tiff) => bands::tiff(bytes, (width, height), opts)?.map(|image| (image, Route::Banded)),
        _ => None,
    };
    if let Some((image, _)) = &reduced {
        // Turned upright, a picture whose stored size passed the limits may not.
        opts.limits.check(image.width(), image.height(), image.layout(), image.sample_type())?;
    }
    Ok(reduced.map(|(image, route)| Reduced { image, route }))
}

/// The limits a banded decoder is opened with: the caller's for the source's size, with room
/// for the decoded size it checks up front (nothing that size is allocated here; what is held is
/// checked against the caller's `max_alloc` separately).
fn source_limits(limits: &Limits) -> Limits {
    let room = Limits::banded().max_alloc.max(limits.max_alloc);
    Limits { max_alloc: room, ..*limits }
}

/// The stored size of a `width` × `height` upright target for orientation `o` (5–8 swap sides).
fn stored(target: (u32, u32), o: u16) -> (u32, u32) {
    if (5..=8).contains(&o) { (target.1, target.0) } else { target }
}

/// Refuses holding `bytes` more at once than `limits.max_alloc`.
fn charge(bytes: u64, limits: &Limits, what: &str) -> Result<(), CodecError> {
    if bytes > limits.max_alloc {
        return Err(CodecError::LimitExceeded(format!("{what} needs {bytes} bytes at once, more than {}", limits.max_alloc)));
    }
    Ok(())
}
