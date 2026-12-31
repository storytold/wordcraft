//! Colour glyphs (#1269): emoji from colour fonts (bitmap strikes, COLR) are drawn in colour.

use wordcraft_doc::Document;
use wordcraft_fonts::FontDb;
use wordcraft_layout::display::{DisplayOptions, Draw, page_display};
use wordcraft_layout::{LayoutCache, LayoutOptions, layout};

use crate::{RenderOptions, Rendered, render_page};

/// Colour emoji families the system fallback may pick.
const COLOR_EMOJI: &[&str] = &["Noto Color Emoji", "Apple Color Emoji", "Segoe UI Emoji"];

/// A strongly coloured (non-grey) pixel.
fn colourful(p: [u8; 4]) -> bool {
    let (hi, lo) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
    hi - lo > 60
}

/// System-dependent: skips (passes) when no colour emoji font is installed. Each emoji glyph's box
/// on the rendered page holds coloured pixels.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn emoji_are_drawn_in_colour() {
    let Some((img, boxes)) = emoji_page(&RenderOptions::default()) else { return };
    for (x0, y0, x1, y1) in boxes {
        let n = (x0..x1).flat_map(|x| (y0..y1).map(move |y| (x, y))).filter(|(x, y)| colourful(img.pixel(*x, *y))).count();
        assert!(n > 20, "only {n} coloured pixels in emoji box {x0},{y0}..{x1},{y1}");
    }
}

/// #2534: text effects (drawn from outlines) leave colour emoji, which have none, drawn in colour.
/// Skips like [`emoji_are_drawn_in_colour`].
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn emoji_with_text_effects_stay_drawn() {
    let cp = wordcraft_doc::CharProps { outline: Some(true), shadow: Some(true), ..Default::default() };
    let Some((img, boxes)) = emoji_page_with(&RenderOptions::default(), cp) else { return };
    for (x0, y0, x1, y1) in boxes {
        let n = (x0..x1).flat_map(|x| (y0..y1).map(move |y| (x, y))).filter(|(x, y)| colourful(img.pixel(*x, *y))).count();
        assert!(n > 20, "only {n} coloured pixels in emoji box {x0},{y0}..{x1},{y1}");
    }
}

/// A dark page (View › Switch Modes) doesn't invert the emoji: they keep the font's colours, the
/// same as pictures. The pixels well inside each emoji (coloured with coloured neighbours, so the
/// paper doesn't show through) match the light page's. Skips like [`emoji_are_drawn_in_colour`].
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn emoji_keep_their_colours_on_a_dark_page() {
    let Some((light, boxes)) = emoji_page(&RenderOptions::default()) else { return };
    let Some((dark, _)) = emoji_page(&RenderOptions { dark: true, ..Default::default() }) else { return };
    for (x0, y0, x1, y1) in boxes {
        let inside = |x: u32, y: u32| (x - 1..=x + 1).all(|i| (y - 1..=y + 1).all(|j| colourful(light.pixel(i, j))));
        let mut n = 0;
        for (x, y) in (x0 + 1..x1.saturating_sub(1)).flat_map(|x| (y0 + 1..y1.saturating_sub(1)).map(move |y| (x, y))) {
            if !inside(x, y) {
                continue;
            }
            let (l, d) = (light.pixel(x, y), dark.pixel(x, y));
            assert!(l.iter().zip(d).all(|(a, b)| a.abs_diff(b) <= 2), "emoji pixel {x},{y} changed on a dark page: {l:?} → {d:?}");
            n += 1;
        }
        assert!(n > 10, "only {n} pixels well inside emoji box {x0},{y0}..{x1},{y1}");
    }
}

/// "Emoji test: 🧠 brain, ✅ check." rendered at 2x with `opts`, and each emoji glyph's box in
/// pixels; None (the test skips) when no colour emoji font is installed.
#[cfg(not(target_arch = "wasm32"))]
fn emoji_page(opts: &RenderOptions) -> Option<(Rendered, Vec<(u32, u32, u32, u32)>)> {
    emoji_page_with(opts, wordcraft_doc::CharProps::default())
}

