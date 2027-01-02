//! The JPEGs [`craft_image_codecs::JpegBands`] can't take (progressive, 12-bit, arithmetic-coded,
//! turned by their EXIF orientation): decoded at 1/2, 1/4 or 1/8 from their coefficients with
//! [`craft_jpeg::decode_reduced`], then averaged to the exact size.
//!
//! The header is read here rather than with the JPEG codec's `scan_metadata`, because charging
//! the decode needs each component's sampling factors.
//!
//! [`check_scan_data`], [`craft_image`] and [`craft_jpeg_error`] stand in for image-codecs' own,
//! which are private at the craft-libs rev WordCraft builds with; the craft-libs copy of this
//! file uses those.

use craft_image_codecs::jpeg_probe::{JpegVisit, strict_exif_orientation, walk_jpeg_segments};
use craft_image_codecs::{ChannelLayout, CodecError, DecodeOptions, DecodeWarning, Format, Image, SampleType};

use super::bands::{BoxAccumulator, conversion_bytes, profile, to_rgba8, turn_bytes, upright};
use super::{charge, source_limits, stored};

/// Width, height, sample precision (bits) and each component's sampling factors (horizontal,
/// vertical).
type Frame = (u32, u32, u8, Vec<(u32, u32)>);

/// What the marker segments before the first scan say.
#[derive(Default)]
struct Header<'a> {
    frame: Option<Frame>,
    adobe_marker: bool,
    adobe_transform: Option<u8>,
    /// `ICC_PROFILE` chunks by their sequence number, borrowed from the file until they are joined.
    icc: Vec<(u8, u8, &'a [u8])>,
}

fn header(bytes: &[u8]) -> Header<'_> {
    let mut hd = Header::default();
    let _ = walk_jpeg_segments(bytes, |marker, _, seg| {
        match marker {
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) && hd.frame.is_none() && seg.len() >= 6 => {
                let height = u32::from(u16::from_be_bytes([seg[1], seg[2]]));
                let width = u32::from(u16::from_be_bytes([seg[3], seg[4]]));
                let comps = seg.get(6..).unwrap_or_default().as_chunks::<3>().0.iter().take(usize::from(seg[5]));
                // Sampling factors as the decoder clamps them.
                let sampling = comps.map(|c| (u32::from(c[1] >> 4).clamp(1, 4), u32::from(c[1] & 15).clamp(1, 4))).collect();
                hd.frame = Some((width, height, seg[0], sampling));
            }
            0xEE if seg.starts_with(b"Adobe") => {
                hd.adobe_marker = true;
                hd.adobe_transform = seg.get(11).copied();
            }
            0xE2 if seg.starts_with(b"ICC_PROFILE\0") && seg.len() >= 14 => {
                hd.icc.push((seg[12], seg[13], &seg[14..]));
            }
            _ => {}
        }
        Ok(JpegVisit::Continue)
    });
    hd
}

/// The ICC profile its chunks make, when every chunk is there once.
fn icc(mut chunks: Vec<(u8, u8, &[u8])>) -> Option<Vec<u8>> {
    chunks.sort_by_key(|c| c.0);
    let count = chunks.first()?.1;
    let complete = chunks.len() == usize::from(count) && chunks.iter().enumerate().all(|(i, c)| usize::from(c.0) == i + 1 && c.1 == count);
    complete.then(|| chunks.iter().flat_map(|c| c.2).copied().collect())
}

/// Bytes craft-jpeg holds together while it decodes a `width` × `height` frame of `precision`-bit
/// samples at `1 / 2^shrink`: for every block of every component (padded to whole MCUs) 64
/// four-byte coefficients and an `n` × `n` plane of four-byte samples (`n` = 8 >> `shrink`), a
/// column and a row map for upsampling each component, and the output (two bytes a sample past
/// eight bits, copied once more into the image).
fn render_bytes(width: u32, height: u32, precision: u8, sampling: &[(u32, u32)], shrink: u8) -> u64 {
    let hmax = sampling.iter().map(|s| s.0).max().unwrap_or(1);
    let vmax = sampling.iter().map(|s| s.1).max().unwrap_or(1);
    let mcux = u64::from(width.div_ceil(8 * hmax));
    let mcuy = u64::from(height.div_ceil(8 * vmax));
    let n = 8u64 >> shrink;
    let (rw, rh) = (u64::from(width.div_ceil(1 << shrink)), u64::from(height.div_ceil(1 << shrink)));
    let maps = (rw + rh).saturating_mul(std::mem::size_of::<(usize, usize, f32)>() as u64);
    let per_block = 256 + n * n * 4;
    let components: u64 =
        sampling.iter().map(|&(h, v)| (mcux * u64::from(h) * mcuy * u64::from(v)).saturating_mul(per_block).saturating_add(maps)).sum();
    let output = (rw * rh).saturating_mul(sampling.len() as u64);
    let output = if precision > 8 { output.saturating_mul(4) } else { output };
    components.saturating_add(output)
}

