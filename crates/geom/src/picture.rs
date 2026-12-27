//! Decoding a picture within a memory budget. Every crate that decodes a document's or the
//! clipboard's pictures goes through [`probe`] (or [`probe_dib`]): the header gives the format and
//! size, and the decode is refused before anything is allocated when its peak would pass the
//! budget. The peak counts what a decoder holds beside its output (a progressive JPEG's
//! coefficients, #3644), and a picture whose decoder can't be held to a budget is not decoded at
//! all (a TIFF with JPEG strips, #3645).

use std::borrow::Cow;

use craft_image_codecs::{
    ChannelLayout, CodecError, DecodeOptions, EncodeOptions, Format as CodecFormat, Image as CodecImage, Limits as CodecLimits, RasterColorType,
    SampleType, bmp_probe, convert_samples, decode_as_with, detect, encode as codec_encode, inspect_raster, jpeg_worst_case_coefficients, png_probe,
    probe_size, webp_probe,
};
use image::{DynamicImage, ImageBuffer, ImageFormat};

/// Why a picture isn't decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not a raster picture WordCraft decodes (a metafile, SVG or other bytes).
    NotAPicture,
    /// A kind of picture that is never decoded, because its decoder can't be held to a budget.
    Unsupported(&'static str),
    /// Decoding would exceed the memory budget or size arithmetic overflowed.
    TooLarge { width: u32, height: u32 },
    /// The header or data is damaged, or the decoder rejects the input.
    Broken(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotAPicture => f.write_str("not a supported picture (PNG, JPEG, GIF, WebP, BMP or TIFF)"),
            Refusal::Unsupported(what) => f.write_str(what),
            Refusal::TooLarge { width, height } => write!(f, "the picture is too large ({width} × {height} pixels)"),
            Refusal::Broken(why) => write!(f, "the picture is damaged ({why})"),
        }
    }
}

impl std::error::Error for Refusal {}

fn broken(e: impl std::fmt::Display) -> Refusal {
    Refusal::Broken(e.to_string())
}

fn to_codec_format(format: ImageFormat) -> Option<CodecFormat> {
    match format {
        ImageFormat::Png => Some(CodecFormat::Png),
        ImageFormat::Jpeg => Some(CodecFormat::Jpeg),
        ImageFormat::Gif => Some(CodecFormat::Gif),
        ImageFormat::WebP => Some(CodecFormat::WebP),
        ImageFormat::Bmp => Some(CodecFormat::Bmp),
        ImageFormat::Tiff => Some(CodecFormat::Tiff),
        _ => None,
    }
}

fn from_codec_format(format: CodecFormat) -> Option<ImageFormat> {
    match format {
        CodecFormat::Png => Some(ImageFormat::Png),
        CodecFormat::Jpeg => Some(ImageFormat::Jpeg),
        CodecFormat::Gif => Some(ImageFormat::Gif),
        CodecFormat::WebP => Some(ImageFormat::WebP),
        CodecFormat::Bmp => Some(ImageFormat::Bmp),
        CodecFormat::Tiff => Some(ImageFormat::Tiff),
        _ => None,
    }
}

fn codec_limits(max_width: Option<u32>, max_height: Option<u32>, max_bytes: u64) -> CodecLimits {
    let mut limits = CodecLimits::default();
    if let Some(w) = max_width {
        limits.max_width = w;
    }
    if let Some(h) = max_height {
        limits.max_height = h;
    }
    if let (Some(w), Some(h)) = (max_width, max_height) {
        limits.max_pixels = u64::from(w).saturating_mul(u64::from(h));
    }
    limits.max_alloc = max_bytes;
    limits
}

fn dynamic_to_codec(img: &DynamicImage) -> Result<CodecImage, String> {
    let (w, h) = (img.width(), img.height());
    match img {
        DynamicImage::ImageLuma8(b) => CodecImage::from_u8(w, h, ChannelLayout::Gray, b.as_raw().clone()),
        DynamicImage::ImageLumaA8(b) => CodecImage::from_u8(w, h, ChannelLayout::GrayA, b.as_raw().clone()),
        DynamicImage::ImageRgb8(b) => CodecImage::from_u8(w, h, ChannelLayout::Rgb, b.as_raw().clone()),
        DynamicImage::ImageRgba8(b) => CodecImage::from_u8(w, h, ChannelLayout::Rgba, b.as_raw().clone()),
        DynamicImage::ImageLuma16(b) => CodecImage::from_u16(w, h, ChannelLayout::Gray, b.as_raw()),
        DynamicImage::ImageLumaA16(b) => CodecImage::from_u16(w, h, ChannelLayout::GrayA, b.as_raw()),
        DynamicImage::ImageRgb16(b) => CodecImage::from_u16(w, h, ChannelLayout::Rgb, b.as_raw()),
        DynamicImage::ImageRgba16(b) => CodecImage::from_u16(w, h, ChannelLayout::Rgba, b.as_raw()),
        _ => CodecImage::from_u8(w, h, ChannelLayout::Rgba, img.to_rgba8().into_raw()),
    }
    .map_err(|e| e.to_string())
}

const CMYK_BAND_PIXELS: usize = 16_384;

/// Bytes converting a decoded CMYK8 picture to RGBA8 holds beyond what the decoder kept.
fn cmyk_conversion_bytes(width: u32, height: u32) -> Option<u64> {
    let pixels = u64::from(width) * u64::from(height);
    // Native CMYK8 + final RGBA8, plus the band converter's normalized CMYK and RGBA floats
    // and temporary RGBA8 output. The decoder's own scratch has already been released.
    let band = pixels.min(CMYK_BAND_PIXELS as u64);
    pixels.checked_mul(8)?.checked_add(band * 36)
}

/// Bytes a CMYK JPEG holds at its peak while converting: what the decoder keeps (`held`) beside
/// the conversion (see [`cmyk_conversion_bytes`]). None on overflow.
fn cmyk_peak_bytes(width: u32, height: u32, held: u64) -> Option<u64> {
    cmyk_conversion_bytes(width, height)?.checked_add(held)
}

fn cmyk_jpeg_to_rgba(img: CodecImage, budget: u64, held: u64) -> Result<DynamicImage, Refusal> {
    let (width, height) = (img.width(), img.height());
    let too_large = || Refusal::TooLarge { width, height };
    if !cmyk_peak_bytes(width, height, held).is_some_and(|bytes| bytes <= budget) {
        return Err(too_large());
    }
    let pixels = u64::from(width) * u64::from(height);
    let len = pixels.checked_mul(4).and_then(|bytes| usize::try_from(bytes).ok()).ok_or_else(too_large)?;
    let data = img.data();
    if data.len() != len {
        return Err(Refusal::Broken("decoded image buffer size mismatch".into()));
    }

    let mut rgba = Vec::new();
    rgba.try_reserve_exact(len).map_err(|_| too_large())?;
    for band in data.chunks(CMYK_BAND_PIXELS * 4) {
        let pixels = (band.len() / 4) as u32;
        let converted =
            convert_samples(band, pixels, 1, (ChannelLayout::Cmyk, SampleType::U8), (ChannelLayout::Rgba, SampleType::U8)).map_err(broken)?;
        rgba.extend_from_slice(&converted);
    }
    ImageBuffer::from_raw(width, height, rgba)
        .map(DynamicImage::ImageRgba8)
        .ok_or_else(|| Refusal::Broken("decoded image buffer size mismatch".into()))
}

fn codec_to_dynamic(img: CodecImage, format: CodecFormat, budget: u64, held: u64) -> Result<DynamicImage, Refusal> {
    let (w, h) = (img.width(), img.height());
    let layout = img.layout();
    let st = img.sample_type();
    if st == SampleType::U8 {
        // The JPEG decoder normalizes both CMYK and YCCK to the same CMYK ink layout.
        if format == CodecFormat::Jpeg && layout == ChannelLayout::Cmyk {
            return cmyk_jpeg_to_rgba(img, budget, held);
        }
        let raw = img.into_data();
        return match layout {
            ChannelLayout::Gray => ImageBuffer::from_raw(w, h, raw).map(DynamicImage::ImageLuma8),
            ChannelLayout::GrayA => ImageBuffer::from_raw(w, h, raw).map(DynamicImage::ImageLumaA8),
            ChannelLayout::Rgb => ImageBuffer::from_raw(w, h, raw).map(DynamicImage::ImageRgb8),
            ChannelLayout::Rgba => ImageBuffer::from_raw(w, h, raw).map(DynamicImage::ImageRgba8),
            _ => None,
        }
        .ok_or_else(|| Refusal::Broken("decoded image buffer size mismatch".into()));
    }
    let rgba8 = img.to_rgba8();
    ImageBuffer::from_raw(w, h, rgba8).map(DynamicImage::ImageRgba8).ok_or_else(|| Refusal::Broken("decoded image buffer size mismatch".into()))
}

/// Encode `img` as PNG via `craft-image-codecs`.
pub fn encode_png(img: &DynamicImage) -> Result<Vec<u8>, String> {
    encode_format(img, ImageFormat::Png)
}

/// Encode `img` in `format` via `craft-image-codecs`.
pub fn encode_format(img: &DynamicImage, format: ImageFormat) -> Result<Vec<u8>, String> {
    let codec_img = dynamic_to_codec(img)?;
    let codec_fmt = to_codec_format(format).ok_or_else(|| format!("unsupported format: {format:?}"))?;
    codec_encode(&codec_img, codec_fmt, &EncodeOptions::default()).map_err(|e| e.to_string())
}

/// Decode a raster image from memory using `craft-image-codecs` with default limits, which also bound a CMYK JPEG's conversion to RGBA.
pub fn decode_memory(bytes: &[u8]) -> Result<DynamicImage, Refusal> {
    let codec_fmt = detect(bytes).ok_or(Refusal::NotAPicture)?;
    let limits = CodecLimits::default();
    let budget = limits.max_alloc;
    let img = decode_as_with(codec_fmt, bytes, &DecodeOptions { limits, keep_orientation: true }).map_err(broken)?;
    let held = if codec_fmt == CodecFormat::Jpeg { jpeg_worst_case_coefficients(bytes) } else { 0 };
    codec_to_dynamic(img, codec_fmt, budget, held)
}

/// Encode tightly-packed RGB8 pixels as JPEG at `quality` (1..=100) via `craft-image-codecs`.
pub fn encode_jpeg(rgb: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>, String> {
    let codec_img = CodecImage::from_u8(width, height, ChannelLayout::Rgb, rgb.to_vec()).map_err(|e| e.to_string())?;
    let opts = EncodeOptions { jpeg_quality: quality.clamp(1, 100), ..EncodeOptions::default() };
    codec_encode(&codec_img, CodecFormat::Jpeg, &opts).map_err(|e| e.to_string())
}

/// Read `(width, height)` from a raster image header without decoding pixels.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let format = detect(bytes)?;
    match format {
        CodecFormat::Png => png_probe::pixel_model(bytes).ok().map(|m| (m.width, m.height)),
        CodecFormat::Jpeg | CodecFormat::Tiff | CodecFormat::Gif | CodecFormat::Bmp => {
            inspect_raster(bytes).ok().flatten().map(|i| (i.width, i.height))
        }
        CodecFormat::WebP => probe_size(bytes).ok(),
        _ => None,
    }
}

/// Guess the raster [`ImageFormat`] from magic bytes.
pub fn guess_format(bytes: &[u8]) -> Option<ImageFormat> {
    detect(bytes).and_then(from_codec_format)
}

/// Whether a raster picture's header indicates an alpha channel.
pub fn header_has_alpha(bytes: &[u8]) -> bool {
    probe(bytes).is_ok_and(|p| p.has_alpha())
}

/// What a picture's header says: its format, its size and the memory decoding it takes. Reading
/// it allocates no pixels.
#[derive(Clone, Debug)]
pub struct Probe<'a> {
    bytes: Cow<'a, [u8]>,
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    peak: u64,
    /// What the decoder keeps while it decodes (see [`peak_bytes`]).
    held: u64,
    alpha: bool,
}

/// The peak of a picture no budget fits, not even `u64::MAX` (see [`Probe::fits`]).
const REFUSED_PEAK: u64 = u64::MAX;

