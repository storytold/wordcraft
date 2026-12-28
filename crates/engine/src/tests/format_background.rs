//! Draw › Edit › Format Background (`design.pageFill`): every fill type, one undo step each, and
//! hostile values refused or clamped.

use serde_json::json;

use super::{run, s, tiny_png};
use crate::Session;

/// A temporary directory removed on drop, including while unwinding from a failed assertion.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wordcraft-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl std::ops::Deref for TempDir {
    type Target = std::path::Path;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn each_fill_is_one_undo_step_and_replaces_the_last() {
    let mut s = s();
    run(&mut s, "design.pageFill", json!({"fill": "solid", "color": "123456"}));
    assert_eq!(s.doc.settings.page_color, Some(wordcraft_doc::Rgb(0x12, 0x34, 0x56)));
    assert!(s.doc.settings.page_picture.is_none() && s.doc.settings.page_gradient.is_none() && s.doc.settings.page_pattern.is_none());

    run(&mut s, "design.pageFill", json!({"fill": "gradient", "start": "FF0000", "end": "0000FF", "angle": 45, "transparency": 25}));
    let g = s.doc.settings.page_gradient.as_ref().expect("gradient");
    assert_eq!(g.stops.first().map(|s| (s.pos, s.color, s.transparency)), Some((0.0, wordcraft_doc::Rgb(0xFF, 0, 0), 25.0)));
    assert_eq!(g.stops.last().map(|s| (s.pos, s.color, s.transparency)), Some((100.0, wordcraft_doc::Rgb(0, 0, 0xFF), 25.0)));
    assert!(matches!(g.kind, wordcraft_doc::fill::GradientKind::Linear { angle, .. } if (angle - 45.0).abs() < 0.01));
    assert_eq!(s.doc.settings.page_color, Some(wordcraft_doc::Rgb(0xFF, 0, 0)), "an older reader shows the first stop");
    assert!(s.doc.settings.page_pattern.is_none() && s.doc.settings.page_picture.is_none());

    run(&mut s, "design.pageFill", json!({"fill": "pattern", "preset": "dkDnDiag", "fore": "AA0000", "back": "FFFFEE", "transparency": 10}));
    let p = s.doc.settings.page_pattern.as_ref().expect("pattern");
    assert_eq!(
        (p.preset.as_str(), p.fore, p.back, p.transparency),
        ("dkDnDiag", wordcraft_doc::Rgb(0xAA, 0, 0), wordcraft_doc::Rgb(0xFF, 0xFF, 0xEE), 10.0)
    );
    assert!(s.doc.settings.page_gradient.is_none() && s.doc.settings.page_picture.is_none());

    let png = wordcraft_engine_png();
    run(&mut s, "design.pageFill", json!({"fill": "picture", "data": png, "tile": true, "transparency": 30}));
    let pic = s.doc.settings.page_picture.as_ref().expect("picture");
    assert_eq!((pic.fill_type.as_str(), pic.transparency), ("tile", 30.0));
    assert!(s.doc.media.contains_key(&pic.media));
    assert!(s.doc.settings.page_pattern.is_none() && s.doc.settings.page_gradient.is_none());

    // One step each, newest first.
    assert!(s.undo(), "picture undone");
    assert!(s.doc.settings.page_picture.is_none() && s.doc.settings.page_pattern.is_some());
    assert!(s.undo(), "pattern undone");
    assert!(s.doc.settings.page_pattern.is_none() && s.doc.settings.page_gradient.is_some());
    assert!(s.undo(), "gradient undone");
    assert!(s.doc.settings.page_gradient.is_none() && s.doc.settings.page_color == Some(wordcraft_doc::Rgb(0x12, 0x34, 0x56)));
    assert!(s.undo(), "solid undone");
    assert!(s.doc.settings.page_color.is_none(), "back to no fill");
    assert!(s.redo());
    assert_eq!(s.doc.settings.page_color, Some(wordcraft_doc::Rgb(0x12, 0x34, 0x56)));
}

/// The app's own PNG, base64, as a command parameter.
fn wordcraft_engine_png() -> String {
    crate::cmd::insert::base64_encode(&tiny_png())
}

