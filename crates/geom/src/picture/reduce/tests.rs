//! Tests of the reduced decode. They use only `craft-image-codecs` and `std`, so they move to
//! craft-libs with the module.

use craft_image_codecs::{
    ChannelLayout, CodecError, DecodeOptions, DecodeWarning, EncodeOptions, Format, Image, JpegFormat, Limits, SampleType, TiffCompression,
    decode_with, encode,
};

use super::{Route, decode_reduced};

fn opts(limits: Limits) -> DecodeOptions {
    DecodeOptions { limits, keep_orientation: true }
}

/// A smooth picture (JPEG keeps it closely) of `w` × `h`, with alpha falling across it when `alpha`.
fn picture(w: u32, h: u32, alpha: bool) -> Image {
    let layout = if alpha { ChannelLayout::Rgba } else { ChannelLayout::Rgb };
    let mut px = Vec::new();
    for y in 0..h {
        for x in 0..w {
            px.extend([x * 255 / w, y * 255 / h, (x + y) * 255 / (w + h)].map(|v| v as u8));
            if alpha {
                px.push((255 - x * 200 / w) as u8);
            }
        }
    }
    Image::from_u8(w, h, layout, px).unwrap()
}

fn encoded(img: &Image, format: Format, tweak: impl FnOnce(&mut EncodeOptions)) -> Vec<u8> {
    let mut o = EncodeOptions { jpeg_quality: 95, tiff_compression: TiffCompression::Lzw, ..EncodeOptions::default() };
    tweak(&mut o);
    encode(img, format, &o).unwrap()
}

/// `img` averaged to `tw` × `th` the plain way, target pixel by target pixel, as 8-bit RGBA.
fn averaged(img: &Image, tw: u32, th: u32) -> Vec<[f64; 4]> {
    let rgba = img.to_rgba8();
    let (sw, sh) = img.dimensions();
    let mut out = Vec::new();
    for ty in 0..th {
        for tx in 0..tw {
            let ys = (ty * sh).div_ceil(th)..((ty + 1) * sh).div_ceil(th);
            let xs = (tx * sw).div_ceil(tw)..((tx + 1) * sw).div_ceil(tw);
            let mut sum = [0.0; 5];
            for y in ys {
                for x in xs.clone() {
                    let p = &rgba[(y * sw + x) as usize * 4..][..4];
                    let a = f64::from(p[3]);
                    sum = [sum[0] + f64::from(p[0]) * a, sum[1] + f64::from(p[1]) * a, sum[2] + f64::from(p[2]) * a, sum[3] + a, sum[4] + 1.0];
                }
            }
            let a = sum[3].max(1.0);
            out.push([sum[0] / a, sum[1] / a, sum[2] / a, sum[3] / sum[4]]);
        }
    }
    out
}

/// The largest difference of a sample between `reduced` and `expected`.
fn difference(reduced: &Image, expected: &[[f64; 4]]) -> f64 {
    let rgba = reduced.to_rgba8();
    let data = &rgba;
    expected.iter().enumerate().flat_map(|(i, e)| (0..4).map(move |c| (f64::from(data[i * 4 + c]) - e[c]).abs())).fold(0.0, f64::max)
}

/// Each route gives what decoding the whole picture and averaging it gives, at a halving and at
/// an uneven size.
#[test]
fn each_route_matches_the_whole_picture_averaged() {
    let rgb = picture(300, 200, false);
    let rgba = picture(300, 200, true);
    let grey = rgb.convert(ChannelLayout::Gray, SampleType::U8);
    let cases = [
        ("grey PNG", encoded(&grey, Format::Png, |_| {}), Route::Banded, 1.0),
        ("PNG", encoded(&rgba, Format::Png, |_| {}), Route::Banded, 1.0),
        ("TIFF", encoded(&rgb, Format::Tiff, |_| {}), Route::Banded, 1.0),
        ("baseline JPEG", encoded(&rgb, Format::Jpeg, |_| {}), Route::Banded, 3.0),
        ("progressive JPEG", encoded(&rgb, Format::Jpeg, |o| o.jpeg_format = JpegFormat::Progressive), Route::JpegReduced { shrink: 1 }, 6.0),
    ];
    for (name, bytes, route, tolerance) in cases {
        let whole = decode_with(&bytes, &opts(Limits::default())).unwrap();
        for (tw, th) in [(150, 100), (97, 61)] {
            let r = decode_reduced(&bytes, tw, th, &opts(Limits::default())).unwrap().unwrap_or_else(|| panic!("{name}: no route"));
            assert_eq!(r.image.dimensions(), (tw, th), "{name}");
            if (tw, th) == (150, 100) {
                assert_eq!(r.route, route, "{name}");
            }
            assert_eq!(r.image.layout().has_alpha(), whole.layout().has_alpha(), "{name}: alpha kept only where there is some");
            assert_eq!(r.image.layout().is_gray(), whole.layout().is_gray(), "{name}: grey stays grey");
            let d = difference(&r.image, &averaged(&whole, tw, th));
            assert!(d <= tolerance, "{name} at {tw} × {th}: off by {d}");
        }
    }
}