/// TIFF compressions decoded within the caller's limits: none, CCITT Group 4, LZW, Deflate (both
/// codes) and `PackBits`. The `tiff` crate decodes a JPEG strip (7) with a decoder of its own and
/// default limits, whatever size the TIFF declares, so such a TIFF is not decoded (#3645).
const TIFF_COMPRESSIONS: [u16; 6] = [1, 4, 5, 8, 32946, 32773];

/// Read a picture's header: PNG, JPEG, GIF, WebP, BMP or TIFF.
///
/// # Errors
///
/// Returns `Refusal::NotAPicture` for an unsupported format, `Refusal::Unsupported` for a TIFF
/// whose compression cannot be read or budgeted (including truncation that prevents reading
/// its compression metadata), `Refusal::TooLarge`
/// on size arithmetic overflow, and `Refusal::Broken` for other header or inspection errors,
/// including TIFF errors after compression metadata is accepted. A CMYK JPEG whose conversion to
/// RGBA8 (with what the decoder keeps) passes [`crate::MAX_DECODED_BYTES`] is probed with a peak
/// no budget fits, so [`Probe::fits`] and [`Probe::decode`] refuse it while its size stays readable.
pub fn probe(bytes: &[u8]) -> Result<Probe<'_>, Refusal> {
    let codec_fmt = detect(bytes).ok_or(Refusal::NotAPicture)?;
    let format = from_codec_format(codec_fmt).ok_or(Refusal::NotAPicture)?;
    let held = match format {
        ImageFormat::Png | ImageFormat::Gif | ImageFormat::WebP | ImageFormat::Bmp => 0,
        ImageFormat::Jpeg => jpeg_worst_case_coefficients(bytes),
        ImageFormat::Tiff => {
            if !tiff_compression(bytes).is_some_and(|c| TIFF_COMPRESSIONS.contains(&c)) {
                return Err(Refusal::Unsupported("TIFF pictures with JPEG or an unknown compression can't be read"));
            }
            0
        }
        _ => return Err(Refusal::NotAPicture),
    };
    if format == ImageFormat::Png {
        // Measured from `IHDR` and the chunk headers: an ICC profile (`iCCP`) isn't inflated, though the
        // decoder's own header read inflates one up to its 512 MiB limit.
        let m = png_probe::pixel_model(bytes).map_err(|_| Refusal::Broken("its PNG header can't be read".into()))?;
        let (width, height, native, alpha) = (m.width, m.height, u64::from(m.bytes_per_pixel()), m.has_alpha());
        let (width, height, peak) = sized(width, height, native, 0)?;
        return Ok(Probe { bytes: Cow::Borrowed(bytes), format, width, height, peak, held: 0, alpha });
    }
    if format == ImageFormat::WebP {
        let (width, height) = probe_size(bytes).map_err(broken)?;
        let (width, height, peak) = sized(width, height, 4, 0)?;
        let alpha = webp_probe::has_alpha(bytes).unwrap_or(false);
        return Ok(Probe { bytes: Cow::Borrowed(bytes), format, width, height, peak, held: 0, alpha });
    }
    let info = inspect_raster(bytes).map_err(broken)?.ok_or_else(|| Refusal::Broken("its header can't be read".into()))?;
    let native = u64::from(info.channels.max(1)) * u64::from(info.bits_per_sample.max(8) / 8);
    let (width, height, mut peak) = sized(info.width, info.height, native, held)?;
    if format == ImageFormat::Jpeg && info.channels == 4 && info.bits_per_sample == 8 {
        // Decode refuses a conversion over the cap, so such a peak fits no budget and `fits()`
        // refuses it before decoding. The probe still succeeds: callers that read only the size
        // (inserting or changing a picture) keep the width and height.
        let cmyk = cmyk_peak_bytes(width, height, held).filter(|&b| b <= crate::MAX_DECODED_BYTES);
        peak = peak.max(cmyk.unwrap_or(REFUSED_PEAK));
    }
    let alpha = matches!(info.color_type, RasterColorType::GrayAlpha | RasterColorType::Rgba | RasterColorType::CmykAlpha)
        || info.transparent_index.is_some();
    Ok(Probe { bytes: Cow::Borrowed(bytes), format, width, height, peak, held, alpha })
}

/// [`bmp_probe::dib_to_bmp`], its failure (the BMP's bytes can't be allocated) as the refusal a
/// picture too large to hold gets, with the size its header declares (0 × 0 when it can't be read).
fn dib_to_bmp(dib: &[u8]) -> Result<Vec<u8>, Refusal> {
    bmp_probe::dib_to_bmp(dib).map_err(|_| {
        let (width, height) = dib_header_dims(dib).unwrap_or((0, 0));
        Refusal::TooLarge { width, height }
    })
}

/// Read a DIB's header: a BMP without its 14-byte file header, as the Windows clipboard holds
/// one (`CF_DIB`, `CF_DIBV5`). Its layout is first made the one the decoder reads (see
/// [`bmp_probe::dib_layout`]).
///
/// # Errors
///
/// Returns `Refusal::Broken` for an invalid DIB header and `Refusal::TooLarge` on size arithmetic
/// overflow.
pub fn probe_dib(dib: Vec<u8>) -> Result<Probe<'static>, Refusal> {
    let dib = bmp_probe::dib_layout(dib);
    let bmp = dib_to_bmp(&dib)?;
    let (width, height, native, alpha) = match inspect_raster(&bmp) {
        Ok(Some(info)) => {
            let native = u64::from(info.channels.max(1)) * u64::from(info.bits_per_sample.max(8) / 8);
            let alpha = matches!(info.color_type, RasterColorType::GrayAlpha | RasterColorType::Rgba);
            (info.width, info.height, native, alpha)
        }
        Ok(None) => return Err(Refusal::Broken("its DIB header can't be read".into())),
        Err(CodecError::LimitExceeded(_)) => {
            let (w, h) = dib_header_dims(&dib).ok_or_else(|| Refusal::Broken("its DIB header can't be read".into()))?;
            (w, h, 4, false)
        }
        Err(e) => return Err(broken(e)),
    };
    let (width, height, peak) = sized(width, height, native, 0)?;
    Ok(Probe { bytes: Cow::Owned(bmp), format: ImageFormat::Bmp, width, height, peak, held: 0, alpha })
}

/// A DIB's width and height, read by the shared BMP probe. Header sizes other than 12 (core) and
/// 40 or more (info) are refused here: the probe would read them as info headers.
fn dib_header_dims(dib: &[u8]) -> Option<(u32, u32)> {
    let bi_size = u32::from_le_bytes(dib.get(0..4)?.try_into().ok()?);
    if bi_size != 12 && bi_size < 40 {
        return None;
    }
    // Only the first 12 header bytes are read, so only they are wrapped: this runs for DIBs too
    // big to decode, which must not be copied whole.
    craft_image_codecs::bmp_probe::dimensions(&bmp_probe::dib_to_bmp(dib.get(..12).unwrap_or(dib)).ok()?)
}

/// A `width` × `height` picture of `native` bytes a pixel, with its peak (see [`peak_bytes`]).
fn sized(width: u32, height: u32, native: u64, held: u64) -> Result<(u32, u32, u64), Refusal> {
    if width == 0 || height == 0 {
        return Err(Refusal::Broken("it has no pixels".into()));
    }
    let peak = peak_bytes(width, height, native, held).ok_or(Refusal::TooLarge { width, height })?;
    Ok((width, height, peak))
}

impl Probe<'_> {
    /// Bytes decoding takes at its peak.
    pub fn peak_bytes(&self) -> u64 {
        self.peak
    }

    /// Whether the picture has transparency, from its header.
    pub fn has_alpha(&self) -> bool {
        self.alpha
    }

    /// Whether decoding fits `budget` bytes.
    pub fn fits(&self, budget: u64) -> bool {
        self.peak != REFUSED_PEAK && self.peak <= budget
    }

    /// Decode, refused before anything is allocated when the peak would pass `budget` bytes. The
    /// decoder is held to the header's size and to `budget` as well.
    ///
    /// # Errors
    ///
    /// Returns `Refusal::TooLarge` when the picture does not fit `budget` or the decoder
    /// exceeds its limits, `Refusal::NotAPicture` for an unsupported format, and
    /// `Refusal::Broken` for other decoding or pixel-conversion errors.
    pub fn decode(&self, budget: u64) -> Result<DynamicImage, Refusal> {
        if !self.fits(budget) {
            return Err(Refusal::TooLarge { width: self.width, height: self.height });
        }
        let codec_fmt = to_codec_format(self.format).ok_or(Refusal::NotAPicture)?;
        let opts = DecodeOptions { limits: codec_limits(Some(self.width), Some(self.height), budget), keep_orientation: true };
        let img = decode_as_with(codec_fmt, &self.bytes, &opts).map_err(|e| match e {
            CodecError::LimitExceeded(_) => Refusal::TooLarge { width: self.width, height: self.height },
            other => broken(other),
        })?;
        codec_to_dynamic(img, codec_fmt, budget, self.held)
    }
}

/// [`probe`], then [`Probe::decode`] within `budget` bytes.
///
/// # Errors
///
/// Returns the probing or decoding `Refusal`; see [`probe`] and [`Probe::decode`].
pub fn decode(bytes: &[u8], budget: u64) -> Result<DynamicImage, Refusal> {
    probe(bytes)?.decode(budget)
}

/// Why a picture can't be drawn, as strict export reports it (#6005).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawFailure {
    /// A picture format we know, but it doesn't decode (damaged, truncated, too large).
    Undecodable,
    /// Bytes that are a picture format we recognize, but do not draw.
    UnsupportedFormat,
    /// Empty or unrecognised bytes that are not a picture (damaged or corrupt part).
    Corrupt,
}

impl DrawFailure {
    /// The words reports use.
    pub fn label(self) -> &'static str {
        match self {
            DrawFailure::Undecodable => "undecodable",
            DrawFailure::UnsupportedFormat => "unsupported format",
            DrawFailure::Corrupt => "corrupt",
        }
    }
}

impl From<&Refusal> for DrawFailure {
    fn from(r: &Refusal) -> Self {
        match r {
            Refusal::NotAPicture | Refusal::Unsupported(_) => DrawFailure::UnsupportedFormat,
            Refusal::TooLarge { .. } | Refusal::Broken(_) => DrawFailure::Undecodable,
        }
    }
}

/// Decode a raster picture for drawing: the one decision the PDF export, the raster renderer and
/// strict export's check all take. The decoder is held to `max_side` pixels a side and the header
/// is charged against `budget` bytes before anything is allocated. A picture with no pixels or a
/// side past `max_side` is refused.
pub fn decode_for_drawing(bytes: &[u8], budget: u64, max_side: u32) -> Result<DynamicImage, Refusal> {
    let p = probe(bytes)?;
    if p.width > max_side || p.height > max_side {
        return Err(Refusal::Broken("it has no pixels or a side past the limit".into()));
    }
    if !p.fits(budget) {
        return Err(Refusal::TooLarge { width: p.width, height: p.height });
    }
    let codec_fmt = to_codec_format(p.format).ok_or(Refusal::NotAPicture)?;
    let opts = DecodeOptions { limits: codec_limits(Some(max_side), Some(max_side), budget), keep_orientation: true };
    let img = decode_as_with(codec_fmt, bytes, &opts).map_err(|e| match e {
        CodecError::LimitExceeded(_) => Refusal::TooLarge { width: p.width, height: p.height },
        other => broken(other),
    })?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || w > max_side || h > max_side {
        return Err(Refusal::Broken("it has no pixels or a side past the limit".into()));
    }
    codec_to_dynamic(img, codec_fmt, budget, p.held)
}

/// Largest page-background picture the page raster draws, in pixels (hostile files).
pub const MAX_BACKGROUND_PIXELS: u64 = 64 * 1024 * 1024;

