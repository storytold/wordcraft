//! Picture Format › Size › Reduce Picture Size (`picture.reduce`, `picture.tooLarge`). These rely
//! on the default picture memory limit, so they hold the lock the tests that change it hold.

use serde_json::json;
use wordcraft_engine::Session;
use wordcraft_engine::cmd::insert::base64_encode;

use crate::picture_memory::LIMIT;

fn session_with(picture: &[u8]) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": base64_encode(picture)})).unwrap();
    s
}

/// The bytes of the document's one picture.
fn picture_bytes(s: &Session) -> Vec<u8> {
    let (_, o) = wordcraft_engine::cmd::objects::selected(s).unwrap();
    let wordcraft_doc::para::InlineObject::Image { media, .. } = o else { panic!("not a picture") };
    s.doc.media[&media].to_vec()
}

fn too_large_count(s: &mut Session) -> u64 {
    s.run("picture.tooLarge", &json!({})).unwrap()["count"].as_u64().unwrap()
}

/// A grey PNG whose decode passes the default limit (8 bytes a pixel at its peak), with pixels
/// varied enough to be a plausible PNG.
fn too_large_png() -> Vec<u8> {
    let (w, h) = (8200, 8200);
    let img = image::GrayImage::from_fn(w, h, |x, y| image::Luma([((x * 31 + y * 17) ^ (x.wrapping_mul(y) >> 7)) as u8]));
    wordcraft_geom::picture::encode_png(&image::DynamicImage::ImageLuma8(img)).unwrap()
}

/// A picture over the limit is listed as too large, comes down to the largest size that shows,
/// without being decoded whole, and comes back with Reset Picture.
#[test]
fn a_picture_too_large_to_show_reduces_to_one_that_shows() {
    let _held = LIMIT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = session_with(&too_large_png());
    let listed = s.run("picture.tooLarge", &json!({})).unwrap();
    assert_eq!(listed["count"], 1, "{listed}");
    assert_eq!(listed["pictures"][0]["raisable"], true, "raising the limit would show it too: {listed}");

    let r = s.run("picture.reduce", &json!({"fit": true})).unwrap();
    let done = &r["reduced"][0];
    assert_eq!(done["route"], "banded", "read a band at a time: {r}");
    assert!(done["to"][0].as_u64() < done["from"][0].as_u64(), "{r}");
    let shrunk = picture_bytes(&s);
    assert!(wordcraft_geom::picture::probe(&shrunk).unwrap().fits(wordcraft_geom::decode_budget()), "it shows now");
    assert_eq!(too_large_count(&mut s), 0);

    s.run("picture.reset", &json!({})).unwrap();
    assert_eq!(too_large_count(&mut s), 1, "Reset Picture brings the original back");
}

/// A picture too large to show only for its 16 bits a sample (it would show at 8) has a smaller
/// size to show at, not its own: its reduced copy is 8-bit.
#[test]
fn a_picture_too_large_for_its_bit_depth_has_a_smaller_size_that_shows() {
    let _held = LIMIT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = session_with(&crate::picture_memory::header_only_png_with(7000, 7000, 16, 6));
    let listed = s.run("picture.tooLarge", &json!({})).unwrap();
    let side = |k: &str, i: usize| u32::try_from(listed["pictures"][0][k][i].as_u64().unwrap()).unwrap();
    assert!(side("fit", 0) < side("pixels", 0) && side("fit", 1) < side("pixels", 1), "{listed}");
    assert!(wordcraft_geom::decode_fits(side("fit", 0), side("fit", 1), wordcraft_geom::decode_budget()), "{listed}");
}

/// A JPEG that shows starts at print resolution at its size on the page, stays a JPEG and takes
/// fewer bytes; at its own size nothing changes.
#[test]
fn a_jpeg_reduces_to_print_resolution_and_stays_a_jpeg() {
    let _held = LIMIT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let img = image::RgbImage::from_fn(1600, 1200, |x, y| image::Rgb([(x / 7) as u8, (y / 5) as u8, ((x + y) / 11) as u8]));
    let jpeg = wordcraft_geom::picture::encode_jpeg(img.as_raw(), 1600, 1200, 90).unwrap();
    let mut s = session_with(&jpeg);
    s.run("picture.size", &json!({"width": 144})).unwrap();

    let same = s.run("picture.reduce", &json!({"ratio": 1})).unwrap();
    assert_eq!((same["unchanged"].as_u64(), picture_bytes(&s) == jpeg), (Some(1), true), "{same}");

    let r = s.run("picture.reduce", &json!({})).unwrap();
    let done = &r["reduced"][0];
    let ppi = done["to"][0].as_f64().unwrap() / 2.0;
    assert!((ppi - f64::from(wordcraft_engine::cmd::objects::PRINT_PPI)).abs() <= 1.0, "two inches wide at print resolution: {r}");
    let out = picture_bytes(&s);
    assert!(out.starts_with(&[0xFF, 0xD8]), "still a JPEG");
    assert!(out.len() < jpeg.len(), "fewer bytes: {r}");
}

/// A picture over the limit in a format that can only be decoded whole is refused, with a hint,
/// and the document is left as it was.
#[test]
fn a_picture_that_can_only_be_decoded_whole_is_refused_and_left_as_it_was() {
    let _held = LIMIT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = session_with(&header_only_gif(8200, 8200));
    let before = picture_bytes(&s);
    let e = s.run("picture.reduce", &json!({"fit": true})).unwrap_err().to_string();
    assert!(e.contains("raise the limit"), "{e}");
    assert_eq!(picture_bytes(&s), before);
    let e = s.run("picture.reduce", &json!({"ratio": "half"})).unwrap_err().to_string();
    assert!(e.contains("ratio"), "{e}");
}

/// A GIF that declares `w` × `h` pixels and holds an empty image (a clear code, then the end):
/// sized from its header and too large to decode at the default limit. A comment pads it to the
/// length a GIF that size could plausibly have (16,384 pixel bytes a byte).
fn header_only_gif(w: u16, h: u16) -> Vec<u8> {
    let mut b = b"GIF89a".to_vec();
    b.extend(w.to_le_bytes());
    b.extend(h.to_le_bytes());
    b.extend([0xF7, 0, 0]);
    b.extend((0..=255u8).flat_map(|v| [v, v, v]));
    let comment = (u64::from(w) * u64::from(h) * 4).div_ceil(16_384 * 255) + 1;
    b.extend([0x21, 0xFE]);
    for _ in 0..comment {
        b.push(255);
        b.extend([b'.'; 255]);
    }
    b.push(0);
    b.push(0x2C);
    b.extend([0, 0, 0, 0]);
    b.extend(w.to_le_bytes());
    b.extend(h.to_le_bytes());
    // No local palette; LZW at 8 bits: the clear code (256) and the end (257), 9 bits each.
    b.extend([0, 8, 3, 0x00, 0x03, 0x02, 0, 0x3B]);
    b
}