/// The app's PNG with its IHDR size replaced (and its CRC fixed), for limit fixtures.
fn png_of_size(w: u32, h: u32) -> Vec<u8> {
    let mut png = tiny_png();
    png[16..20].copy_from_slice(&w.to_be_bytes());
    png[20..24].copy_from_slice(&h.to_be_bytes());
    // The IHDR CRC covers the chunk type and its data.
    let crc = {
        let mut c = 0xFFFF_FFFFu32;
        for &b in &png[12..29] {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    };
    png[29..33].copy_from_slice(&crc.to_be_bytes());
    png
}

#[test]
fn no_fill_clears_every_kind() {
    let mut s = s();
    run(&mut s, "design.pageFill", json!({"fill": "pattern", "preset": "smGrid"}));
    run(&mut s, "design.pageFill", json!({"fill": "none"}));
    assert!(s.doc.settings.page_color.is_none());
    assert!(s.doc.settings.page_picture.is_none());
    assert!(s.doc.settings.page_gradient.is_none());
    assert!(s.doc.settings.page_pattern.is_none());
}

#[test]
fn multi_stop_gradients_are_sorted_and_keep_their_own_transparency() {
    let mut s = s();
    run(
        &mut s,
        "design.pageFill",
        json!({"fill": "gradient", "angle": 400, "stops": [
            {"pos": 100, "color": "0000FF"},
            {"pos": 0, "color": "FF0000", "transparency": 20},
            {"pos": 50, "color": "00FF00"},
        ]}),
    );
    let g = s.doc.settings.page_gradient.as_ref().expect("gradient");
    assert_eq!(g.stops.iter().map(|s| s.pos).collect::<Vec<_>>(), [0.0, 50.0, 100.0]);
    assert_eq!(g.stops.first().map(|s| s.transparency), Some(20.0));
    assert!(matches!(g.kind, wordcraft_doc::fill::GradientKind::Linear { angle, .. } if (angle - 40.0).abs() < 0.01));
}

/// A gradient fill that names no angle keeps the document's gradient geometry: the pane sends an
/// angle only for a linear gradient, so applying a colour to a path gradient (or one with a tile,
/// flip or rotation) does not turn it into a plain linear one.
#[test]
fn a_gradient_without_an_angle_keeps_the_documents_geometry() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind, PathShape};
    let mut s = s();
    s.doc.settings.page_gradient = Some(Gradient {
        stops: vec![
            wordcraft_doc::wordart::GradStop { pos: 0.0, color: wordcraft_doc::Rgb(255, 0, 0), transparency: 0.0 },
            wordcraft_doc::wordart::GradStop { pos: 100.0, color: wordcraft_doc::Rgb(0, 0, 255), transparency: 10.0 },
        ],
        kind: GradientKind::Path { shape: PathShape::Circle, focus: [40.0, 40.0, 40.0, 40.0] },
        tile: Some([5.0, 5.0, 90.0, 90.0]),
        rot_with_shape: true,
        flip: GradientFlip::X,
    });
    run(
        &mut s,
        "design.pageFill",
        json!({"fill": "gradient", "stops": [
            {"pos": 0, "color": "00FF00"},
            {"pos": 100, "color": "FF00FF"},
        ]}),
    );
    let g = s.doc.settings.page_gradient.as_ref().expect("gradient");
    assert_eq!(g.kind, GradientKind::Path { shape: PathShape::Circle, focus: [40.0, 40.0, 40.0, 40.0] }, "the path is kept");
    assert_eq!((g.tile, g.rot_with_shape, g.flip), (Some([5.0, 5.0, 90.0, 90.0]), true, GradientFlip::X), "tile, rotation and flip are kept");
    // Naming an angle is the user choosing a direction: it becomes linear at that angle.
    run(
        &mut s,
        "design.pageFill",
        json!({"fill": "gradient", "angle": 270, "stops": [
            {"pos": 0, "color": "00FF00"},
            {"pos": 100, "color": "FF00FF"},
        ]}),
    );
    let g = s.doc.settings.page_gradient.as_ref().expect("gradient");
    assert!(matches!(g.kind, GradientKind::Linear { angle, .. } if (angle - 270.0).abs() < 0.01), "{:?}", g.kind);
}