/// A picture whose whole decode is refused by a limit reduces within the same limit: only the
/// output and a band are held. A reduced size past the limit is still refused.
#[test]
fn a_picture_too_large_to_decode_whole_reduces_within_a_small_limit() {
    let big = picture(2048, 2048, true);
    let small = Limits { max_alloc: 4 << 20, ..Limits::default() };
    for (name, bytes) in [("PNG", encoded(&big, Format::Png, |_| {})), ("TIFF", encoded(&big, Format::Tiff, |_| {}))] {
        assert!(matches!(decode_with(&bytes, &opts(small)), Err(CodecError::LimitExceeded(_))), "{name}: too large to decode whole");
        let r = decode_reduced(&bytes, 256, 256, &opts(small)).unwrap().unwrap();
        assert_eq!(r.image.dimensions(), (256, 256), "{name}");
        let e = decode_reduced(&bytes, 2048, 2048, &opts(small)).unwrap_err();
        assert!(matches!(e, CodecError::LimitExceeded(_)), "{name}: {e}");
    }
}

/// Fully transparent pixels count for nothing in the colour they sit beside, whatever colour
/// they hold.
#[test]
fn transparent_pixels_lend_no_colour() {
    let px = [[255, 0, 0, 255], [0, 255, 0, 0]].repeat(4).concat();
    let img = Image::from_u8(4, 2, ChannelLayout::Rgba, px).unwrap();
    let r = decode_reduced(&encoded(&img, Format::Png, |_| {}), 1, 1, &opts(Limits::default())).unwrap().unwrap();
    let p = r.image.data();
    assert!(p[0] == 255 && p[1] == 0, "red, no green: {p:?}");
    assert!(p[3] > 0 && p[3] < 255, "half covered: {p:?}");
}

/// The JPEG with an EXIF orientation that turns it a quarter, as a camera writes it.
fn turned_jpeg(img: &Image) -> Vec<u8> {
    let jpeg = encoded(img, Format::Jpeg, |_| {});
    // APP1 "Exif": a little-endian TIFF header and one entry, Orientation (0x0112) = 6.
    let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec();
    let len = u16::try_from(exif.len() + 2).unwrap().to_be_bytes();
    exif.splice(0..0, [0xFF, 0xE1, len[0], len[1]]);
    [&jpeg[..2], &exif, &jpeg[2..]].concat()
}

/// A JPEG turned by its orientation comes out upright, at the upright size asked for, unless the
/// options keep it as stored.
#[test]
fn a_turned_jpeg_comes_upright() {
    let bytes = turned_jpeg(&picture(64, 32, false));
    let upright = DecodeOptions { keep_orientation: false, ..DecodeOptions::default() };
    let r = decode_reduced(&bytes, 16, 32, &upright).unwrap().unwrap();
    assert_eq!(r.image.dimensions(), (16, 32), "the sides swap");
    assert_eq!(r.route, Route::JpegReduced { shrink: 1 });
    let whole = decode_with(&bytes, &upright).unwrap();
    assert!(difference(&r.image, &averaged(&whole, 16, 32)) <= 6.0, "turned the way the whole decode turns it");
    let kept = decode_reduced(&bytes, 32, 16, &opts(Limits::default())).unwrap().unwrap();
    assert_eq!(kept.image.dimensions(), (32, 16), "as stored");
}