/// The pixel size of a page-background picture the page raster draws (Design > Page Color > Fill
/// Effects), or None when it leaves the background out: not a raster picture it can read (a
/// metafile is not) or one with no pixels or more than [`MAX_BACKGROUND_PIXELS`]. The raster and
/// the strict check both ask this, so they can't drift.
pub fn background_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let (w, h) = dimensions(bytes)?;
    (w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_BACKGROUND_PIXELS).then_some((w, h))
}

/// How many leading bytes [`is_svg`] reads.
const SVG_SNIFF_BYTES: usize = 1024;

/// Whether `bytes` are an SVG document: after an optional BOM and permitted XML prolog content
/// (whitespace, XML declaration / processing instructions, comments, DOCTYPE), the first element
/// is `<svg` (optionally namespace-prefixed, e.g. `<svg:svg`). Byte-based so a multi-byte character
/// cut by the bounded read stays safe.
fn is_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(SVG_SNIFF_BYTES)];
    let mut rest = head.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(head);
    loop {
        rest = rest.trim_ascii_start();
        if let Some(after) = rest.strip_prefix(b"<!--") {
            let Some(end) = after.windows(3).position(|w| w == b"-->") else { return false };
            rest = &after[end + 3..];
        } else if let Some(after) = rest.strip_prefix(b"<?") {
            let Some(end) = after.windows(2).position(|w| w == b"?>") else { return false };
            rest = &after[end + 2..];
        } else if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case(b"<!doctype") && rest.get(9).is_some_and(u8::is_ascii_whitespace) {
            let Some(after) = skip_doctype(&rest[9..]) else { return false };
            rest = after;
        } else {
            break;
        }
    }
    let Some(after_lt) = bytes[head.len() - rest.len()..].strip_prefix(b"<") else { return false };
    let Some(end) = after_lt.iter().take(64).position(|&b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/')) else { return false };
    let tag = &after_lt[..end];
    let local = match tag.iter().position(|&b| b == b':') {
        Some(colon) => {
            let prefix = &tag[..colon];
            if prefix.is_empty()
                || !(prefix[0].is_ascii_alphabetic() || prefix[0] == b'_')
                || !prefix[1..].iter().all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            {
                return false;
            }
            &tag[colon + 1..]
        }
        None => tag,
    };
    local.eq_ignore_ascii_case(b"svg")
}

fn skip_doctype(mut bytes: &[u8]) -> Option<&[u8]> {
    let (mut in_subset, mut quote) = (false, None);
    while let Some((&b, tail)) = bytes.split_first() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            bytes = tail;
        } else if in_subset && bytes.starts_with(b"<!--") {
            let after = &bytes[4..];
            bytes = &after[after.windows(3).position(|w| w == b"-->")? + 3..];
        } else if in_subset && bytes.starts_with(b"<?") {
            let after = &bytes[2..];
            bytes = &after[after.windows(2).position(|w| w == b"?>")? + 2..];
        } else if matches!(b, b'"' | b'\'') {
            quote = Some(b);
            bytes = tail;
        } else if in_subset {
            in_subset = b != b']';
            bytes = tail;
        } else if b == b'[' {
            in_subset = true;
            bytes = tail;
        } else if b == b'>' {
            return Some(tail);
        } else {
            bytes = tail;
        }
    }
    None
}

/// The most a gzip stream is inflated to look for a metafile header: an EMF header is 44 bytes
/// to the signature, a WMF 6. The rest of the stream is never read.
const GZIP_PEEK: usize = 256;

/// The first bytes (at most [`GZIP_PEEK`]) a gzip member inflates to, or `None` when `bytes` are not
/// a gzip header with the deflate method. A truncated or damaged stream gives the bytes that came
/// out before it failed.
fn gzip_prefix(bytes: &[u8]) -> Option<Vec<u8>> {
    use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF};
    // ID1, ID2, CM = deflate, FLG without the reserved bits; then MTIME, XFL, OS.
    let [0x1f, 0x8b, 0x08, flg, ..] = *bytes else { return None };
    if flg & 0xe0 != 0 || bytes.len() < 10 {
        return None;
    }
    let mut at = 10usize;
    if flg & 4 != 0 {
        // FEXTRA: a two-byte length, then that many bytes.
        let len = usize::from(u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]));
        at = at.checked_add(2 + len)?;
    }
    for bit in [8, 16] {
        // FNAME, FCOMMENT: zero-terminated.
        if flg & bit != 0 {
            at = at.checked_add(bytes.get(at..)?.iter().position(|&b| b == 0)? + 1)?;
        }
    }
    if flg & 2 != 0 {
        // FHCRC.
        at = at.checked_add(2)?;
    }
    let deflate = bytes.get(at..)?;
    let mut out = vec![0u8; GZIP_PEEK];
    let mut state = DecompressorOxide::new();
    // No more-input flag: a stream that ends early is reported, with the output so far.
    let (_, _, written) = decompress(&mut state, deflate, &mut out, 0, TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF);
    out.truncate(written);
    Some(out)
}

/// Whether `bytes` are a picture format that WordCraft recognizes but does not draw: one the shared
/// detector ([`detect`]) names (Netpbm, ICO, AVIF, JPEG 2000 and others), a Photoshop document
/// (which [`inspect_raster`] reads), SVG, an Apple PICT, or a gzip-compressed EMF or WMF (`.emz`,
/// `.wmz`: nothing inflates these first). A gzip stream is only believed when its first inflated
/// bytes, a bounded prefix, start like an EMF or WMF; a container that only shares a header with
/// other things (OLE, gzip of anything else) is not enough.
fn is_known_unsupported_format(bytes: &[u8]) -> bool {
    detect(bytes).is_some()
        || bytes.starts_with(b"8BPS")
        || is_svg(bytes)
        || craft_metafile::is_pict(bytes)
        || gzip_prefix(bytes).is_some_and(|p| craft_metafile::is_metafile(&p))
}

/// Whether a raster picture decodes for drawing, by the rule the exporters use ([`probe`] within
/// [`crate::MAX_DECODED_BYTES`], then [`decode_for_drawing`] with `max_side`).
pub fn check_for_drawing(bytes: &[u8], max_side: u32) -> Result<(), DrawFailure> {
    let fail = |r: Refusal| match r {
        Refusal::NotAPicture if !is_known_unsupported_format(bytes) => DrawFailure::Corrupt,
        other => DrawFailure::from(&other),
    };
    if !probe(bytes).map_err(fail)?.fits(crate::MAX_DECODED_BYTES) {
        return Err(DrawFailure::Undecodable);
    }
    decode_for_drawing(bytes, crate::MAX_DECODED_BYTES, max_side).map(|_| ()).map_err(fail)
}

/// Bytes decoding a `width` × `height` picture holds at its peak: the decoder's output (`native`
/// bytes a pixel) beside what the decoder keeps while it decodes (`held`), then the output beside
/// its RGBA8 conversion, then that beside a premultiplied copy. None on overflow.
fn peak_bytes(width: u32, height: u32, native: u64, held: u64) -> Option<u64> {
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    let decoding = pixels.checked_mul(native)?.checked_add(held)?;
    let converting = pixels.checked_mul(native.checked_add(4)?)?;
    let premultiplying = pixels.checked_mul(8)?;
    Some(decoding.max(converting).max(premultiplying))
}