/// [`emoji_page`] with the text formatted `cp`.
#[cfg(not(target_arch = "wasm32"))]
fn emoji_page_with(opts: &RenderOptions, cp: wordcraft_doc::CharProps) -> Option<(Rendered, Vec<(u32, u32, u32, u32)>)> {
    let has_colour_font = FontDb::global().fallback_for('🧠', u32::MAX).is_some_and(|f| COLOR_EMOJI.contains(&f.family.as_str()));
    if !has_colour_font {
        eprintln!("skipped: no colour emoji font installed");
        return None;
    }
    let mut d = Document::from_text("x");
    d.body = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("Emoji test: 🧠 brain, ✅ check.", cp))];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let scale = 2.0;
    let img = render_page(&d, page, scale, opts);
    let mut boxes = vec![];
    for it in page_display(&d, page, &DisplayOptions::default()) {
        if let Draw::Glyphs { face, size, glyphs, .. } = it
            && COLOR_EMOJI.contains(&face.family.as_str())
        {
            for (_, x, y) in glyphs {
                boxes.push((((x * scale) as u32), ((y - size) * scale) as u32, ((x + size) * scale) as u32, (y * scale) as u32));
            }
        }
    }
    assert_eq!(boxes.len(), 2, "both emoji use the colour emoji font");
    Some((img, boxes))
}

/// Build a copy of Source Sans 3 named `ColouredSans3` with a `COLR` v0 + `CPAL` v0 glyph for
/// `gid` painted in foreground color (`palette_index = 0xFFFF`).
fn colr_foreground_font(gid: u16) -> Vec<u8> {
    let mut data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/SourceSans3-Regular.ttf")).unwrap();
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(utf16("Source Sans 3"), utf16("ColouredSans3")), (b"Source Sans 3".to_vec(), b"ColouredSans3".to_vec())] {
        let mut i = 0;
        while let Some(at) = data[i..].windows(from.len()).position(|w| w == from) {
            data[i + at..i + at + to.len()].copy_from_slice(&to);
            i += at + to.len();
        }
    }
    let n = u16::from_be_bytes([data[4], data[5]]) as usize;
    let body_start = 12 + n * 16;
    let shift = 32u32;
    let mut body = data[body_start..].to_vec();
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    let colr_off = (body_start + shift as usize + body.len()) as u32;
    let mut colr = Vec::with_capacity(24);
    colr.extend_from_slice(&0u16.to_be_bytes());
    colr.extend_from_slice(&1u16.to_be_bytes());
    colr.extend_from_slice(&14u32.to_be_bytes());
    colr.extend_from_slice(&20u32.to_be_bytes());
    colr.extend_from_slice(&1u16.to_be_bytes());
    colr.extend_from_slice(&gid.to_be_bytes());
    colr.extend_from_slice(&0u16.to_be_bytes());
    colr.extend_from_slice(&1u16.to_be_bytes());
    colr.extend_from_slice(&gid.to_be_bytes());
    colr.extend_from_slice(&0xFFFFu16.to_be_bytes());
    let cpal_off = colr_off + colr.len() as u32;
    let mut cpal = Vec::with_capacity(20);
    cpal.extend_from_slice(&0u16.to_be_bytes());
    cpal.extend_from_slice(&1u16.to_be_bytes());
    cpal.extend_from_slice(&1u16.to_be_bytes());
    cpal.extend_from_slice(&1u16.to_be_bytes());
    cpal.extend_from_slice(&14u32.to_be_bytes());
    cpal.extend_from_slice(&0u16.to_be_bytes());
    cpal.extend_from_slice(&[0, 0, 0, 255]);
    cpal.extend_from_slice(&[0, 0]);

    let mut records: Vec<([u8; 4], [u8; 16])> = (0..n)
        .map(|i| {
            let mut rec: [u8; 16] = data[12 + i * 16..12 + (i + 1) * 16].try_into().unwrap();
            let off = u32::from_be_bytes(rec[8..12].try_into().unwrap()) + shift;
            rec[8..12].copy_from_slice(&off.to_be_bytes());
            (rec[0..4].try_into().unwrap(), rec)
        })
        .collect();
    let make_rec = |tag: [u8; 4], off: u32, len: u32| {
        let mut rec = [0u8; 16];
        rec[0..4].copy_from_slice(&tag);
        rec[8..12].copy_from_slice(&off.to_be_bytes());
        rec[12..16].copy_from_slice(&len.to_be_bytes());
        (tag, rec)
    };
    records.push(make_rec(*b"COLR", colr_off, colr.len() as u32));
    records.push(make_rec(*b"CPAL", cpal_off, cpal.len() as u32));
    records.sort_by_key(|(tag, _)| *tag);

    let new_n = records.len() as u16;
    let entry_selector = new_n.ilog2() as u16;
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = new_n * 16 - search_range;
    let mut out = Vec::with_capacity(colr_off as usize + colr.len() + cpal.len());
    out.extend_from_slice(&data[0..4]);
    out.extend_from_slice(&new_n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());
    for (_, rec) in records {
        out.extend_from_slice(&rec);
    }
    out.extend_from_slice(&body);
    out.extend_from_slice(&colr);
    out.extend_from_slice(&cpal);
    out
}