/// The pictures with no route say so, for the caller to decode them whole.
#[test]
fn a_picture_without_a_route_is_left_to_the_whole_decode() {
    let img = picture(40, 30, false);
    for (name, bytes) in [
        ("interlaced PNG", encoded(&img, Format::Png, |o| o.png_interlaced = true)),
        ("BMP", encoded(&img, Format::Bmp, |_| {})),
        ("JPEG at its own size", encoded(&img, Format::Jpeg, |o| o.jpeg_format = JpegFormat::Progressive)),
    ] {
        let size = if name.starts_with("JPEG") { (39, 30) } else { (20, 15) };
        assert!(decode_reduced(&bytes, size.0, size.1, &opts(Limits::default())).unwrap().is_none(), "{name}");
    }
}

/// A target past any real size is refused by the charge, not by an overflow, also when the
/// picture is turned.
#[test]
fn a_target_past_any_size_is_refused() {
    let exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    let turned = with_chunk_at_end(&encoded(&picture(64, 32, false), Format::Png, |_| {}), b"eXIf", exif);
    let upright = DecodeOptions { keep_orientation: false, ..DecodeOptions::default() };
    assert!(decode_reduced(&turned, u32::MAX, u32::MAX, &upright).is_err());
}

/// An interlaced PNG larger than the limit allows whole has no route either: it isn't refused
/// before the route is known.
#[test]
fn an_interlaced_png_past_the_limit_is_left_to_the_whole_decode() {
    let bytes = encoded(&picture(40, 30, false), Format::Png, |o| o.png_interlaced = true);
    let small = Limits { max_alloc: 2 << 10, ..Limits::default() };
    let r = decode_reduced(&bytes, 20, 15, &opts(small));
    assert!(matches!(r, Ok(None)), "{:?}", r.map(|r| r.map(|r| r.route)));
}

/// Cut and damaged files end in an error or a picture, never a panic.
#[test]
fn damaged_pictures_do_not_panic() {
    let rgb = picture(48, 40, false);
    let files = [
        encoded(&picture(48, 40, true), Format::Png, |_| {}),
        encoded(&rgb, Format::Tiff, |_| {}),
        encoded(&rgb, Format::Jpeg, |_| {}),
        encoded(&rgb, Format::Jpeg, |o| o.jpeg_format = JpegFormat::Progressive),
        turned_jpeg(&rgb),
    ];
    for file in files {
        for cut in (1..file.len()).step_by(7) {
            let _ = decode_reduced(&file[..cut], 12, 10, &opts(Limits::default()));
        }
        for at in (0..file.len()).step_by(5) {
            let mut bad = file.clone();
            bad[at] ^= 0x5A;
            let _ = decode_reduced(&bad, 12, 10, &opts(Limits::default()));
        }
    }
}

/// The CRC-32 a PNG chunk ends with, bit by bit.
fn crc32(bytes: Vec<u8>) -> u32 {
    !bytes.iter().fold(!0u32, |c, &b| (0..8).fold(c ^ u32::from(b), |c, _| if c & 1 == 1 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 }))
}

/// `png` with a chunk of `kind` holding `data` just before its `IEND`, after the pixels.
fn with_chunk_at_end(png: &[u8], kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let (body, iend) = png.split_at(png.len() - 12);
    let crc = crc32([kind.as_slice(), data].concat());
    let len = u32::try_from(data.len()).unwrap().to_be_bytes();
    [body, &len, kind, data, &crc.to_be_bytes(), iend].concat()
}

/// A PNG turned a quarter by an `eXIf` after its pixels comes upright at a size that fits only
/// once it is turned, in one pass.
#[test]
fn a_png_turned_by_a_late_exif_comes_upright() {
    let exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    let bytes = with_chunk_at_end(&encoded(&picture(64, 32, false), Format::Png, |_| {}), b"eXIf", exif);
    let upright = DecodeOptions { keep_orientation: false, ..DecodeOptions::default() };
    let r = decode_reduced(&bytes, 16, 64, &upright).unwrap().unwrap();
    assert_eq!(r.image.dimensions(), (16, 64), "64 is taller than the stored 32");
    let whole = decode_with(&bytes, &upright).unwrap();
    assert!(difference(&r.image, &averaged(&whole, 16, 64)) <= 1.0, "turned the way the whole decode turns it");
}