/// Most pixels one byte of a cut scan may account for, as image-codecs' JPEG decoder counts them.
const MAX_PIXELS_PER_BYTE: u64 = 2048;

/// Refuses scan data craft-jpeg shouldn't be given, as image-codecs' JPEG decoder does (it sizes
/// its buffers from the frame header before it reads a scan): no data after the first scan's
/// header, or a scan cut before its end marker that is too short for a `w` × `h` frame; then
/// whether the file ends before its end-of-image marker, which that decoder warns of.
fn check_scan_data(bytes: &[u8], w: u32, h: u32) -> Result<bool, CodecError> {
    let bad = |m: &str| CodecError::Malformed { format: Format::Jpeg, message: m.into() };
    // The first scan's header follows the last segment the walk visits.
    let mut end = 2;
    let _ = walk_jpeg_segments(bytes, |_, span, _| {
        end = span.end;
        Ok(JpegVisit::Continue)
    });
    let rest = bytes.get(end..).unwrap_or_default();
    let scan = match rest.iter().position(|&b| b != 0xFF) {
        Some(i) if rest[i] == 0xDA => {
            let len = rest.get(i + 1..i + 3).map_or(0, |l| usize::from(u16::from_be_bytes([l[0], l[1]])));
            rest.get(i + 1 + len..).unwrap_or_default()
        }
        _ => &[],
    };
    let eoi = end_marker(scan);
    let complete = eoi.is_some();
    let scan_bytes = eoi.unwrap_or(scan.len()) as u64;
    if scan_bytes == 0 {
        return Err(bad("the file has no scan data"));
    }
    if !complete && u64::from(w) * u64::from(h) / MAX_PIXELS_PER_BYTE > scan_bytes {
        return Err(bad("the truncated scan is too short for the frame it declares"));
    }
    Ok(!complete)
}

/// Where the end-of-image marker starts in `scan` (the data from the first scan on): coded bytes
/// stuff every FF, restart markers and fill bytes come inside it, and the marker segments between
/// scans (tables, comments, the next scan's header) are stepped over by their length, so an FF D9
/// in one of them isn't taken for it. None when the file ends first.
fn end_marker(scan: &[u8]) -> Option<usize> {
    let mut i = 0;
    loop {
        let at = i + scan.get(i..)?.iter().position(|&b| b == 0xFF)?;
        match *scan.get(at + 1)? {
            0xD9 => return Some(at),
            0xFF => i = at + 1,
            0x00 | 0xD0..=0xD7 => i = at + 2,
            _ => i = at + 2 + usize::from(u16::from_be_bytes([*scan.get(at + 2)?, *scan.get(at + 3)?])),
        }
    }
}

fn craft_jpeg_error(e: craft_jpeg::Error) -> CodecError {
    match e {
        craft_jpeg::Error::Unsupported(reason) => CodecError::Unsupported { format: Format::Jpeg, reason },
        craft_jpeg::Error::LimitExceeded(m) => CodecError::LimitExceeded(m),
        e => CodecError::Malformed { format: Format::Jpeg, message: e.to_string() },
    }
}