/// The compression of a classic TIFF's first image (the one the image crate decodes): 1 when the
/// tag is missing. None when the header can't be read, or when the tag appears more than once:
/// the decoder keeps the last copy, so a harmless first one must not hide a JPEG one after it.
fn tiff_compression(bytes: &[u8]) -> Option<u16> {
    craft_tiff::probe::first_image_compression(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmyk_jpeg_decode_charges_conversion_scratch() {
        let (width, height) = (16, 16);
        let yellow = [0, 0, 255, 0].repeat((width * height) as usize);
        let inks = CodecImage::from_u8(width, height, ChannelLayout::Cmyk, yellow).unwrap();
        let jpeg = codec_encode(&inks, CodecFormat::Jpeg, &EncodeOptions::default()).unwrap();

        let resident_pixels_only = u64::from(width * height) * 8;
        let refusal = Refusal::TooLarge { width, height };
        assert_eq!(codec_to_dynamic(inks, CodecFormat::Jpeg, resident_pixels_only, 0).unwrap_err(), refusal);
        let probed = probe(&jpeg).unwrap();
        assert!(!probed.fits(resident_pixels_only));
        assert_eq!(decode_for_drawing(&jpeg, resident_pixels_only, width).unwrap_err(), refusal);
        let image = decode_for_drawing(&jpeg, probed.peak_bytes(), width).unwrap().into_rgba8();
        let [r, g, b, a] = image.get_pixel(8, 8).0;
        assert!(r > 240 && g > 240 && b < 16 && a == 255, "{r}, {g}, {b}, {a}");
    }

    #[test]
    fn cmyk_conversion_keeps_the_last_partial_band() {
        let (width, height) = (129, 128);
        let mut inks = [0, 0, 255, 0].repeat((width * height) as usize);
        inks[CMYK_BAND_PIXELS * 4..].as_chunks_mut::<4>().0.fill([255, 0, 0, 0]);
        let inks = CodecImage::from_u8(width, height, ChannelLayout::Cmyk, inks).unwrap();
        let budget = cmyk_conversion_bytes(width, height).unwrap();
        let rgba = codec_to_dynamic(inks, CodecFormat::Jpeg, budget, 0).unwrap().into_rgba8();
        assert_eq!(rgba.get_pixel(0, 0).0, [255, 255, 0, 255]);
        assert_eq!(rgba.get_pixel(width - 1, height - 1).0, [0, 255, 255, 255]);
    }

    #[test]
    fn cmyk_conversion_is_charged_beside_what_the_decoder_holds() {
        let (width, height) = (16, 16);
        let inks = || CodecImage::from_u8(width, height, ChannelLayout::Cmyk, vec![0; 4 * 16 * 16]).unwrap();
        let conversion = cmyk_conversion_bytes(width, height).unwrap();
        assert!(codec_to_dynamic(inks(), CodecFormat::Jpeg, conversion, 0).is_ok());
        assert_eq!(codec_to_dynamic(inks(), CodecFormat::Jpeg, conversion, 1).unwrap_err(), Refusal::TooLarge { width, height });
    }

    #[test]
    fn progressive_cmyk_probe_peak_covers_held_coefficients_and_the_conversion() {
        let cmyk = &[1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0, 4, 0x11, 0];
        let jpeg = jpeg_headers(&[(0xC2, 8, 2048, 2048, cmyk)], Some(1));
        let held = jpeg_worst_case_coefficients(&jpeg);
        let conversion = cmyk_conversion_bytes(2048, 2048).unwrap();
        assert!(held > 0);
        let p = probe(&jpeg).unwrap();
        assert!(p.peak_bytes() >= held + conversion);
        // A budget that covers the conversion alone, but not the coefficients beside it.
        assert!(!p.fits(conversion));
        assert!(p.fits(held + conversion));
        assert_eq!(p.decode(conversion).unwrap_err(), Refusal::TooLarge { width: 2048, height: 2048 });
    }

    #[test]
    fn cmyk_jpeg_whose_conversion_passes_the_cap_fits_no_budget_but_keeps_its_size() {
        let cmyk = &[1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0, 4, 0x11, 0];
        let (w, h) = (8200u16, 8200u16);
        let jpeg = jpeg_headers(&[(0xC0, 8, w, h, cmyk)], Some(4));
        let pixels = u64::from(w) * u64::from(h);
        // The decoder's own 4 bytes a pixel fit; the conversion's 8 do not.
        assert!(pixels * 4 + jpeg_worst_case_coefficients(&jpeg) <= crate::MAX_DECODED_BYTES);
        assert!(cmyk_conversion_bytes(u32::from(w), u32::from(h)).unwrap() > crate::MAX_DECODED_BYTES);
        let refusal = Refusal::TooLarge { width: u32::from(w), height: u32::from(h) };
        let p = probe(&jpeg).unwrap();
        assert_eq!((p.width, p.height), (u32::from(w), u32::from(h)));
        assert!(!p.fits(crate::MAX_DECODED_BYTES));
        assert!(!p.fits(u64::MAX - 1));
        assert!(!p.fits(u64::MAX));
        assert_eq!(p.decode(crate::MAX_DECODED_BYTES).unwrap_err(), refusal);
        assert_eq!(decode_for_drawing(&jpeg, crate::MAX_DECODED_BYTES, u32::from(w)).unwrap_err(), refusal);
    }

    // Hand-written reader the shared probe replaced; kept as the oracle.
    fn dib_header_dims_old(dib: &[u8]) -> Option<(u32, u32)> {
        let bi_size = u32::from_le_bytes(dib.get(0..4)?.try_into().ok()?);
        if bi_size == 12 {
            let w = u16::from_le_bytes(dib.get(4..6)?.try_into().ok()?);
            let h = u16::from_le_bytes(dib.get(6..8)?.try_into().ok()?);
            Some((u32::from(w), u32::from(h)))
        } else if bi_size >= 40 {
            let w = i32::from_le_bytes(dib.get(4..8)?.try_into().ok()?);
            let h = i32::from_le_bytes(dib.get(8..12)?.try_into().ok()?);
            Some((u32::try_from(w).ok()?, h.unsigned_abs()))
        } else {
            None
        }
    }

    fn hdr(size: u32, w: i32, h: i32, len: usize) -> Vec<u8> {
        let mut v = [0u8; 124].to_vec();
        v.resize(124.max(len), 0);
        v[0..4].copy_from_slice(&size.to_le_bytes());
        v[4..8].copy_from_slice(&w.to_le_bytes());
        v[8..12].copy_from_slice(&h.to_le_bytes());
        v.truncate(len);
        v
    }

    #[test]
    fn dib_dims_match_the_hand_written_reader() {
        let sizes = [0u32, 11, 12, 13, 16, 39, 40, 41, 52, 108, 124, u32::MAX];
        let dims = [(0, 0), (1, 1), (3, -2), (0, 5), (7, i32::MIN), (i32::MIN, 1), (-1, 1), (65536, 70000), (i32::MAX, i32::MAX)];
        for &s in &sizes {
            for &(w, h) in &dims {
                for len in 0..=130 {
                    let d = hdr(s, w, h, len);
                    assert_eq!(dib_header_dims(&d), dib_header_dims_old(&d), "size {s} w {w} h {h} len {len}");
                }
            }
        }
        assert_eq!(dib_header_dims(&hdr(40, 3, -2, 40)), Some((3, 2)));
        let mut core = hdr(12, 3, 0, 12);
        core[6..8].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(dib_header_dims(&core), Some((3, 2)));
    }

    #[test]
    fn dib_dims_never_panic_on_junk() {
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut buf = [0u8; 64];
        for _ in 0..2000 {
            for b in buf.iter_mut() {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *b = x as u8;
            }
            for n in 0..=buf.len() {
                assert_eq!(dib_header_dims(&buf[..n]), dib_header_dims_old(&buf[..n]));
                let _ = probe_dib(buf[..n].to_vec());
            }
        }
    }

    fn encode(img: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
        let dyn_img = img.into();
        let codec_img = dynamic_to_codec(&dyn_img).unwrap();
        let codec_fmt = to_codec_format(format).unwrap();
        codec_encode(&codec_img, codec_fmt, &EncodeOptions::default()).unwrap()
    }

    /// A recognized picture format WordCraft doesn't draw is `UnsupportedFormat`; a part with no
    /// picture signature, including a container that only shares a header with other things, is
    /// `Corrupt` (#9471).
    #[test]
    fn drawing_check_uses_the_shared_detector_to_tell_unsupported_from_corrupt() {
        let unsupported = |b: &[u8]| check_for_drawing(b, 100) == Err(DrawFailure::UnsupportedFormat);
        let corrupt = |b: &[u8]| check_for_drawing(b, 100) == Err(DrawFailure::Corrupt);
        // Netpbm (binary PPM, plain PGM, PFM), QOI, Photoshop and ICO are named by the detector.
        assert!(unsupported(b"P6\n1 1\n255\n\x00\x00\x00"));
        assert!(unsupported(b"P2 1 1 255 0"));
        assert!(unsupported(b"PF\n1 1\n-1.0\n\x00\x00\x00\x00"));
        assert!(unsupported(b"qoif\x00\x00\x00\x01\x00\x00\x00\x01\x03\x00"));
        assert!(unsupported(b"8BPS\x00\x01"));
        assert!(unsupported(&[0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0]));
        // A gzip stream or an OLE compound file is not a picture just for its container header: a
        // header-only stub holds nothing that inflates to a metafile.
        assert!(corrupt(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00]));
        assert!(corrupt(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0, 0, 0]));
        // A "P" that isn't a Netpbm header stays corrupt.
        assert!(corrupt(b"Pxyz"));
        assert!(corrupt(b"P6"));
    }

    /// A gzip member around `deflated` (raw deflate): the 10-byte header plus `extra` header fields
    /// selected by `flg`, and a zero trailer (CRC and length are never checked).
    fn gzip_with(flg: u8, extra: &[u8], deflated: &[u8]) -> Vec<u8> {
        let mut v = vec![0x1f, 0x8b, 0x08, flg, 0, 0, 0, 0, 0, 3];
        v.extend_from_slice(extra);
        v.extend_from_slice(deflated);
        v.extend_from_slice(&[0; 8]);
        v
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        gzip_with(0, &[], &miniz_oxide::deflate::compress_to_vec(data, 6))
    }

    fn emf() -> Vec<u8> {
        let mut v = vec![0u8; 88];
        v[0..4].copy_from_slice(&1u32.to_le_bytes());
        v[4..8].copy_from_slice(&88u32.to_le_bytes());
        v[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
        v
    }

    fn wmf(placeable: bool) -> Vec<u8> {
        let mut v = Vec::new();
        if placeable {
            v.extend_from_slice(&0x9AC6_CDD7u32.to_le_bytes());
            v.extend_from_slice(&[0; 16]);
        }
        for w in [1u16, 9, 0x300, 0, 0, 0, 0, 0, 0] {
            v.extend_from_slice(&w.to_le_bytes());
        }
        v
    }

    /// `.emz` and `.wmz` are gzip-compressed metafiles that nothing inflates before drawing: a
    /// recognized format we can't draw yet, not a broken part. The check looks only at a bounded
    /// prefix of the inflated bytes (#9471).
    #[test]
    fn gzip_of_a_metafile_is_unsupported_and_gzip_of_anything_else_is_corrupt() {
        let unsupported = |b: &[u8]| check_for_drawing(b, 100) == Err(DrawFailure::UnsupportedFormat);
        let corrupt = |b: &[u8]| check_for_drawing(b, 100) == Err(DrawFailure::Corrupt);
        assert!(unsupported(&gzip(&emf())));
        assert!(unsupported(&gzip(&wmf(false))));
        assert!(unsupported(&gzip(&wmf(true))));
        assert!(corrupt(&gzip(b"not a metafile, just text that is gzipped")));
        assert!(corrupt(&gzip(&[])));
        // A metafile header with a long body is read for its prefix only: a big stream is not inflated.
        let mut big = emf();
        big.resize(8 << 20, 7);
        assert!(unsupported(&gzip(&big)));
        // Truncated after enough deflated bytes for the header (a stored block keeps them in order).
        let mut stored = vec![0x01];
        stored.extend_from_slice(&(emf().len() as u16).to_le_bytes());
        stored.extend_from_slice(&(!(emf().len() as u16)).to_le_bytes());
        stored.extend_from_slice(&emf());
        let whole = gzip_with(0, &[], &stored);
        assert!(unsupported(&whole[..10 + 5 + 44]));
        assert!(corrupt(&whole[..10 + 5 + 43]));
        let compressed = gzip(&emf());
        assert!(unsupported(&compressed[..compressed.len() - 8]));
        // Optional header fields (extra, name, comment, header CRC) are skipped, bounds-checked.
        let deflated = miniz_oxide::deflate::compress_to_vec(&emf(), 6);
        let extra = [3, 0, b'a', b'b', b'c'];
        assert!(unsupported(&gzip_with(4, &extra, &deflated)));
        assert!(unsupported(&gzip_with(8, b"logo.emf\0", &deflated)));
        assert!(unsupported(&gzip_with(16, b"a comment\0", &deflated)));
        assert!(unsupported(&gzip_with(2, &[0, 0], &deflated)));
        assert!(corrupt(&gzip_with(4, &[0xff, 0xff, 1], &deflated)));
        assert!(corrupt(&gzip_with(8, b"no terminator", &[])));
        // Reserved flag bits and a method other than deflate are not gzip we read.
        assert!(corrupt(&gzip_with(0x20, &[], &deflated)));
        let mut other_method = gzip(&emf());
        other_method[2] = 7;
        assert!(corrupt(&other_method));
    }

    /// An Apple PICT has no magic at offset 0: a version opcode follows `picSize` and the frame,
    /// after an optional 512-byte file header.
    #[test]
    fn pict_is_unsupported_and_near_misses_are_corrupt() {
        let unsupported = |b: &[u8]| check_for_drawing(b, 100) == Err(DrawFailure::UnsupportedFormat);
        let corrupt = |b: &[u8]| check_for_drawing(b, 100) == Err(DrawFailure::Corrupt);
        let pict = |frame: [u16; 4], version: &[u8]| {
            let mut v = vec![0, 0];
            for c in frame {
                v.extend_from_slice(&c.to_be_bytes());
            }
            v.extend_from_slice(version);
            v.extend_from_slice(&[0; 16]);
            v
        };
        let v2 = [0x00, 0x11, 0x02, 0xff, 0x0c, 0x00];
        let sane = [0, 0, 20, 30];
        let bare = pict(sane, &v2);
        assert!(unsupported(&bare));
        let mut with_header = vec![0u8; 512];
        with_header.extend_from_slice(&bare);
        assert!(unsupported(&with_header));
        assert!(unsupported(&pict(sane, &[0x11, 0x01])));
        // Near misses: no header opcode after the v2 version, an empty or inverted frame, a lone
        // v1 version byte pair elsewhere, and bytes that only start like a frame.
        assert!(corrupt(&pict(sane, &[0x00, 0x11, 0x02, 0xff])));
        assert!(corrupt(&pict([0, 0, 0, 30], &v2)));
        assert!(corrupt(&pict([20, 30, 0, 0], &[0x11, 0x01])));
        assert!(corrupt(&pict(sane, &[0x00, 0x11, 0x03, 0xff, 0x0c, 0x00])));
        assert!(corrupt(&bare[..11]));
        assert!(corrupt(&[0x11, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
    }

    #[test]
    fn svg_root_survives_a_window_that_splits_a_character() {
        let unsupported = |b: &[u8]| check_for_drawing(b, 100) == Err(DrawFailure::UnsupportedFormat);
        // A two-byte character straddling byte 1024 of a long SVG.
        let mut split = b"<svg xmlns=\"http://www.w3.org/2000/svg\">".to_vec();
        split.resize(1023, b' ');
        split.extend_from_slice("é".as_bytes());
        split.extend_from_slice(b"</svg>");
        assert!(unsupported(&split));
        // Leading comments, PIs, and DOCTYPE declarations before `<svg` are still SVG,
        // including namespace-qualified roots like `<svg:svg>`.
        assert!(unsupported(b"<!-- logo --><svg xmlns=\"http://www.w3.org/2000/svg\"/>"));
        assert!(unsupported(b"\xef\xbb\xbf<?xml version=\"1.0\"?><!-- c --><?pi x?><!DOCTYPE svg [<!ENTITY a \"]>\">]><svg/>"));
        assert!(unsupported(b"<svg:svg xmlns:svg=\"http://www.w3.org/2000/svg\"/>"));
        assert!(unsupported(b"<s:svg xmlns:s=\"http://www.w3.org/2000/svg\"/>"));
        // Other XML, even with `<svg` in a comment or non-root element, is not SVG.
        assert_eq!(check_for_drawing(b"<?xml version=\"1.0\"?><html/>", 100), Err(DrawFailure::Corrupt));
        assert_eq!(check_for_drawing(b"<?xml version=\"1.0\"?><!-- <svg/> --><html/>", 100), Err(DrawFailure::Corrupt));
        assert_eq!(check_for_drawing(b"<svgx/>", 100), Err(DrawFailure::Corrupt));
        assert_eq!(check_for_drawing(b"<svg:rect/>", 100), Err(DrawFailure::Corrupt));
        assert_eq!(check_for_drawing(b"<:svg/>", 100), Err(DrawFailure::Corrupt));
    }

    #[test]
    fn drawing_check_tells_unsupported_from_undecodable() {
        let png = encode(image::RgbaImage::new(4, 4), ImageFormat::Png);
        assert_eq!(check_for_drawing(&png, 100), Ok(()));
        assert_eq!(check_for_drawing(b"junk", 100), Err(DrawFailure::Corrupt));
        assert_eq!(check_for_drawing(b"", 100), Err(DrawFailure::Corrupt));
        assert_eq!(check_for_drawing(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>", 100), Err(DrawFailure::UnsupportedFormat));
        assert_eq!(check_for_drawing(&png[..png.len() - 20], 100), Err(DrawFailure::Undecodable));
        // A side past the limit is refused, by the same function the exporters draw with.
        assert_eq!(check_for_drawing(&png, 3), Err(DrawFailure::Undecodable));
        assert!(decode_for_drawing(&png, crate::MAX_DECODED_BYTES, 100).is_ok());
        assert_eq!(DrawFailure::Undecodable.label(), "undecodable");
        assert_eq!(DrawFailure::Corrupt.label(), "corrupt");
    }

    /// A PNG whose header declares `w` × `h` pixels, with no pixel data.
    fn png_header(w: u32, h: u32) -> Vec<u8> {
        let mut png = encode(image::RgbaImage::new(1, 1), ImageFormat::Png);
        png[16..20].copy_from_slice(&w.to_be_bytes());
        png[20..24].copy_from_slice(&h.to_be_bytes());
        // The IHDR CRC covers the chunk type and data.
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        png
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }

    /// `png` with a chunk of `kind` holding `data` placed after IHDR.
    fn with_chunk(png: &[u8], kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(data);
        let crc = crc32(&chunk[4..]);
        chunk.extend_from_slice(&crc.to_be_bytes());
        let mut out = png.get(..33).unwrap().to_vec();
        out.extend(chunk);
        out.extend_from_slice(&png[33..]);
        out
    }

    #[test]
    fn a_png_is_measured_from_its_chunk_headers() {
        // An ICC profile isn't inflated to measure a picture: one whose deflate stream is junk
        // (the decoder refused it while reading the header) still measures, and isn't decoded.
        let rgb = encode(image::RgbImage::new(4, 2), ImageFormat::Png);
        let icc = with_chunk(&rgb, b"iCCP", b"p\0\0\xFF\xFF\xFF\xFF");
        let p = probe(&icc).unwrap();
        assert_eq!((p.width, p.height, p.peak_bytes()), (4, 2, 4 * 2 * 8));
        assert!(!p.has_alpha());
        assert_eq!(probe(&rgb).unwrap().peak_bytes(), p.peak_bytes(), "as the decoder measures it");
        // Transparency: an alpha channel, or tRNS before the image data.
        assert!(probe(&encode(image::GrayAlphaImage::new(2, 2), ImageFormat::Png)).unwrap().has_alpha());
        let trns = with_chunk(&rgb, b"tRNS", &[0, 0, 0, 0, 0, 0]);
        let p = probe(&trns).unwrap();
        assert!(p.has_alpha());
        assert_eq!(p.decode(1 << 20).map(|i| i.color().has_alpha()), Ok(true), "the decoder agrees");
        // No image data: broken.
        assert!(probe(&rgb[..33]).is_err());
    }

    #[test]
    fn small_pictures_decode_and_peaks_count_every_buffer() {
        let png = encode(image::RgbaImage::from_pixel(16, 8, image::Rgba([1, 2, 3, 4])), ImageFormat::Png);
        let p = probe(&png).unwrap();
        assert_eq!((p.format, p.width, p.height), (ImageFormat::Png, 16, 8));
        assert_eq!(p.peak_bytes(), 16 * 8 * 8, "RGBA8: the decode beside its premultiplied copy");
        assert!(p.fits(1024) && !p.fits(1023));
        assert_eq!(p.decode(1 << 20).unwrap().to_rgba8().get_pixel(3, 3).0, [1, 2, 3, 4]);
        assert_eq!(p.decode(1023), Err(Refusal::TooLarge { width: 16, height: 8 }));
        assert_eq!(peak_bytes(16, 8, 8, 0), Some(16 * 8 * 12), "RGBA16 beside its RGBA8 conversion");
        assert_eq!(peak_bytes(16, 8, 3, 16 * 8 * 8), Some(16 * 8 * 11), "coefficients beside the RGB output");
        assert_eq!(peak_bytes(u32::MAX, u32::MAX, 8, 0), None);
        for bytes in [&b"not a picture"[..], b"", b"\x89PNG"] {
            assert!(probe(bytes).is_err(), "{bytes:?}");
        }
    }

    #[test]
    fn a_huge_header_is_refused_before_decoding() {
        let png = png_header(60_000, 60_000);
        let p = probe(&png).unwrap();
        assert_eq!((p.width, p.height), (60_000, 60_000));
        assert!(!p.fits(crate::MAX_DECODED_BYTES));
        assert_eq!(decode(&png, crate::MAX_DECODED_BYTES).unwrap_err(), Refusal::TooLarge { width: 60_000, height: 60_000 });
    }

    /// A baseline JPEG turned progressive in its headers (SOF2, a DC-only first scan), `w` × `h`
    /// with its three components unsubsampled.
    fn progressive_header(w: u16, h: u16) -> Vec<u8> {
        let mut jpeg = encode(image::RgbImage::from_pixel(16, 16, image::Rgb([200, 30, 30])), ImageFormat::Jpeg);
        let sof = jpeg.windows(2).position(|m| m == [0xFF, 0xC0]).unwrap();
        jpeg[sof + 1] = 0xC2;
        jpeg[sof + 5..sof + 7].copy_from_slice(&h.to_be_bytes());
        jpeg[sof + 7..sof + 9].copy_from_slice(&w.to_be_bytes());
        assert_eq!(jpeg[sof + 9], 3);
        for c in 0..3 {
            jpeg[sof + 11 + 3 * c] = 0x11;
        }
        let sos = jpeg.windows(2).position(|m| m == [0xFF, 0xDA]).unwrap();
        let n = usize::from(jpeg[sos + 4]);
        jpeg[sos + 6 + 2 * n] = 0;
        jpeg
    }

    #[test]
    fn progressive_jpeg_coefficients_are_charged() {
        let jpeg = progressive_header(2048, 2048);
        let p = probe(&jpeg).unwrap();
        assert_eq!((p.width, p.height), (2048, 2048));
        // RGB output (3 bytes a pixel) beside 2 bytes a coefficient of three full-size components:
        // 9 bytes a pixel, more than the 8 two RGBA buffers take.
        assert_eq!(p.peak_bytes(), 2048 * 2048 * 9);
        assert!(!p.fits(2048 * 2048 * 8));
        // Baseline: decoded an MCU row at a time, nothing held.
        let baseline = encode(image::RgbImage::new(64, 64), ImageFormat::Jpeg);
        assert_eq!(probe(&baseline).unwrap().peak_bytes(), 64 * 64 * 8);
    }

    /// A JPEG's headers up to the first scan: frames `(marker, precision, w, h, components)`, then
    /// a scan of `scan` components (none: no scan, the end of the image).
    fn jpeg_headers(frames: &[(u8, u8, u16, u16, &[u8])], scan: Option<u8>) -> Vec<u8> {
        let mut b = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0];
        for &(marker, prec, w, h, comps) in frames {
            b.extend_from_slice(&[0xFF, marker]);
            #[expect(clippy::cast_possible_truncation, reason = "Fixtures hold at most four components.")]
            let (n, len) = ((comps.len() / 3) as u8, (8 + comps.len()) as u16);
            b.extend(len.to_be_bytes());
            b.push(prec);
            b.extend(h.to_be_bytes());
            b.extend(w.to_be_bytes());
            b.push(n);
            b.extend_from_slice(comps);
        }
        if let Some(n) = scan {
            b.extend_from_slice(&[0xFF, 0xDA, 0, 6 + 2 * n, n]);
            (1..=n).for_each(|c| b.extend_from_slice(&[c, 0]));
            b.extend_from_slice(&[0, 63, 0]);
        }
        b.extend_from_slice(&[0xFF, 0xD9]);
        b
    }

    const C444: &[u8] = &[1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0];
    const C420: &[u8] = &[1, 0x22, 0, 2, 0x11, 0, 3, 0x11, 0];
    const GREY: &[u8] = &[1, 0x11, 0];

    /// The JPEG budget before the cutover to the shared rule, as the oracle: the shared charge is
    /// never less, and is equal wherever it adds nothing.
    #[test]
    fn jpeg_charge_is_never_less_than_the_local_one_it_replaced() {
        let wide = &[1, 0xFF, 0, 2, 0xFF, 0, 3, 0xFF, 0];
        let cmyk = &[1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0, 4, 0x11, 0];
        let zero = &[1, 0x00, 0, 2, 0x00, 0, 3, 0x00, 0];
        // (case, whether the shared rule is expected to charge more).
        let cases: Vec<(Vec<u8>, bool)> = vec![
            (jpeg_headers(&[(0xC0, 8, 640, 480, C420)], Some(3)), false),
            (jpeg_headers(&[(0xC0, 8, 640, 480, GREY)], Some(1)), false),
            (jpeg_headers(&[(0xC0, 8, 640, 480, C444)], Some(1)), true),
            (jpeg_headers(&[(0xC1, 8, 640, 480, C420)], Some(2)), true),
            (jpeg_headers(&[(0xC0, 8, 640, 480, C444)], None), false),
            (jpeg_headers(&[(0xC2, 8, 640, 480, C420)], Some(1)), false),
            (jpeg_headers(&[(0xC2, 8, 640, 480, C444)], Some(3)), false),
            (jpeg_headers(&[(0xC2, 12, 640, 480, C444)], Some(1)), false),
            (jpeg_headers(&[(0xC2, 8, 640, 480, cmyk)], Some(1)), false),
            (jpeg_headers(&[(0xC2, 8, 640, 480, wide)], None), true),
            (jpeg_headers(&[(0xC2, 8, 640, 480, zero)], None), false),
            (jpeg_headers(&[(0xC6, 8, 640, 480, C444)], None), false),
            (jpeg_headers(&[(0xCA, 8, 640, 480, C444)], None), false),
            (jpeg_headers(&[(0xCE, 8, 640, 480, C444)], None), false),
            (jpeg_headers(&[(0xC0, 8, 64, 64, GREY), (0xC2, 8, 6000, 4000, C444), (0xC2, 8, 100, 100, C444)], Some(1)), false),
            (jpeg_headers(&[(0xC2, 8, 65535, 65535, cmyk)], None), false),
            (jpeg_headers(&[], None), false),
            (vec![0xFF, 0xD8], false),
            (vec![], false),
            (b"not a jpeg at all".to_vec(), false),
        ];
        let mut grew = 0;
        for (b, expect_more) in &cases {
            let (old, new) = (oracle_jpeg_coefficients(b), jpeg_worst_case_coefficients(b));
            assert!(new >= old, "{b:02x?}: {new} < {old}");
            assert_eq!(new > old, *expect_more, "{b:02x?}: {old} -> {new}");
            grew += usize::from(new > old);
        }
        assert_eq!(grew, 3);
        // Every prefix of a frame with a cut header, and pseudo-random damage: never less.
        let full = jpeg_headers(&[(0xC2, 8, 3000, 2000, C420), (0xC0, 8, 100, 100, C444)], Some(1));
        for n in 0..=full.len() {
            assert!(jpeg_worst_case_coefficients(&full[..n]) >= oracle_jpeg_coefficients(&full[..n]), "prefix {n}");
        }
        let mut seed = 0x9e37_79b9u32;
        for _ in 0..3000 {
            let mut f = full.clone();
            for _ in 0..3 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let (i, v) = ((seed >> 8) as usize % f.len(), (seed >> 24) as u8);
                f[i] = v;
            }
            assert!(jpeg_worst_case_coefficients(&f) >= oracle_jpeg_coefficients(&f), "{f:02x?}");
        }
    }

    #[test]
    fn a_baseline_jpeg_with_a_short_first_scan_is_charged_its_coefficients() {
        // 3-component 4:4:4 SOF0 of 8000 x 8000 (64 Mpx) whose first scan has one component: the
        // decoder holds 2 bytes a coefficient of all three until the other scans, 6 bytes a pixel.
        let b = jpeg_headers(&[(0xC0, 8, 8000, 8000, C444)], Some(1));
        let (old, new) = (oracle_jpeg_coefficients(&b), jpeg_worst_case_coefficients(&b));
        assert_eq!((old, new), (0, 8000 * 8000 * 6));
        // 3 + 6 bytes a pixel beside the output passes the 512 MiB budget; it fit as 7 (the RGBA8 conversion).
        let (before, after) = (peak_bytes(8000, 8000, 3, old), peak_bytes(8000, 8000, 3, new));
        assert_eq!((before, after), (Some(8000 * 8000 * 8), Some(8000 * 8000 * 9)));
        assert!(before.is_some_and(|p| p <= crate::MAX_DECODED_BYTES) && after.is_some_and(|p| p > crate::MAX_DECODED_BYTES));
        // The same through `probe`, on a real JPEG whose headers are made so.
        let mut jpeg = encode(image::RgbImage::from_pixel(16, 16, image::Rgb([200, 30, 30])), ImageFormat::Jpeg);
        let sof = jpeg.windows(2).position(|m| m == [0xFF, 0xC0]).unwrap();
        jpeg[sof + 5..sof + 7].copy_from_slice(&8000u16.to_be_bytes());
        jpeg[sof + 7..sof + 9].copy_from_slice(&8000u16.to_be_bytes());
        (0..3).for_each(|c| jpeg[sof + 11 + 3 * c] = 0x11);
        let sos = jpeg.windows(2).position(|m| m == [0xFF, 0xDA]).unwrap();
        jpeg.splice(sos..sos + 14, [0xFF, 0xDA, 0, 8, 1, 1, 0, 0, 63, 0]);
        let p = probe(&jpeg).unwrap();
        assert_eq!((p.width, p.height, p.peak_bytes()), (8000, 8000, 8000 * 8000 * 9));
        assert!(!p.fits(crate::MAX_DECODED_BYTES));
    }

    #[test]
    fn jpeg_coefficients_follow_a_marker_walk() {
        // SOI, an APP0 segment, SOF2, then the scan.
        let jpeg = jpeg_headers(&[(0xC2, 8, 64, 64, GREY)], Some(1));
        assert_eq!(jpeg_worst_case_coefficients(&jpeg), 64 * 64 * 2);
        // 4:2:0: MCUs of 16 x 16 holding 4 + 1 + 1 blocks; a 1-pixel-wide picture still takes one.
        assert_eq!(jpeg_worst_case_coefficients(&jpeg_headers(&[(0xC2, 8, 1, 16, C420)], None)), 128 * 6);
    }

    /// A little-endian TIFF header whose first IFD holds just a compression tag.
    fn tiff_with_compression(compression: u16) -> Vec<u8> {
        let mut t = b"II*\0".to_vec();
        t.extend(8u32.to_le_bytes());
        t.extend(1u16.to_le_bytes());
        t.extend(259u16.to_le_bytes());
        t.extend(3u16.to_le_bytes());
        t.extend(1u32.to_le_bytes());
        t.extend(u32::from(compression).to_le_bytes());
        t.extend(0u32.to_le_bytes());
        t
    }

    #[test]
    fn tiffs_with_jpeg_strips_are_never_decoded() {
        assert_eq!(tiff_compression(&tiff_with_compression(7)), Some(7));
        assert!(matches!(probe(&tiff_with_compression(7)), Err(Refusal::Unsupported(_))));
        assert!(matches!(probe(&tiff_with_compression(6)), Err(Refusal::Unsupported(_))), "old-style JPEG");
        let mut be = b"MM\0*\0\0\0\x08\0\x01\x01\x03\0\x03\0\0\0\x01\0\x07\0\0".to_vec();
        assert_eq!(tiff_compression(&be), Some(7), "big-endian: the short is left-justified");
        be.truncate(12);
        assert_eq!(tiff_compression(&be), None, "cut short");
        // A second compression tag (the one the decoder keeps) can't hide behind an allowed first.
        let mut twice = b"II*\0".to_vec();
        twice.extend(8u32.to_le_bytes());
        twice.extend(2u16.to_le_bytes());
        for compression in [1u32, 7] {
            twice.extend(259u16.to_le_bytes());
            twice.extend(3u16.to_le_bytes());
            twice.extend(1u32.to_le_bytes());
            twice.extend(compression.to_le_bytes());
        }
        twice.extend(0u32.to_le_bytes());
        assert_eq!(tiff_compression(&twice), None, "duplicate compression tags");
        assert!(matches!(probe(&twice), Err(Refusal::Unsupported(_))));
        // An uncompressed TIFF reads as before.
        let tiff = encode(image::RgbImage::from_pixel(5, 3, image::Rgb([9, 8, 7])), ImageFormat::Tiff);
        assert_eq!(tiff_compression(&tiff), Some(1));
        assert_eq!(decode(&tiff, 1 << 20).unwrap().to_rgb8().get_pixel(4, 2).0, [9, 8, 7]);
    }

    /// A BITMAPV5HEADER DIB of 32-bit pixels, bottom-up, with `alpha_mask`: `BI_RGB`, or with
    /// `bitfields` the usual masks and `BI_BITFIELDS`, their copy after the header when `copy`.
    fn dib(w: i32, h: i32, alpha_mask: u32, bitfields: bool, copy: bool, pixels: &[[u8; 4]]) -> Vec<u8> {
        let mut d = vec![0u8; 124];
        d[0..4].copy_from_slice(&124u32.to_le_bytes());
        d[4..8].copy_from_slice(&w.to_le_bytes());
        d[8..12].copy_from_slice(&h.to_le_bytes());
        d[12..14].copy_from_slice(&1u16.to_le_bytes());
        d[14..16].copy_from_slice(&32u16.to_le_bytes());
        d[52..56].copy_from_slice(&alpha_mask.to_le_bytes());
        if bitfields {
            d[16..20].copy_from_slice(&3u32.to_le_bytes());
            for (at, m) in [(40, 0x00FF_0000u32), (44, 0x0000_FF00), (48, 0x0000_00FF)] {
                d[at..at + 4].copy_from_slice(&m.to_le_bytes());
            }
            if copy {
                let masks = d[40..52].to_vec();
                d.extend(masks);
            }
        }
        for p in pixels {
            d.extend(p);
        }
        d
    }

    #[test]
    fn clipboard_dibs_keep_their_alpha_in_every_layout() {
        // BGRA in memory: a half-transparent red pixel and an opaque blue one.
        let px = [[0, 0, 255, 128], [255, 0, 0, 255]];
        // `BI_RGB` with an alpha mask (Windows programs); bit fields without the masks' copy
        // after the header (arboard), and with it (Windows).
        for (bitfields, copy) in [(false, false), (true, false), (true, true)] {
            let p = probe_dib(dib(2, 1, 0xFF00_0000, bitfields, copy, &px)).unwrap();
            assert_eq!((p.format, p.width, p.height), (ImageFormat::Bmp, 2, 1));
            let rgba = p.decode(1 << 20).unwrap().to_rgba8();
            assert_eq!(rgba.get_pixel(0, 0).0, [255, 0, 0, 128], "{bitfields} {copy}");
            assert_eq!(rgba.get_pixel(1, 0).0, [0, 0, 255, 255], "{bitfields} {copy}");
        }
        // Without an alpha mask, `BI_RGB` pixels are opaque.
        let p = probe_dib(dib(2, 1, 0, false, false, &px)).unwrap();
        assert_eq!(p.decode(1 << 20).unwrap().to_rgba8().get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn huge_or_damaged_clipboard_dibs_are_refused() {
        let p = probe_dib(dib(60_000, 60_000, 0xFF00_0000, false, false, &[])).unwrap();
        assert_eq!((p.width, p.height), (60_000, 60_000));
        assert!(!p.fits(crate::MAX_DECODED_BYTES));
        assert!(matches!(p.decode(crate::MAX_DECODED_BYTES), Err(Refusal::TooLarge { .. })));
        assert!(probe_dib(vec![0; 8]).is_err());
        // Cut short or lying about its header: no pixels come out, and nothing panics.
        let mut short = dib(2, 1, 0xFF00_0000, true, false, &[]);
        short.truncate(100);
        let mut lying = dib(2, 1, 0xFF00_0000, true, false, &[[0; 4], [0; 4]]);
        lying[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        for d in [short, lying] {
            assert!(probe_dib(d).and_then(|p| p.decode(1 << 20)).is_err());
        }
    }

    // The local JPEG budget before it moved to `craft_image_codecs::jpeg_worst_case_coefficients` (#778), kept as the oracle.
    /// Bytes of DCT coefficients a progressive JPEG's decoder keeps for the whole picture while it
    /// reads the scans: zune-jpeg holds an `i16` per coefficient of every component, in whole MCUs.
    /// 0 for a baseline JPEG, decoded an MCU row at a time. Each frame header before the first scan
    /// counts and the largest wins; headers this can't follow are charged as the costliest frame.
    fn oracle_jpeg_coefficients(bytes: &[u8]) -> u64 {
        let mut at = 2;
        let mut most = 0u64;
        loop {
            if bytes.get(at) != Some(&0xFF) {
                return oracle_worst_coefficients(bytes).max(most);
            }
            while bytes.get(at) == Some(&0xFF) {
                at += 1;
            }
            let Some(&code) = bytes.get(at) else { return oracle_worst_coefficients(bytes).max(most) };
            at += 1;
            match code {
                // Markers without a length: start of image, TEM, restarts.
                0xD8 | 0x01 | 0xD0..=0xD7 => continue,
                // End of image, start of scan: every frame header is behind.
                0xD9 | 0xDA => return most,
                _ => {}
            }
            let len = match (bytes.get(at), bytes.get(at + 1)) {
                (Some(&hi), Some(&lo)) => usize::from(u16::from_be_bytes([hi, lo])),
                _ => 0,
            };
            let Some(segment) = bytes.get(at + 2..at + len).filter(|_| len >= 2) else { return oracle_worst_coefficients(bytes).max(most) };
            // SOF2, SOF6, SOF10 and SOF14 are the progressive frames.
            if matches!(code, 0xC2 | 0xC6 | 0xCA | 0xCE) {
                let Some(held) = oracle_frame_coefficients(segment) else { return oracle_worst_coefficients(bytes).max(most) };
                most = most.max(held);
            }
            at += len;
        }
    }

    /// `oracle_jpeg_coefficients` of one progressive frame header (after its length): the components'
    /// blocks per MCU (horizontal × vertical sampling) times the MCUs that cover the picture.
    fn oracle_frame_coefficients(sof: &[u8]) -> Option<u64> {
        let height = u64::from(u16::from_be_bytes([*sof.get(1)?, *sof.get(2)?]));
        let width = u64::from(u16::from_be_bytes([*sof.get(3)?, *sof.get(4)?]));
        let n = usize::from(*sof.get(5)?);
        let sampling: Vec<(u64, u64)> = sof
            .get(6..6 + 3 * n)?
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[_, s, _]| (u64::from(s >> 4).clamp(1, 4), u64::from(s & 15).clamp(1, 4)))
            .collect();
        let (h_max, v_max) = sampling.iter().fold((1, 1), |(h, v), &(a, b)| (h.max(a), v.max(b)));
        let mcus = width.div_ceil(8 * h_max).checked_mul(height.div_ceil(8 * v_max))?;
        sampling.iter().try_fold(0u64, |sum, &(h, v)| sum.checked_add(mcus.checked_mul(2 * 64 * h * v)?))
    }

    /// The coefficients of the costliest progressive frame of the size the image crate reads from
    /// `bytes`: four components, each sampled 4 × 4, in MCUs of 32 pixels a side.
    fn oracle_worst_coefficients(bytes: &[u8]) -> u64 {
        let Some((w, h)) = dimensions(bytes) else { return 0 };
        let mcus = u64::from(w).div_ceil(32) * u64::from(h).div_ceil(32);
        mcus.saturating_mul(2 * 64 * 16 * 4)
    }

    // The local DIB wrapping before it moved to `craft_image_codecs::bmp_probe` (#778), kept as the oracle.
    /// Prepend a 14-byte `BITMAPFILEHEADER` to a normalized DIB so `craft-image-codecs` can inspect and decode it as BMP.
    fn oracle_dib_to_bmp(dib: &[u8]) -> Vec<u8> {
        let u16_at = |at: usize| dib.get(at..at + 2).and_then(|b| b.try_into().ok()).map(u16::from_le_bytes);
        let u32_at = |at: usize| dib.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
        let bi_size = u32_at(0).unwrap_or(40);
        let offset = if bi_size == 12 {
            let bpp = u16_at(10).unwrap_or(24);
            let palette = if bpp <= 8 { (1u32 << bpp) * 3 } else { 0 };
            14 + bi_size + palette
        } else {
            let bpp = u16_at(14).unwrap_or(24);
            let compression = u32_at(16).unwrap_or(0);
            let clr_used = u32_at(32).unwrap_or(0);
            let palette_entries = if clr_used != 0 {
                clr_used
            } else if bpp <= 8 {
                1u32 << bpp
            } else {
                0
            };
            let masks = if compression == 3 && bi_size >= 40 { 12 } else { 0 };
            14u32.saturating_add(bi_size).saturating_add(masks).saturating_add(palette_entries.saturating_mul(4))
        };
        let file_size = u32::try_from(14 + dib.len()).unwrap_or(u32::MAX);
        let mut bmp = Vec::with_capacity(14 + dib.len());
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&file_size.to_le_bytes());
        bmp.extend_from_slice(&[0u8; 4]);
        bmp.extend_from_slice(&offset.to_le_bytes());
        bmp.extend_from_slice(dib);
        bmp
    }

    /// A DIB with a V4 or V5 header in the layout the decoder reads. A 32-bit one whose alpha mask
    /// is set but whose compression says `BI_RGB` is marked `BI_BITFIELDS` (with the usual colour
    /// masks when it gives none), so its alpha is kept as Windows programs mean it; arboard makes the
    /// same change. Bit fields then need the colour masks after the header too, where Windows puts a
    /// copy and the decoder skips them; a DIB without that copy (arboard writes one) gets it.
    fn oracle_dib_layout(mut dib: Vec<u8>) -> Vec<u8> {
        let u32_at = |d: &[u8], at: usize| d.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
        let Some(size) = u32_at(&dib, 0).filter(|&s| s >= 108).and_then(|s| usize::try_from(s).ok()) else { return dib };
        let put = |d: &mut Vec<u8>, at: usize, v: u32| {
            if let Some(b) = d.get_mut(at..at + 4) {
                b.copy_from_slice(&v.to_le_bytes());
            }
        };
        if dib.get(14..16) == Some(&[32, 0]) && u32_at(&dib, 16) == Some(0) && u32_at(&dib, 52) == Some(0xFF00_0000) {
            put(&mut dib, 16, 3);
            if (40..52).step_by(4).all(|at| u32_at(&dib, at) == Some(0)) {
                put(&mut dib, 40, 0x00FF_0000);
                put(&mut dib, 44, 0x0000_FF00);
                put(&mut dib, 48, 0x0000_00FF);
            }
        }
        if u32_at(&dib, 16) == Some(3)
            && size <= dib.len()
            && let Some(masks) = dib.get(40..52).map(<[u8]>::to_vec)
            && dib.get(size..size + 12) != Some(masks.as_slice())
        {
            dib.splice(size..size, masks);
        }
        dib
    }

    /// The size and peak `probe_dib` reported before the cutover, as `(width, height, peak, alpha, bytes)`.
    fn oracle_probe_dib(dib: Vec<u8>) -> Result<(u32, u32, u64, bool, Vec<u8>), Refusal> {
        let dib = oracle_dib_layout(dib);
        let bmp = oracle_dib_to_bmp(&dib);
        let (width, height, native, alpha) = match inspect_raster(&bmp) {
            Ok(Some(info)) => {
                let native = u64::from(info.channels.max(1)) * u64::from(info.bits_per_sample.max(8) / 8);
                (info.width, info.height, native, matches!(info.color_type, RasterColorType::GrayAlpha | RasterColorType::Rgba))
            }
            Ok(None) => return Err(Refusal::Broken("its DIB header can't be read".into())),
            Err(CodecError::LimitExceeded(_)) => {
                let (w, h) = dib_header_dims(&dib).ok_or_else(|| Refusal::Broken("its DIB header can't be read".into()))?;
                (w, h, 4, false)
            }
            Err(e) => return Err(broken(e)),
        };
        let (width, height, peak) = sized(width, height, native, 0)?;
        Ok((width, height, peak, alpha, bmp))
    }

    /// A DIB with a header of `size` bytes (12, 40, 52, 56, 64, 108 or 124), `bpp`, `compression`
    /// and `clr_used`, followed by `tail` bytes.
    fn dib_with(size: u32, bpp: u16, compression: u32, clr_used: u32, alpha_mask: u32, tail: &[u8]) -> Vec<u8> {
        let mut d = vec![0u8; usize::try_from(size).unwrap()];
        d[0..4].copy_from_slice(&size.to_le_bytes());
        if size == 12 {
            d[4..6].copy_from_slice(&3u16.to_le_bytes());
            d[6..8].copy_from_slice(&2u16.to_le_bytes());
            d[8..10].copy_from_slice(&1u16.to_le_bytes());
            d[10..12].copy_from_slice(&bpp.to_le_bytes());
        } else {
            d[4..8].copy_from_slice(&3i32.to_le_bytes());
            d[8..12].copy_from_slice(&2i32.to_le_bytes());
            d[12..14].copy_from_slice(&1u16.to_le_bytes());
            d[14..16].copy_from_slice(&bpp.to_le_bytes());
            d[16..20].copy_from_slice(&compression.to_le_bytes());
            d[32..36].copy_from_slice(&clr_used.to_le_bytes());
            if size >= 56 {
                d[52..56].copy_from_slice(&alpha_mask.to_le_bytes());
            }
            if size >= 52 {
                for (at, m) in [(40, 0x00FF_0000u32), (44, 0x0000_FF00), (48, 0x0000_00FF)] {
                    d[at..at + 4].copy_from_slice(&m.to_le_bytes());
                }
            }
        }
        d.extend_from_slice(tail);
        d
    }

    fn crafted_dibs() -> Vec<Vec<u8>> {
        let px = [[0u8, 0, 255, 128]; 6].concat();
        let masks = [0x00u8, 0, 0xFF, 0, 0, 0xFF, 0, 0, 0xFF, 0, 0, 0];
        let mut v = Vec::new();
        for size in [12u32, 40, 52, 56, 64, 108, 124] {
            for bpp in [1u16, 4, 8, 16, 24, 32] {
                for compression in [0u32, 1, 2, 3, 6] {
                    for clr_used in [0u32, 2, 300, u32::MAX] {
                        for alpha_mask in [0u32, 0xFF00_0000] {
                            for tail in [&[][..], &px[..], &masks[..], &[&masks[..], &px[..]].concat()[..]] {
                                v.push(dib_with(size, bpp, compression, clr_used, alpha_mask, tail));
                            }
                        }
                    }
                }
            }
        }
        // Clipboard layouts: the V5 helper's three, and a lying header size.
        let q = [[0, 0, 255, 128], [255, 0, 0, 255]];
        for (bitfields, copy) in [(false, false), (true, false), (true, true)] {
            v.push(dib(2, 1, 0xFF00_0000, bitfields, copy, &q));
            v.push(dib(2, 1, 0, bitfields, copy, &q));
        }
        v.push(dib(60_000, 60_000, 0xFF00_0000, false, false, &[]));
        let mut lying = dib(2, 1, 0xFF00_0000, true, false, &q);
        lying[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        v.push(lying);
        v
    }

    // craft-image-codecs fixed two DIB behaviours after the cutover (craft-libs #2062); the oracle
    // keeps the old ones, so these predicates name the inputs where the two must differ.

    fn le32(d: &[u8], at: usize) -> Option<u32> {
        d.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
    }

    /// A 52- or 56-byte `BI_BITFIELDS` header: its masks are inside the header, so the pixel offset
    /// no longer counts 12 appended mask bytes. Returns the new, independently computed offset.
    fn v2v3_bitfields_offset(d: &[u8]) -> Option<u32> {
        let size = le32(d, 0).unwrap_or(40);
        if !matches!(size, 52 | 56) || le32(d, 16).unwrap_or(0) != 3 {
            return None;
        }
        let bpp = d.get(14..16).and_then(|b| b.try_into().ok()).map_or(24, u16::from_le_bytes);
        let clr_used = le32(d, 32).unwrap_or(0);
        let entries = if clr_used != 0 {
            clr_used
        } else if bpp <= 8 {
            1u32 << bpp
        } else {
            0
        };
        Some(14u32.saturating_add(size).saturating_add(entries.saturating_mul(4)))
    }

    /// A V4/V5 bit-fields DIB whose 12 bytes after the header equal the masks but whose payload is
    /// no longer than the pixel rows need: those bytes are pixels, not a copy, so a copy is inserted.
    /// Returns the masks the shared code inserts at `size`.
    fn exact_payload_equal_to_masks(d: &[u8]) -> Option<(usize, [u8; 12])> {
        let size = usize::try_from(le32(d, 0).filter(|&s| s >= 108)?).ok()?;
        if size > d.len() {
            return None;
        }
        let promote = d.get(14..16) == Some(&[32, 0][..]) && le32(d, 16) == Some(0) && le32(d, 52) == Some(0xFF00_0000);
        let mut masks: [u8; 12] = d.get(40..52)?.try_into().ok()?;
        if promote && masks == [0; 12] {
            masks = [0x00, 0x00, 0xFF, 0x00, 0x00, 0xFF, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x00];
        }
        if !(promote || le32(d, 16) == Some(3)) || d.get(size..size + 12) != Some(masks.as_slice()) {
            return None;
        }
        let w = u64::try_from(i32::from_le_bytes(d.get(4..8)?.try_into().ok()?)).ok()?;
        let h = u64::from(i32::from_le_bytes(d.get(8..12)?.try_into().ok()?).unsigned_abs());
        let bpp = u64::from(u16::from_le_bytes(d.get(14..16)?.try_into().ok()?));
        let need = usize::try_from(w.checked_mul(bpp)?.div_ceil(32).checked_mul(4)?.checked_mul(h)?).ok()?;
        (d.len() - size <= need).then_some((size, masks))
    }

    #[test]
    fn dib_wrapping_is_byte_equal_to_the_local_one_it_replaced() {
        let (mut n, mut v2v3, mut exact) = (0, 0, 0);
        for d in crafted_dibs() {
            // Every truncation point of the header region, then the whole.
            let cuts = (0..=d.len().min(140)).chain([d.len()]);
            for cut in cuts {
                let d = &d[..cut];
                n += 1;
                let (new, old) = (dib_to_bmp(d).unwrap(), oracle_dib_to_bmp(d));
                if let Some(offset) = v2v3_bitfields_offset(d) {
                    // New behaviour: only the offset differs, and it no longer counts the 12 mask bytes.
                    v2v3 += 1;
                    let mut expected = old;
                    expected[10..14].copy_from_slice(&offset.to_le_bytes());
                    assert_eq!(new, expected, "wrap, 52/56-byte bit fields, cut {cut}");
                } else {
                    assert_eq!(new, old, "wrap, cut {cut}");
                }
                let (new, old) = (bmp_probe::dib_layout(d.to_vec()), oracle_dib_layout(d.to_vec()));
                if let Some((size, masks)) = exact_payload_equal_to_masks(d) {
                    // New behaviour: the bytes after the header are pixels, so a mask copy is inserted.
                    exact += 1;
                    let mut expected = old;
                    expected.splice(size..size, masks);
                    assert_eq!(new, expected, "layout, exact payload equal to the masks, cut {cut}");
                } else {
                    assert_eq!(new, old, "layout, cut {cut}");
                }
            }
        }
        assert!(n > 100_000, "{n}");
        // The exclusions are small and present: a predicate that matched nothing would hide a regression.
        eprintln!("DIB corpus: {n} cases, {v2v3} excluded as 52/56-byte bit fields, {exact} as exact payload equal to the masks");
        assert!(v2v3 > 0 && exact > 0 && v2v3 + exact < n / 10, "{v2v3} {exact}");
    }

    #[test]
    fn probe_dib_is_unchanged_by_the_shared_wrapping() {
        for d in crafted_dibs() {
            for cut in [0, 4, 11, 12, 14, 40, 52, 100, 124, 130, d.len()] {
                let d = d[..cut.min(d.len())].to_vec();
                // The two DIB fixes change the bytes handed to the decoder; the wrapping test above pins
                // them, so skip those inputs here.
                if v2v3_bitfields_offset(&d).is_some() || exact_payload_equal_to_masks(&d).is_some() {
                    continue;
                }
                let new = probe_dib(d.clone());
                match (new, oracle_probe_dib(d.clone())) {
                    (Ok(p), Ok((w, h, peak, alpha, bmp))) => {
                        assert_eq!((p.width, p.height, p.peak, p.alpha), (w, h, peak, alpha), "{d:02x?}");
                        assert_eq!(&*p.bytes, bmp.as_slice());
                    }
                    (Err(a), Err(b)) => assert_eq!(a, b, "{d:02x?}"),
                    (a, b) => panic!("{d:02x?}: {:?} vs {:?}", a.map(|p| p.width), b.map(|o| o.0)),
                }
            }
        }
    }

    // The local PNG header read before it moved to `craft_image_codecs::png_probe` (#778), kept as the oracle.
    /// A PNG's width, height, the bytes a pixel its decoder gives (samples under 8 bits widened to 8,
    /// a palette to RGB, `tRNS` to an alpha channel) and whether it has transparency, from `IHDR` and
    /// the chunk headers before the image data. The decoder's own header read inflates an ICC profile
    /// (`iCCP`) up to its 512 MiB default limit, for a picture that may only be measured.
    fn oracle_png_chunks(bytes: &[u8]) -> Option<(u32, u32, u64, bool)> {
        let be = |at: usize| bytes.get(at..at.checked_add(4)?).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_be_bytes);
        // The 8-byte signature, then IHDR: length, type, width, height, bit depth, colour type.
        if bytes.get(12..16) != Some(b"IHDR".as_slice()) {
            return None;
        }
        let (width, height) = (be(16)?, be(20)?);
        let (depth, color) = (*bytes.get(24)?, *bytes.get(25)?);
        let mut trns = false;
        let mut at = 8usize;
        loop {
            let len = usize::try_from(be(at)?).ok()?;
            match bytes.get(at.checked_add(4)?..at.checked_add(8)?)? {
                b"IDAT" => break,
                b"IEND" => return None,
                b"tRNS" => trns = true,
                _ => {}
            }
            at = at.checked_add(12)?.checked_add(len)?;
        }
        let (channels, alpha) = match color {
            0 => (1 + u64::from(trns), trns),
            2 | 3 => (3 + u64::from(trns), trns),
            4 => (2, true),
            6 => (4, true),
            _ => return None,
        };
        Some((width, height, channels * if depth == 16 { 2 } else { 1 }, alpha))
    }

    /// WordCraft's WebP alpha rule before the cutover: the `VP8X` flag, nothing else.
    fn oracle_webp_alpha(bytes: &[u8]) -> bool {
        bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|b| b & 0x10 != 0)
    }

    fn new_png(b: &[u8]) -> Option<(u32, u32, u64, bool)> {
        png_probe::pixel_model(b).ok().map(|m| (m.width, m.height, u64::from(m.bytes_per_pixel()), m.has_alpha()))
    }

    /// A PNG with the given IHDR fields and chunks before a (junk) `IDAT`.
    fn png_with(width: u32, height: u32, depth: u8, color: u8, before_idat: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let chunk = |out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
            out.extend((data.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&[0; 4]);
        };
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = [width.to_be_bytes(), height.to_be_bytes()].concat();
        ihdr.extend_from_slice(&[depth, color, 0, 0, 0]);
        chunk(&mut b, b"IHDR", &ihdr);
        for (k, d) in before_idat {
            chunk(&mut b, k, d);
        }
        chunk(&mut b, b"IDAT", &[1, 2, 3]);
        chunk(&mut b, b"IEND", &[]);
        b
    }

    #[test]
    fn png_pixel_model_matches_the_local_header_read_for_every_valid_header() {
        let valid: [(u8, &[u8]); 5] = [(0, &[1, 2, 4, 8, 16]), (2, &[8, 16]), (3, &[1, 2, 4, 8]), (4, &[8, 16]), (6, &[8, 16])];
        let mut n = 0;
        for (color, depths) in valid {
            for &depth in depths {
                for (trns, icc) in [(false, false), (true, false), (true, true), (false, true)] {
                    let mut extra: Vec<(&[u8; 4], Vec<u8>)> = vec![];
                    if icc {
                        extra.push((b"iCCP", vec![0xAB; 300]));
                    }
                    if trns {
                        extra.push((b"tRNS", vec![0, 0]));
                    }
                    let b = png_with(5, 7, depth, color, &extra);
                    assert!(new_png(&b).is_some(), "colour {color} depth {depth}");
                    assert_eq!(new_png(&b), oracle_png_chunks(&b), "colour {color} depth {depth} trns {trns}");
                    // And `probe` reports what the old read gave it: the size and the peak.
                    let (w, h, native, alpha) = oracle_png_chunks(&b).unwrap();
                    let p = probe(&b).unwrap();
                    assert_eq!((p.width, p.height, p.has_alpha(), Some(p.peak_bytes())), (w, h, alpha, peak_bytes(w, h, native, 0)));
                    assert_eq!(dimensions(&b), Some((5, 7)));
                    n += 1;
                }
            }
        }
        assert_eq!(n, 4 * 15);
        // Real encoder output, every layout the image types give.
        for img in [
            DynamicImage::ImageLuma8(image::GrayImage::new(3, 2)),
            DynamicImage::ImageLumaA8(image::GrayAlphaImage::new(3, 2)),
            DynamicImage::ImageRgb8(image::RgbImage::new(3, 2)),
            DynamicImage::ImageRgba8(image::RgbaImage::new(3, 2)),
            DynamicImage::ImageRgb16(image::ImageBuffer::new(3, 2)),
            DynamicImage::ImageRgba16(image::ImageBuffer::new(3, 2)),
        ] {
            let b = encode(img, ImageFormat::Png);
            assert_eq!(new_png(&b), oracle_png_chunks(&b));
        }
    }

    /// What the old read accepted and `pixel_model` refuses is a header the decoder can't use
    /// either; `probe` then says the PNG header can't be read (`Broken`) and `dimensions` is None.
    #[test]
    fn png_pixel_model_is_stricter_only_on_headers_that_are_not_valid_pngs() {
        let ok = png_with(5, 7, 8, 2, &[]);
        let mut cases: Vec<(&str, Vec<u8>)> = vec![
            ("depth 3 for RGB", png_with(5, 7, 3, 2, &[])),
            ("depth 16 for palette", png_with(5, 7, 16, 3, &[])),
            ("depth 4 for RGBA", png_with(5, 7, 4, 6, &[])),
            ("zero width", png_with(0, 7, 8, 2, &[])),
            ("zero height", png_with(5, 0, 8, 2, &[])),
            ("width past i32::MAX", png_with(1 << 31, 1, 8, 2, &[])),
            ("height past i32::MAX", png_with(1, u32::MAX, 8, 2, &[])),
        ];
        let many: Vec<(&[u8; 4], Vec<u8>)> = (0..70_000).map(|_| (b"tEXt", Vec::new())).collect();
        cases.push(("70,000 chunks before the image data", png_with(5, 7, 8, 2, &many)));
        for (what, b) in &cases {
            assert!(oracle_png_chunks(b).is_some(), "{what}: the old read accepted it");
            assert_eq!(new_png(b), None, "{what}");
            assert_eq!(dimensions(b), None, "{what}");
            assert!(matches!(probe(b), Err(Refusal::Broken(_))), "{what}");
            assert!(!header_has_alpha(b), "{what}");
        }
        // Everything else the old read refused (no IHDR, unknown colour, a wrong IHDR length that
        // throws its chunk walk off, no image data) is still refused.
        let mut short_ihdr = ok.clone();
        short_ihdr[8..12].copy_from_slice(&12u32.to_be_bytes());
        for b in [png_with(5, 7, 8, 5, &[]), b"\x89PNG\r\n\x1a\n".to_vec(), ok[..33].to_vec(), short_ihdr] {
            assert_eq!(new_png(&b), None);
            assert_eq!(oracle_png_chunks(&b), None);
        }
        // Truncations and damage: where the new read answers, it answers as the old one did.
        let full = png_with(5, 7, 8, 6, &[(b"tRNS", vec![0]), (b"gAMA", vec![0; 4])]);
        for n in 0..=full.len() {
            if new_png(&full[..n]).is_some() {
                assert_eq!(new_png(&full[..n]), oracle_png_chunks(&full[..n]), "prefix {n}");
            }
        }
        let mut seed = 0x9e37_79b9u32;
        for _ in 0..3000 {
            let mut f = full.clone();
            for _ in 0..3 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let (i, v) = ((seed >> 8) as usize % f.len(), (seed >> 24) as u8);
                f[i] = v;
            }
            if new_png(&f).is_some() {
                assert_eq!(new_png(&f), oracle_png_chunks(&f), "{f:02x?}");
            }
        }
    }

    /// A RIFF WebP with one chunk.
    fn riff_webp(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut b = b"RIFF".to_vec();
        b.extend((4 + 8 + payload.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WEBP");
        b.extend_from_slice(kind);
        b.extend((payload.len() as u32).to_le_bytes());
        b.extend_from_slice(payload);
        b
    }

    #[test]
    fn webp_alpha_follows_vp8x_and_now_vp8l() {
        // VP8X: the flag, as before.
        for flags in [0u8, 0x10, 0x20, 0x30] {
            let mut payload = vec![flags, 0, 0, 0];
            payload.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // 1 x 1 canvas
            let b = riff_webp(b"VP8X", &payload);
            assert_eq!(webp_probe::has_alpha(&b).unwrap(), oracle_webp_alpha(&b), "flags {flags:#x}");
            assert_eq!(oracle_webp_alpha(&b), flags & 0x10 != 0);
        }
        // A bare lossless picture (VP8L) says so in its header: 1 x 1, `alpha_is_used` (bit 28).
        let with = riff_webp(b"VP8L", &[0x2f, 0, 0, 0, 0x10, 0, 0, 0]);
        let without = riff_webp(b"VP8L", &[0x2f, 0, 0, 0, 0x00, 0, 0, 0]);
        assert!(!oracle_webp_alpha(&with), "the old rule never saw it");
        assert!(webp_probe::has_alpha(&with).unwrap());
        assert!(!webp_probe::has_alpha(&without).unwrap());
        // A real encoder's lossless RGBA WebP.
        let enc = encode(image::RgbaImage::from_pixel(4, 4, image::Rgba([9, 8, 7, 100])), ImageFormat::WebP);
        assert_eq!(probe(&enc).unwrap().has_alpha(), webp_probe::has_alpha(&enc).unwrap());
        // Lossy VP8 never has alpha; and input that isn't a RIFF WebP reads as none, as before.
        assert!(!webp_probe::has_alpha(&riff_webp(b"VP8 ", &[0; 10])).unwrap());
        for junk in [&b"not a webp at all"[..], b"", b"RIFF", b"RIFF\0\0\0\0WEBPVP8L"] {
            assert!(!webp_probe::has_alpha(junk).unwrap_or(false));
        }
    }
}
