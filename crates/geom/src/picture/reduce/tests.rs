//! Tests of the reduced decode. They use only `craft-image-codecs` and `std`, so they move to
//! craft-libs with the module.

use craft_image_codecs::{
    ChannelLayout, CodecError, DecodeOptions, EncodeOptions, Format, Image, JpegFormat, Limits, SampleType, TiffCompression, decode_with, encode,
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