/// craft-jpeg's samples as an [`Image`]: grey, RGB or CMYK by `components`.
fn craft_image(width: u32, height: u32, components: u8, samples: craft_jpeg::Samples, adobe_marker: bool) -> Result<Image, CodecError> {
    let layout = match components {
        1 => ChannelLayout::Gray,
        3 => ChannelLayout::Rgb,
        4 => ChannelLayout::Cmyk,
        n => return Err(CodecError::Unsupported { format: Format::Jpeg, reason: format!("{n} components") }),
    };
    // craft-jpeg undoes Adobe's CMYK inversion whether or not the file has an Adobe marker; one
    // without holds its ink amounts directly (as image-codecs reads it).
    let invert = !adobe_marker && layout == ChannelLayout::Cmyk;
    match samples {
        craft_jpeg::Samples::U8(mut px) => {
            if invert {
                px.iter_mut().for_each(|v| *v = 255 - *v);
            }
            Image::from_raw(width, height, layout, SampleType::U8, px)
        }
        craft_jpeg::Samples::U16(mut px) => {
            if invert {
                px.iter_mut().for_each(|v| *v = 65535 - *v);
            }
            Image::from_u16(width, height, layout, &px)
        }
    }
}

/// The JPEG reduced to `target` (upright unless the options keep the orientation) and the
/// shrink it was decoded at; None when it can't be decoded at half its size or less.
pub(super) fn reduced(bytes: &[u8], target: (u32, u32), opts: &DecodeOptions) -> Result<Option<(Image, u8)>, CodecError> {
    let hd = header(bytes);
    let Some((width, height, precision, sampling)) = hd.frame else { return Ok(None) };
    let l = &opts.limits;
    if width > l.max_width || height > l.max_height || u64::from(width) * u64::from(height) > l.max_pixels {
        return Err(CodecError::LimitExceeded(format!("{width} × {height} pixels is past the limits")));
    }
    let o = if opts.keep_orientation { 1 } else { strict_exif_orientation(bytes) };
    let (tw, th) = stored(target, o);
    let fits = |s: u8| width.div_ceil(1 << s) >= tw && height.div_ceil(1 << s) >= th;
    let Some(shrink) = (1..=craft_jpeg::MAX_SHRINK).rev().find(|&s| fits(s)) else { return Ok(None) };
    // Refused as the whole decoder refuses it: no scan data, or a cut scan too short for its frame;
    // and cut where it would say so.
    let cut = check_scan_data(bytes, width, height)?;
    // craft-jpeg checks its limits as if it decoded the whole picture, and allocates every
    // block's coefficients as it reads the frame. What it holds is charged here against the
    // caller's limit before it is given the file.
    let (rw, rh) = (width.div_ceil(1 << shrink), height.div_ceil(1 << shrink));
    let render = render_bytes(width, height, precision, &sampling, shrink);
    let layout = match sampling.len() {
        1 => ChannelLayout::Gray,
        4 => ChannelLayout::Cmyk,
        _ => ChannelLayout::Rgb,
    };
    let sample = if precision > 8 { SampleType::U16 } else { SampleType::U8 };
    let converted = conversion_bytes(u64::from(rw) * u64::from(rh), layout, sample);
    let held = BoxAccumulator::bytes((rw, rh), (tw, th)).unwrap_or(u64::MAX);
    let icc = profile(layout, icc(hd.icc));
    let profile_bytes = icc.as_ref().map_or(0, Vec::len) as u64;
    let all = [converted, held, turn_bytes((tw, th), o), profile_bytes].into_iter().fold(render, u64::saturating_add);
    charge(all, l, "reducing the JPEG")?;
    let mut lim = craft_jpeg::Limits::default();
    lim.max_pixels = l.max_pixels;
    lim.max_alloc = source_limits(l).max_alloc;

    let d = craft_jpeg::decode_reduced(bytes, &lim, hd.adobe_transform, shrink).map_err(craft_jpeg_error)?;
    let damaged = d.damaged || cut;
    let img = craft_image(d.width, d.height, d.components, d.samples, hd.adobe_marker)?;
    let layout = img.layout();
    let mut acc = BoxAccumulator::new((img.width(), img.height()), (tw, th), layout.without_alpha())?;
    acc.add(0, &to_rgba8(img.data(), img.width(), img.height(), (layout, img.sample_type()))?)?;
    drop(img);
    let mut out = acc.finish()?.with_icc(icc);
    if damaged {
        out.warnings.push(DecodeWarning::Truncated { format: Format::Jpeg });
    }
    upright(out, o, opts).map(|img| Some((img, shrink)))
}