/// A picture fill from an existing `media` entry checks that the bytes are a picture: a DOCX
/// picture relationship can hold anything, and a refusal must leave the old fill in place.
#[test]
fn a_picture_fill_refuses_media_that_is_not_a_picture() {
    let mut s = s();
    s.doc.media.insert("junk.png".into(), std::sync::Arc::new(b"not an image".to_vec()));
    let before = s.doc.settings.clone();
    assert!(s.run("design.pageFill", &json!({"fill": "picture", "media": "junk.png"})).is_err(), "junk bytes are refused");
    assert_eq!(s.doc.settings, before, "the previous fill is kept");
    // A real picture already in the document is still accepted by key.
    s.doc.media.insert("real.png".into(), std::sync::Arc::new(tiny_png()));
    run(&mut s, "design.pageFill", json!({"fill": "picture", "media": "real.png"}));
    assert_eq!(s.doc.settings.page_picture.as_ref().map(|p| p.media.as_str()), Some("real.png"));
}

#[test]
fn hostile_values_are_refused_or_clamped() {
    let mut s = s();
    let before = s.doc.settings.clone();
    for bad in [
        json!({"fill": "gradient", "stops": [{"pos": "x", "color": "FF0000"}, {"pos": 100, "color": "0000FF"}]}),
        json!({"fill": "gradient", "stops": [{"pos": 0, "color": "not a colour"}, {"pos": 100, "color": "0000FF"}]}),
        json!({"fill": "gradient", "stops": [{"pos": 0, "color": "FF0000"}]}),
        json!({"fill": "pattern", "preset": "noSuchPattern"}),
        json!({"fill": "picture", "media": "missing.png"}),
        json!({"fill": "picture", "data": "bG9s"}), // "lol": not an image
        json!({"fill": "sparkle"}),
        json!({"fill": "solid"}),
    ] {
        assert!(s.run("design.pageFill", &bad).is_err(), "{bad}");
        assert_eq!(s.doc.settings, before, "{bad} changed the document");
    }
    // Out of range: clamped, not refused.
    run(&mut s, "design.pageFill", json!({"fill": "pattern", "preset": "pct20", "transparency": 500}));
    assert_eq!(s.doc.settings.page_pattern.as_ref().map(|p| p.transparency), Some(100.0));
    run(&mut s, "design.pageFill", json!({"fill": "gradient", "start": "000000", "end": "FFFFFF", "angle": -90, "transparency": -5}));
    let g = s.doc.settings.page_gradient.as_ref().expect("gradient");
    assert!(g.stops.iter().all(|s| s.transparency == 0.0));
    assert!(matches!(g.kind, wordcraft_doc::fill::GradientKind::Linear { angle, .. } if (angle - 270.0).abs() < 0.01));
    // Positions outside 0–100 are clamped; a stop transparency that isn't a number is refused.
    let before = s.doc.settings.clone();
    assert!(
        s.run(
            "design.pageFill",
            &json!({"fill": "gradient", "stops": [{"pos": 0, "color": "FF0000", "transparency": "x"}, {"pos": 100, "color": "00FF00"}]})
        )
        .is_err()
    );
    assert_eq!(s.doc.settings, before);
    run(&mut s, "design.pageFill", json!({"fill": "gradient", "stops": [{"pos": -20, "color": "FF0000"}, {"pos": 500, "color": "00FF00"}]}));
    let g = s.doc.settings.page_gradient.as_ref().expect("gradient");
    assert_eq!(g.stops.iter().map(|s| s.pos).collect::<Vec<_>>(), [0.0, 100.0]);
}