/// A JPEG that ends before its scan holds any data is refused before anything is decoded, as the
/// whole decoder refuses it; one cut inside its data says so.
#[test]
fn a_cut_jpeg_is_refused_or_says_it_was_cut() {
    let progressive = encoded(&picture(64, 32, false), Format::Jpeg, |o| o.jpeg_format = JpegFormat::Progressive);
    let sos = progressive.windows(2).position(|m| m == [0xFF, 0xDA]).unwrap();
    let header_end = sos + 2 + usize::from(u16::from_be_bytes([progressive[sos + 2], progressive[sos + 3]]));
    assert!(decode_reduced(&progressive[..header_end], 16, 8, &opts(Limits::default())).is_err());
    // Every scan there but the end-of-image marker: cut, as the whole decoder says.
    let no_eoi = progressive.strip_suffix(&[0xFF, 0xD9]).unwrap();
    let r = decode_reduced(no_eoi, 16, 8, &opts(Limits::default())).unwrap().unwrap();
    assert!(r.image.warnings.iter().any(|w| matches!(w, DecodeWarning::Truncated { .. })), "{:?}", r.image.warnings);
    // Nor is it whole when an end marker's bytes come inside a segment after the scans.
    let fake_end = [no_eoi, &[0xFF, 0xFE, 0x00, 0x05, 0xFF, 0xD9, 0x00][..]].concat();
    let r = decode_reduced(&fake_end, 16, 8, &opts(Limits::default())).unwrap().unwrap();
    assert!(r.image.warnings.iter().any(|w| matches!(w, DecodeWarning::Truncated { .. })), "{:?}", r.image.warnings);

    let baseline = encoded(&picture(300, 200, false), Format::Jpeg, |_| {});
    let cut = &baseline[..baseline.len() * 7 / 10];
    let r = decode_reduced(cut, 150, 100, &opts(Limits::default())).unwrap().unwrap();
    assert!(r.image.warnings.iter().any(|w| matches!(w, DecodeWarning::Truncated { .. })), "{:?}", r.image.warnings);
}

/// An RGBA8 band is averaged where it is, with no converted copy: a TIFF stored as one strip
/// reduces within little more than that strip.
#[test]
fn an_rgba8_tiff_strip_is_not_charged_a_converted_copy() {
    let bytes = encoded(&picture(64, 64, true), Format::Tiff, |o| o.tiff_compression = TiffCompression::None);
    let strip = 64 * 64 * 4;
    let r = decode_reduced(&bytes, 8, 8, &opts(Limits { max_alloc: strip + strip / 4, ..Limits::default() }));
    assert!(matches!(r, Ok(Some(_))), "{r:?}");
}

/// The least `max_alloc` (to the nearest KiB above) `bytes` reduces to 16 × 12 within.
fn least_limit(bytes: &[u8]) -> u64 {
    let (mut low, mut high) = (0, 1 << 20);
    while high - low > 1 {
        let mid = (low + high) / 2;
        let limits = Limits { max_alloc: mid << 10, ..Limits::default() };
        if matches!(decode_reduced(bytes, 16, 12, &opts(limits)), Ok(Some(_))) { high = mid } else { low = mid }
    }
    high << 10
}

/// On every route what the picture keeps of the file, or the decoder holds beside the output, is
/// counted against the limit: a JPEG's or
/// TIFF's colour profile, an EXIF block after a PNG's pixels, and its text.
#[test]
fn what_is_held_of_the_file_counts_against_the_limit() {
    let plain = picture(64, 48, false);
    let noise: Vec<u8> = (0..1u32 << 20).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let profiled = plain.clone().with_icc(Some(noise.clone()));
    let progressive = |o: &mut EncodeOptions| o.jpeg_format = JpegFormat::Progressive;
    let png = encoded(&plain, Format::Png, |_| {});
    for (name, without, with) in [
        ("PNG, late EXIF", png.clone(), with_chunk_at_end(&png, b"eXIf", &noise)),
        ("PNG, text", png.clone(), with_chunk_at_end(&png, b"tEXt", &[b"Comment\0", &[b'a'; 1 << 20][..]].concat())),
        ("TIFF", encoded(&plain, Format::Tiff, |_| {}), encoded(&profiled, Format::Tiff, |_| {})),
        ("baseline JPEG", encoded(&plain, Format::Jpeg, |_| {}), encoded(&profiled, Format::Jpeg, |_| {})),
        ("progressive JPEG", encoded(&plain, Format::Jpeg, progressive), encoded(&profiled, Format::Jpeg, progressive)),
    ] {
        let (without, with) = (least_limit(&without), least_limit(&with));
        assert!(with >= without + noise.len() as u64, "{name}: {with} with a block of {}, {without} without", noise.len());
    }
}