/// #12795: a colour glyph in a `Draw::Glyphs` run on a highlighted dark page uses `ink_text`
/// for its foreground colour and restores `ink_text` for subsequent outline glyphs in the run.
#[test]
fn color_glyph_keeps_text_bg_contrast_for_foreground_and_subsequent_glyphs() {
    use wordcraft_doc::Rgb;
    use wordcraft_fonts::FaceRef;
    let db = FontDb::global();
    if db.face("ColouredSans3", "Regular").family != "ColouredSans3" {
        let base = db.face("Source Sans 3", "Regular");
        assert_eq!(base.family, "Source Sans 3");
        let gid = base.glyph_for('H') as u16;
        assert!(db.add_font(colr_foreground_font(gid)) > 0);
    }
    let face = db.face("ColouredSans3", "Regular");
    assert_eq!(face.family, "ColouredSans3");
    assert!(face.has_color_glyphs());
    let colr_gid = face.glyph_for('H');
    let plain_gid = face.glyph_for('I');
    let items = vec![Draw::Glyphs {
        face: FaceRef::of(&face),
        size: 36.0,
        glyphs: vec![(colr_gid, 10.0, 40.0), (plain_gid, 50.0, 40.0)],
        color: Rgb(0, 0, 255),
        alpha: 1.0,
        synth_bold: false,
        synth_italic: false,
        text: "HI".into(),
        link: None,
        ranges: vec![],
        text_bg: Some(Rgb(255, 255, 0)),
        x_scale: 1.0,
    }];
    let dark = RenderOptions { dark: true, ..Default::default() };
    let img = crate::render_items(&Document::new(), &items, wordcraft_geom::Rect::new(0.0, 0.0, 80.0, 50.0), 2.0, &dark);
    let mid = img.width / 2;
    let count = |x0: u32, x1: u32, pred: fn([u8; 4]) -> bool| -> usize {
        let mut n = 0;
        for y in 0..img.height {
            for x in x0..x1 {
                let p = img.pixel(x, y);
                if p[3] > 200 && pred(p) {
                    n += 1;
                }
            }
        }
        n
    };
    let is_white = |p: [u8; 4]| p[0] > 200 && p[1] > 200 && p[2] > 200;
    let is_blue = |p: [u8; 4]| p[2] > 200 && p[0] < 50 && p[1] < 50;
    assert!(count(0, mid, is_white) > 20, "foreground COLR glyph should use ink_text white");
    assert_eq!(count(0, mid, is_blue), 0, "foreground COLR glyph must not fall back to unadjusted blue");
    assert!(count(mid, img.width, is_white) > 20, "outline glyph after COLR glyph should keep ink_text white");
    assert_eq!(count(mid, img.width, is_blue), 0, "outline glyph after COLR glyph must not fall back to unadjusted blue");
}