/// Inputs past the 200 MB picture limit are refused without being held whole: an oversized
/// file is refused after a capped read, and oversized base64 after a bounded decode.
#[test]
fn a_picture_fill_refuses_inputs_past_the_size_limit() {
    let mut s = s();
    let before = s.doc.settings.clone();
    let dir = std::env::temp_dir().join(format!("wc-pagefill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let big = dir.join("big.png");
    std::fs::write(&big, tiny_png()).unwrap();
    // Sparse: claims past the limit, reads back zeros.
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        let f = std::fs::OpenOptions::new().append(true).open(&big).unwrap();
        f.set_len((200 << 20) + 1).unwrap();
        let _ = FileExt::write_at(&f, &[0], 0);
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new().write(true).open(&big).unwrap().set_len((200 << 20) + 1).unwrap();
    }
    let err =
        s.run("design.pageFill", &serde_json::json!({"fill": "picture", "path": big.to_string_lossy()})).expect_err("an oversized file is refused");
    assert_eq!(err.to_string(), "image is larger than 200 MB");
    assert_eq!(s.doc.settings, before, "the previous fill is kept");
    let _ = std::fs::remove_dir_all(&dir);
    // Oversized base64: valid alphabet, past the decoded limit.
    let huge = "QUFB".repeat(209_715_201_usize.div_ceil(3));
    let err = s.run("design.pageFill", &serde_json::json!({"fill": "picture", "data": huge})).expect_err("oversized base64 is refused");
    assert_eq!(err.to_string(), "image is larger than 200 MB");
    assert_eq!(s.doc.settings, before, "bad base64 keeps the old fill too");
    assert!(s.run("design.pageFill", &serde_json::json!({"fill": "picture", "data": "!!!not-base64"})).is_err());
}

/// A WMF picture fill is refused, and the previous fill kept: the page raster draws raster
/// backgrounds only, so accepting one would report success and then show a blank page.
#[test]
fn a_metafile_picture_fill_is_refused() {
    use serde_json::json;
    // One WMF record: size in words, function, parameters; a placeable header at 1440 per inch.
    let rec = |func: u16, params: &[i16]| {
        let mut v = ((3 + params.len()) as u32).to_le_bytes().to_vec();
        v.extend(func.to_le_bytes());
        params.iter().for_each(|p| v.extend(p.to_le_bytes()));
        v
    };
    let body = [rec(0x041B, &[720, 1440, 0, 0]), rec(0, &[])].concat();
    let mut wmf = 0x9AC6_CDD7u32.to_le_bytes().to_vec();
    for v in [0i16, 0, 0, 1440, 720] {
        wmf.extend(v.to_le_bytes());
    }
    wmf.extend(1440u16.to_le_bytes());
    wmf.extend([0u8; 6]);
    let words = ((wmf.len() + 18 + body.len()) / 2) as u32;
    for v in [1u16, 9, 0x300] {
        wmf.extend(v.to_le_bytes());
    }
    wmf.extend(words.to_le_bytes());
    wmf.extend(0u16.to_le_bytes());
    wmf.extend(5u32.to_le_bytes());
    wmf.extend(0u16.to_le_bytes());
    wmf.extend(body);
    assert!(wordcraft_render::metafile_size(&wmf).is_some(), "the fixture is a metafile");
    let mut s = s();
    let before = s.doc.settings.clone();
    let data = crate::cmd::insert::base64_encode(&wmf);
    let err = s.run("design.pageFill", &json!({"fill": "picture", "data": data})).expect_err("a metafile background is refused");
    assert!(err.to_string().contains("metafile"), "{err}");
    assert_eq!(s.doc.settings, before, "the previous fill is kept");
    assert!(s.doc.media.is_empty(), "the refused metafile is not kept in the document either");
}

/// A raster past the page background's pixel limit is refused for the same reason: the page
/// raster leaves such a background out (`background_size`), so Apply must not blank the page.
#[test]
fn a_picture_fill_refuses_a_raster_past_the_pixel_limit() {
    let png = png_of_size(12_000, 12_000);
    assert_eq!(wordcraft_geom::picture::background_size(&png), None, "the fixture is past the page raster's limit");
    let mut s = s();
    let before = s.doc.settings.clone();
    let err = s
        .run("design.pageFill", &json!({"fill": "picture", "data": crate::cmd::insert::base64_encode(&png)}))
        .expect_err("a 12000×12000 picture is refused");
    assert!(err.to_string().contains("megapixel limit"), "{err}");
    assert_eq!(s.doc.settings, before, "the previous fill is kept");
}

/// A raster under the pixel limit but with a side past the page raster's side limit (65535) is
/// refused too: the page raster would omit it, so Apply must not blank the page.
#[test]
fn a_picture_fill_refuses_a_side_past_the_raster_limit() {
    let png = png_of_size(65536, 1);
    assert_eq!(wordcraft_geom::picture::background_size(&png), Some((65536, 1)), "under the pixel limit");
    assert!(wordcraft_geom::picture::check_for_drawing(&png, wordcraft_layout::MAX_PNG_PICTURE_SIDE).is_err(), "over the side limit");
    let mut s = s();
    let before = s.doc.settings.clone();
    let err = s
        .run("design.pageFill", &json!({"fill": "picture", "data": crate::cmd::insert::base64_encode(&png)}))
        .expect_err("a 65536×1 picture is refused");
    assert!(err.to_string().contains("side past the page background's"), "{err}");
    assert_eq!(s.doc.settings, before, "the previous fill is kept");
}

/// A picture fill takes exactly one source: two of them left which one won to the order the
/// fields were read in, and the prose said "exactly one" without enforcing it.
#[test]
fn a_picture_fill_takes_exactly_one_source() {
    let mut s = s();
    s.doc.media.insert("real.png".into(), std::sync::Arc::new(tiny_png()));
    let before = s.doc.settings.clone();
    let png = crate::cmd::insert::base64_encode(&tiny_png());
    for bad in [
        json!({"fill": "picture", "media": "real.png", "data": png}),
        json!({"fill": "picture", "media": "real.png", "path": "/tmp/paper.png"}),
        json!({"fill": "picture", "data": png, "path": "/tmp/paper.png"}),
        json!({"fill": "picture"}),
    ] {
        let err = s.run("design.pageFill", &bad).expect_err("two sources (or none) are refused");
        assert!(err.to_string().contains("exactly one of"), "{bad}: {err}");
        assert_eq!(s.doc.settings, before, "{bad} changed the document");
    }
    // One source is still taken.
    run(&mut s, "design.pageFill", json!({"fill": "picture", "media": "real.png"}));
    assert_eq!(s.doc.settings.page_picture.as_ref().map(|p| p.media.as_str()), Some("real.png"));
}

/// A field that belongs to another fill is refused rather than ignored: a request that names a
/// solid colour and gradient stops has no meaning, and silently taking one of them is worse
/// than saying so.
#[test]
fn a_field_that_is_not_the_fills_own_is_refused() {
    let mut s = s();
    let before = s.doc.settings.clone();
    for bad in [
        json!({"fill": "solid", "color": "123456", "stops": [{"pos": 0, "color": "FF0000"}, {"pos": 100, "color": "00FF00"}]}),
        json!({"fill": "none", "color": "123456"}),
        json!({"fill": "pattern", "preset": "pct20", "angle": 45}),
        json!({"fill": "gradient", "start": "000000", "end": "FFFFFF", "preset": "pct20"}),
        json!({"fill": "picture", "media": "real.png", "preset": "pct20"}),
    ] {
        let err = s.run("design.pageFill", &bad).expect_err("a foreign field is refused");
        assert!(err.to_string().contains("is not a field of"), "{bad}: {err}");
        assert_eq!(s.doc.settings, before, "{bad} changed the document");
    }
}

/// `design.pageFills` publishes a versioned, machine-readable contract for `design.pageFill`:
/// what each fill requires, the bounds of every number and which error a bad request gets, so a
/// caller validates against that instead of reading the command's prose.
#[test]
fn page_fills_publishes_the_page_fill_contract() {
    let mut s = s();
    let v = run(&mut s, "design.pageFills", json!({}));
    assert_eq!(v["schema"], json!(1), "the list is versioned");
    assert!(v["patterns"].as_array().is_some_and(|a| a.iter().any(|p| p["name"] == "pct50")), "{v}");
    let fill = &v["pageFill"];
    assert_eq!(fill["command"], "design.pageFill");
    assert_eq!(fill["discriminator"], "fill");
    assert_eq!(fill["variants"]["solid"]["required"], json!(["color"]));
    assert_eq!(fill["variants"]["picture"]["exactlyOneOf"], json!(["media", "path", "data"]));
    assert_eq!(fill["variants"]["gradient"]["stops"]["count"], json!([2, 32]));
    assert!(
        fill["variants"]["gradient"]["optional"].as_array().is_some_and(|a| a.iter().any(|v| v == "transparency")),
        "the gradient's top-level transparency is in its optional fields: {fill}"
    );
    assert_eq!(fill["variants"]["gradient"]["stops"]["fields"]["pos"]["required"], json!(true), "a stop needs its pos: {fill}");
    assert!(fill["errors"]["Params"].as_str().is_some_and(|e| e.contains("unknown pattern preset")), "{fill}");
    assert!(!fill["errors"]["Failed"].as_str().is_some_and(|e| e.contains("pattern preset")), "{fill}");
    let err = s.run("design.pageFill", &json!({"fill": "pattern", "preset": "noSuchPattern"})).expect_err("an unknown preset is refused");
    assert!(err.to_string().contains("unknown pattern preset"), "{err}");
    assert!(
        fill["transparency"]["meaning"].as_str().is_some_and(|m| m.contains("100 = invisible")),
        "the transparency/opacity inversion is stated: {fill}"
    );
    assert!(fill["errors"]["Params"].is_string() && fill["errors"]["Failed"].is_string(), "{fill}");
}

/// A save to a format whose writer drops the new page fill fields is a copy, not an editable
/// save: it warns and leaves the document dirty. WordCraft's own .json keeps every field and
/// marks it saved; solid fills and opaque pictures, which the shared model carries, still save.
#[test]
fn saving_a_gradient_keeps_the_document_open_unless_the_format_keeps_it() {
    let dir = TempDir::new("fill-save");
    let mut grad = s();
    run(&mut grad, "design.pageFill", json!({"fill": "gradient", "start": "FF0000", "end": "0000FF"}));
    grad.dirty = true;
    for ext in ["docx", "docm", "dotx", "dotm", "odt", "ott", "fodt", "rtf", "xml"] {
        let path = dir.join(format!("gradient.{ext}"));
        let r = run(&mut grad, "file.saveAs", json!({"path": path.to_string_lossy()}));
        assert_eq!(r["saved"], json!(true), "{ext}");
        assert!(r["warning"].as_str().is_some(), "{ext}: the loss is named: {r}");
        assert!(grad.dirty, "{ext}: a lossy save leaves the document open");
        assert_eq!(grad.path, None, "{ext}: the document did not adopt the lossy file");
        assert!(path.exists(), "{ext}: the copy was written");
    }
    // WordCraft's own JSON keeps the gradient and saves the document.
    let json_path = dir.join("gradient.json");
    let r = run(&mut grad, "file.saveAs", json!({"path": json_path.to_string_lossy()}));
    assert!(r.get("warning").is_none(), "{r}");
    assert!(!grad.dirty, "the JSON save keeps everything and marks the document saved");
    assert_eq!(grad.path.as_deref(), Some(json_path.as_path()));
    // A solid fill is carried by the shared model: saving it to .docx is a normal save.
    let mut solid = s();
    run(&mut solid, "design.pageFill", json!({"fill": "solid", "color": "123456"}));
    solid.dirty = true;
    let solid_path = dir.join("solid.docx");
    let r = run(&mut solid, "file.saveAs", json!({"path": solid_path.to_string_lossy()}));
    assert!(r.get("warning").is_none(), "{r}");
    assert!(!solid.dirty, "a solid fill still saves as the document's own Word file");
    // A transparent picture fill is lost by the shared model (which has no transparency field).
    let mut pic = s();
    let png = crate::cmd::insert::base64_encode(&tiny_png());
    run(&mut pic, "design.pageFill", json!({"fill": "picture", "data": png, "transparency": 40}));
    pic.dirty = true;
    let pic_path = dir.join("transparent-picture.docx");
    let r = run(&mut pic, "file.saveAs", json!({"path": pic_path.to_string_lossy()}));
    assert!(r["warning"].as_str().is_some(), "{r}");
    assert!(pic.dirty, "a transparent picture fill leaves the document open");
    // An opaque picture fill keeps everything the shared model carries.
    let mut opaque = s();
    let png = crate::cmd::insert::base64_encode(&tiny_png());
    run(&mut opaque, "design.pageFill", json!({"fill": "picture", "data": png}));
    opaque.dirty = true;
    let opaque_path = dir.join("opaque-picture.docx");
    let r = run(&mut opaque, "file.saveAs", json!({"path": opaque_path.to_string_lossy()}));
    assert!(r.get("warning").is_none(), "{r}");
    assert!(!opaque.dirty, "an opaque picture fill still saves as the document's own Word file");
}

/// Rendered PDF and PNG exports draw the fills directly; they stay copies without a false loss
/// warning.
#[test]
fn rendered_pdf_and_png_exports_do_not_warn_about_page_fills() {
    let dir = TempDir::new("fill-render-warning");
    let mut s = s();
    run(&mut s, "design.pageFill", json!({"fill": "gradient", "start": "FF0000", "end": "0000FF"}));
    s.dirty = true;
    for ext in ["pdf", "png"] {
        let path = dir.join(format!("page.{ext}"));
        let r = run(&mut s, "file.saveAs", json!({"path": path.to_string_lossy()}));
        assert!(r.get("warning").is_none(), "{ext} renders the fill directly, so no loss warning: {r}");
        assert!(s.dirty, "{ext} is a copy");
        assert!(path.exists(), "{ext} was written");
    }
}

/// A flattened Word copy that also drops a page fill reports both losses.
#[test]
fn a_copy_that_flattens_radios_and_drops_fills_reports_both_warnings() {
    let dir = TempDir::new("fill-combined-warning");
    let doc = crate::io::open_bytes("directions.odt", &super::odt_radio_fixture()).unwrap();
    let mut s = Session::new(doc);
    run(&mut s, "design.pageFill", json!({"fill": "gradient", "start": "FF0000", "end": "0000FF"}));
    let path = dir.join("copy.docx");
    let r = run(&mut s, "file.saveAs", json!({"path": path.to_string_lossy(), "copy": true, "flattenRadioControls": true}));
    let warning = r["warning"].as_str().expect("both losses are named");
    assert!(warning.contains("Radio choices") && warning.contains("page gradient"), "{warning}");
}

/// A lossy save over the open file still records the file it wrote, so a later AutoSave does not
/// call the editor's own write an external change.
#[test]
fn a_lossy_save_over_the_open_file_refreshes_the_autosave_stamp() {
    let dir = TempDir::new("fill-lossy-stamp");
    let path = dir.join("doc.docx");
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "hello"}));
    run(&mut s, "file.save", json!({"path": path.to_string_lossy()}));
    assert!(!s.dirty && s.disk_stamp.is_some());
    run(&mut s, "design.pageFill", json!({"fill": "gradient", "start": "FF0000", "end": "0000FF"}));
    assert!(s.dirty);
    let r = run(&mut s, "file.save", json!({}));
    assert!(r["warning"].as_str().is_some(), "{r}");
    assert!(s.dirty, "the lossy save keeps the document open");
    assert_eq!(s.disk_stamp, crate::io::file_stamp(&path), "AutoSave knows the file this save wrote");
    run(&mut s, "design.pageFill", json!({"fill": "none"}));
    let r = run(&mut s, "file.save", json!({"ifUnchanged": true}));
    assert!(!s.dirty, "AutoSave can write the file over the lossy save: {r}");
}

