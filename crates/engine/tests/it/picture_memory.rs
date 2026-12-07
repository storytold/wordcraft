//! File › Options › Advanced › Picture memory limit (`file.options` `pictureMemoryMiB`). The limit
//! is one for the whole process, so these tests live here, apart from the unit tests that rely on
//! the default; they and the tests that rely on its default (`picture_reduce`) run one at a time.

use std::sync::Mutex;

use serde_json::{Value, json};
use wordcraft_engine::Session;
use wordcraft_engine::cmd::insert::base64_encode;

/// Held by every test that changes the limit (each puts the default back before it lets go) or
/// relies on its default.
pub(crate) static LIMIT: Mutex<()> = Mutex::new(());

/// A PNG whose header declares `w` × `h` pixels (8-bit RGB) over the data of an 8 × 8 one:
/// refused from the header when it is over the limit, and failing to decode when it is not.
fn header_only_png(w: u32, h: u32) -> Vec<u8> {
    header_only_png_with(w, h, 8, 2)
}

/// [`header_only_png`] declaring `depth` bits a sample and PNG colour type `colour`.
pub(crate) fn header_only_png_with(w: u32, h: u32, depth: u8, colour: u8) -> Vec<u8> {
    let small = image::DynamicImage::ImageRgb8(image::RgbImage::new(8, 8));
    let mut b = wordcraft_geom::picture::encode_png(&small).unwrap();
    b[16..20].copy_from_slice(&w.to_be_bytes());
    b[20..24].copy_from_slice(&h.to_be_bytes());
    b[24..26].copy_from_slice(&[depth, colour]);
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in &b[12..29] {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { 0xEDB8_8320 ^ (crc >> 1) } else { crc >> 1 };
        }
    }
    b[29..33].copy_from_slice(&(!crc).to_be_bytes());
    b
}

fn set(s: &mut Session, mib: Value) -> Value {
    s.run("file.options", &json!({ "pictureMemoryMiB": mib })).unwrap()
}

fn mib(r: &Value, key: &str) -> u64 {
    r[key].as_u64().unwrap()
}

/// The limit set through `file.options` is the one every decoder checks a picture's header
/// against: a picture over the default fits once it is raised far enough, and no longer when it
/// is set back. Editing it is refused at the default.
#[test]
fn raising_the_limit_lets_a_larger_picture_through() {
    let _held = LIMIT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Session::new(wordcraft_doc::Document::new());
    let defaults = s.run("file.options", &json!({"pane": "advanced"})).unwrap();
    // 9000 × 9000 needs more than the default limit, less than twice it.
    let png = header_only_png(9000, 9000);
    let fits = || wordcraft_geom::picture::probe(&png).unwrap().fits(wordcraft_geom::decode_budget());
    s.run("insert.picture", &json!({"data": base64_encode(&png)})).unwrap();
    let e = s.run("picture.corrections", &json!({"brightness": 10})).unwrap_err().to_string();
    assert!(e.contains("too large to edit") && !fits(), "refused at the default limit: {e}");

    let raised = set(&mut s, json!(mib(&defaults, "pictureMemoryMiB") * 2));
    assert!(fits(), "the raised limit holds it: {raised}");
    assert!(raised["largestPicture"].as_u64() > defaults["largestPicture"].as_u64(), "{raised}");
    assert_eq!(s.prefs.picture_memory_mib, mib(&raised, "pictureMemoryMiB"), "kept to be saved");

    set(&mut s, json!(mib(&defaults, "pictureMemoryMiB")));
    assert!(!fits(), "refused again at the default");
}

/// A value out of range is brought to the nearest end, and the saved setting is too.
#[test]
fn the_limit_is_kept_within_its_range() {
    let _held = LIMIT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Session::new(wordcraft_doc::Document::new());
    let low = set(&mut s, json!(1));
    assert_eq!(mib(&low, "pictureMemoryMiB"), mib(&low, "pictureMemoryMinMiB"));
    let high = set(&mut s, json!(1e30));
    assert_eq!(mib(&high, "pictureMemoryMiB"), mib(&high, "pictureMemoryMaxMiB"));
    assert!(high["largestPicture"].as_u64() > low["largestPicture"].as_u64());
    // Preferences saved with a value past the top read back within range.
    s.prefs.picture_memory_mib = u64::MAX;
    s.prefs.apply_picture_memory();
    assert_eq!(s.prefs.picture_memory_mib, mib(&high, "pictureMemoryMaxMiB"));
    let e = s.run("file.options", &json!({"pictureMemoryMiB": "lots"})).unwrap_err().to_string();
    assert!(e.contains("pictureMemoryMiB"), "{e}");
    set(&mut s, json!(mib(&low, "pictureMemoryMinMiB")));
}