/// A password-protected document with a new fill warns about the password-preserving choices
/// instead of telling the user to remove the password for JSON.
#[test]
fn a_password_protected_fill_warns_without_asking_to_remove_password() {
    let dir = TempDir::new("fill-password");
    let mut s = s();
    run(&mut s, "design.pageFill", json!({"fill": "gradient", "start": "FF0000", "end": "0000FF"}));
    s.dirty = true;
    let path = dir.join("protected.docx");
    let r = run(&mut s, "file.saveAs", json!({"path": path.to_string_lossy(), "password": "secret"}));
    assert_eq!(r["saved"], json!(true));
    assert!(s.dirty, "the fill edit stays open");
    let warning = r["warning"].as_str().expect("a password warning");
    assert!(warning.contains("password-protected") && warning.contains(".json"), "{warning}");
    assert!(warning.contains("Keep the password"), "{warning}");
    // A .json copy carries the fill while the document keeps its password and path.
    let copy = dir.join("fill-copy.json");
    let r = run(&mut s, "file.saveAs", json!({"path": copy.to_string_lossy(), "copy": true}));
    assert_eq!(r["saved"], json!(true));
    assert!(r.get("warning").is_none(), "{r}");
    assert!(s.dirty, "the copy leaves the document open");
    assert_eq!(s.password.as_ref().map(|p| p.as_str()), Some("secret"));
    assert!(copy.exists());
}

/// A document can hold more stops than the pane's own stop editor offers; Apply keeps every one
/// of them instead of trimming the page's gradient to its two endpoints.
#[test]
fn a_gradient_of_more_than_eight_stops_is_kept() {
    let mut s = s();
    let stops: Vec<serde_json::Value> = (0..9).map(|i| json!({"pos": i as f32 * 12.5, "color": format!("{i:02X}0000")})).collect();
    run(&mut s, "design.pageFill", json!({"fill": "gradient", "stops": stops}));
    let g = s.doc.settings.page_gradient.as_ref().expect("gradient");
    assert_eq!(g.stops.len(), 9, "all nine stops are kept: {g:?}");
    assert_eq!(g.stops[4].pos, 50.0);
    // Past the command's own limit it is still refused.
    let too_many: Vec<serde_json::Value> = (0..33).map(|i| json!({"pos": i as f32 * 3.0, "color": "FF0000"})).collect();
    assert!(s.run("design.pageFill", &json!({"fill": "gradient", "stops": too_many})).is_err(), "33 stops are refused");
}
