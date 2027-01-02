//! Decoded-media cache: hits need the same allocation, the byte budget bounds what is kept, and
//! pictures are kept at the size they are drawn at and decoded once.

use std::sync::Arc;

use wordcraft_doc::Document;
use wordcraft_doc::props::Rgb;
use wordcraft_layout::display::{Draw, Stroke};

use super::{CACHE_BYTES, MediaCache, RenderOptions, decode_pixmap, premul_pixmap, render_area, render_items, render_page, wave_path};
use crate::media::{decodes, decodes_here, pixmap_for, premul_image};

#[test]
fn media_cache_only_hits_the_same_allocation() {
    let mut c: MediaCache<u32> = MediaCache::default();
    let a = Arc::new(vec![1u8, 2, 3]);
    let b = Arc::new(vec![1u8, 2, 3]);
    c.insert("pic", &a, 7, 3);
    assert_eq!(c.get("pic", &a), Some(7));
    assert_eq!(c.get("pic", &b), None, "equal bytes in another allocation are another picture");
    drop(a);
    assert_eq!(c.get("pic", &Arc::new(vec![1u8, 2, 3])), None, "a freed source's address isn't reused");
}

#[test]
fn media_cache_is_bounded_by_bytes_and_evicts_lru() {
    let mut c: MediaCache<u32> = MediaCache::default();
    let src = Arc::new(vec![0u8]);
    let third = CACHE_BYTES / 3;
    c.insert("a", &src, 1, third);
    c.insert("b", &src, 2, third);
    // Touch "a" so "b" becomes the least recently used entry.
    assert_eq!(c.get("a", &src), Some(1));
    c.insert("c", &src, 3, CACHE_BYTES / 2);
    assert_eq!(c.get("a", &src), Some(1), "recently used entry stays cached");
    assert_eq!(c.get("b", &src), None, "least recently used entry is evicted to make room");
    assert_eq!(c.get("c", &src), Some(3));
    assert!(c.bytes <= CACHE_BYTES);
    c.insert("huge", &src, 4, CACHE_BYTES + 1);
    assert_eq!(c.get("huge", &src), None, "a value over the whole budget is not kept");
}

#[test]
fn media_cache_prunes_dropped_sources_and_lets_sources_go() {
    let mut c: MediaCache<Option<u32>> = MediaCache::default();
    let src = Arc::new(vec![0u8; 1000]);
    c.insert("broken", &src, None, 0);
    c.insert("pic", &src, Some(1), 24);
    assert_eq!(c.bytes, 24, "an entry counts what it decoded to");
    assert_eq!(Arc::strong_count(&src), 1, "and doesn't keep its source alive");
    // A source over the whole budget is cached by what it decoded to (calloc'd, so cheap), so a
    // broken one isn't decoded again on every render either.
    let huge = Arc::new(vec![0u8; CACHE_BYTES + 1]);
    c.insert("huge", &huge, None, 0);
    assert_eq!(c.get("huge", &huge), Some(None));
    assert_eq!(CACHE_BYTES * 2, 256 * 1024 * 1024, "the image and vector caches share about 256 MB");

    let live = Arc::new(vec![1u8]);
    let dead = Arc::new(vec![2u8]);
    let half = CACHE_BYTES / 2 + 1;
    c.insert("live", &live, Some(2), half);
    c.insert("dead", &dead, Some(3), half / 2);
    drop(dead);
    // Inserting another half-budget entry prunes the dropped source without evicting "live".
    c.insert("live2", &live, Some(4), half / 2);
    assert_eq!(c.get("live", &live), Some(Some(2)), "live entry kept when dropped source is reclaimed");
    assert_eq!(c.get("live2", &live), Some(Some(4)));
}

/// A wave stroke starting around 1e20 never advanced (`x + step == x`), pushing curves until memory ran out.
#[test]
fn wave_stroke_at_a_huge_coordinate_ends() {
    assert!(wave_path(1e20, 0.0, 2e20, 0.0, 1.0).elements().len() < 3);
    assert!(wave_path(0.0, 0.0, 1e20, 0.0, 1.0).elements().len() < 20_100);
    assert!(wave_path(0.0, 0.0, 100.0, 0.0, 1.0).elements().len() > 10);
    assert!(wave_path(0.0, 0.0, 0.0, 100.0, 1.0).elements().len() > 10, "vertical wave strokes produce elements");
}

/// #1740: a triple stroke is three lines across its direction, horizontal or vertical.
#[test]
fn triple_strokes_draw_three_lines() {
    let line = |x0: f32, y0: f32, x1: f32, y1: f32, stroke: Stroke| Draw::Line {
        x0,
        y0,
        x1,
        y1,
        width: 1.0,
        color: Rgb::BLACK,
        stroke,
        alpha: 1.0,
        text_bg: None,
    };
    // Dark runs met walking across the line at its middle.
    let runs = |it: Draw, vertical: bool| {
        let r = render_items(&Document::new(), &[it], wordcraft_geom::Rect::new(0.0, 0.0, 20.0, 20.0), 8.0, &RenderOptions::default());
        let mut n = 0;
        let mut inside = false;
        for i in 0..r.width.min(r.height) {
            let px = if vertical { r.pixel(i, 80) } else { r.pixel(80, i) };
            let dark = px[3] > 128;
            n += usize::from(dark && !inside);
            inside = dark;
        }
        n
    };
    assert_eq!(runs(line(2.0, 10.0, 18.0, 10.0, Stroke::Triple), false), 3, "horizontal triple");
    assert_eq!(runs(line(10.0, 2.0, 10.0, 18.0, Stroke::Triple), true), 3, "vertical triple");
    assert_eq!(runs(line(2.0, 10.0, 18.0, 10.0, Stroke::Double), false), 2, "horizontal double");
}

#[test]
fn compound_strokes_draw_distinct_thick_and_thin_bands() {
    let line = |x0: f32, y0: f32, x1: f32, y1: f32, stroke: Stroke| Draw::Line {
        x0,
        y0,
        x1,
        y1,
        width: 1.0,
        color: Rgb::BLACK,
        stroke,
        alpha: 1.0,
        text_bg: None,
    };
    // Lengths and outer span of dark runs walking across the line at its middle.
    let measure = |it: Draw, vertical: bool| -> (Vec<usize>, usize) {
        let r = render_items(&Document::new(), &[it], wordcraft_geom::Rect::new(0.0, 0.0, 20.0, 20.0), 8.0, &RenderOptions::default());
        let mut lens = Vec::new();
        let mut run = 0;
        let mut first = None;
        let mut last = 0;
        for i in 0..r.width.min(r.height) {
            let px = if vertical { r.pixel(i, 80) } else { r.pixel(80, i) };
            if px[3] > 128 {
                if first.is_none() {
                    first = Some(i as usize);
                }
                last = i as usize;
                run += 1;
            } else if run > 0 {
                lens.push(run);
                run = 0;
            }
        }
        if run > 0 {
            lens.push(run);
        }
        let span = first.map_or(0, |f| last - f + 1);
        (lens, span)
    };
    let (thick_thin, small_span) = measure(line(2.0, 10.0, 18.0, 10.0, Stroke::ThickThinSmallGap), false);
    assert_eq!(thick_thin.len(), 2, "thick-thin small gap: {thick_thin:?}");
    assert!(thick_thin[0] > thick_thin[1], "thick top stroke then thin bottom stroke: {thick_thin:?}");

    let (thin_thick, _) = measure(line(2.0, 10.0, 18.0, 10.0, Stroke::ThinThickSmallGap), false);
    assert_eq!(thin_thick.len(), 2, "thin-thick small gap: {thin_thick:?}");
    assert!(thin_thick[0] < thin_thick[1], "thin top stroke then thick bottom stroke: {thin_thick:?}");

    let (triple, _) = measure(line(2.0, 10.0, 18.0, 10.0, Stroke::ThinThickThinSmallGap), false);
    assert_eq!(triple.len(), 3, "thin-thick-thin small gap: {triple:?}");
    assert!(triple[1] > triple[0] && triple[1] > triple[2], "thick middle stroke: {triple:?}");

    let (v_two, _) = measure(line(10.0, 2.0, 10.0, 18.0, Stroke::ThickThinSmallGap), true);
    assert_eq!(v_two.len(), 2, "vertical thick-thin: {v_two:?}");
    assert!(v_two[0] > v_two[1], "thick left stroke then thin right stroke: {v_two:?}");
    let (v_thin_thick, _) = measure(line(10.0, 2.0, 10.0, 18.0, Stroke::ThinThickSmallGap), true);
    assert_eq!(v_thin_thick.len(), 2, "vertical thin-thick: {v_thin_thick:?}");
    assert!(v_thin_thick[0] < v_thin_thick[1], "thin left stroke then thick right stroke: {v_thin_thick:?}");
    let (v_three, _) = measure(line(10.0, 2.0, 10.0, 18.0, Stroke::ThinThickThinSmallGap), true);
    assert_eq!(v_three.len(), 3, "vertical thin-thick-thin: {v_three:?}");

    let (_, medium_span) = measure(line(2.0, 10.0, 18.0, 10.0, Stroke::ThickThinMediumGap), false);
    let (_, large_span) = measure(line(2.0, 10.0, 18.0, 10.0, Stroke::ThickThinLargeGap), false);
    assert!(small_span < medium_span && medium_span < large_span, "gaps grow: {small_span} < {medium_span} < {large_span}");
}

#[test]
fn thin_compound_border_snaps_to_distinct_pixels_across_subpixel_positions() {
    let scale = 96.0 / 72.0;
    let measure = |x0: f32, y0: f32, x1: f32, y1: f32, vertical: bool| -> Vec<(usize, u8)> {
        let it = Draw::Line { x0, y0, x1, y1, width: 0.5, color: Rgb::BLACK, stroke: Stroke::ThickThinSmallGap, alpha: 1.0, text_bg: None };
        let r = render_items(&Document::new(), &[it], wordcraft_geom::Rect::new(0.0, 0.0, 20.0, 20.0), scale, &RenderOptions::default());
        let mid = (10.0 * scale) as u32;
        (0..r.width.min(r.height))
            .filter_map(|i| {
                let px = if vertical { r.pixel(i, mid) } else { r.pixel(mid, i) };
                (px[3] > 0).then_some((i as usize, px[3]))
            })
            .collect()
    };
    let a = measure(2.0, 10.0, 18.0, 10.0, false);
    let b = measure(2.0, 10.35, 18.0, 10.35, false);
    for (label, rows) in [("y=10.0", &a), ("y=10.35", &b)] {
        assert_eq!(rows.len(), 2, "{label}: expected two snapped pixel bands, got {rows:?}");
        assert!(rows[1].0 >= rows[0].0 + 2, "{label}: expected a blank pixel gap between bands, got {rows:?}");
        assert!(rows[0].1 >= 240 && rows[1].1 >= 240, "{label}: expected opaque snapped bands, got {rows:?}");
    }
    assert_eq!(a.iter().map(|(_, alpha)| *alpha).collect::<Vec<_>>(), b.iter().map(|(_, alpha)| *alpha).collect::<Vec<_>>());
    assert_eq!(a[1].0 - a[0].0, b[1].0 - b[0].0, "sub-pixel positions keep identical band spacing");

    let v = measure(10.0, 2.0, 10.0, 18.0, true);
    assert_eq!(v.len(), 2, "vertical 0.5 pt: expected two snapped pixel bands, got {v:?}");
    assert!(v[1].0 >= v[0].0 + 2, "vertical 0.5 pt: expected a blank pixel gap, got {v:?}");
    assert!(v[0].1 >= 240 && v[1].1 >= 240, "vertical 0.5 pt: expected opaque snapped bands, got {v:?}");
}

#[test]
fn thin_compound_border_keeps_visible_bands_inside_clip() {
    let scale = 96.0 / 72.0;
    let area = wordcraft_geom::Rect::new(0.0, 0.0, 20.0, 20.0);
    let it = Draw::Clip {
        rect: area,
        items: vec![Draw::Line {
            x0: 2.0,
            y0: 0.5,
            x1: 18.0,
            y1: 0.5,
            width: 0.5,
            color: Rgb::BLACK,
            stroke: Stroke::ThickThinSmallGap,
            alpha: 1.0,
            text_bg: None,
        }],
    };
    let r = render_items(&Document::new(), &[it], area, scale, &RenderOptions::default());
    let mid = (10.0 * scale) as u32;
    assert!(r.pixel(mid, 0)[3] > 0, "first band stays visible inside the top clip edge");
    assert!(r.pixel(mid, 1)[3] > 0, "second band stays visible inside the top clip edge");
}

#[test]
fn thin_compound_border_keeps_visible_bands_at_unclipped_raster_edge() {
    let scale = 96.0 / 72.0;
    let area = wordcraft_geom::Rect::new(0.0, 0.0, 20.0, 20.0);
    let it = Draw::Line {
        x0: 2.0,
        y0: 0.375,
        x1: 18.0,
        y1: 0.375,
        width: 0.5,
        color: Rgb::BLACK,
        stroke: Stroke::ThickThinSmallGap,
        alpha: 1.0,
        text_bg: None,
    };
    let r = render_items(&Document::new(), &[it], area, scale, &RenderOptions::default());
    let mid = (10.0 * scale) as u32;
    assert!(r.pixel(mid, 0)[3] > 0, "first band stays visible at the unclipped top raster edge");
    assert!(r.pixel(mid, 1)[3] > 0, "second band stays visible at the unclipped top raster edge");
}

/// `rgb_jpeg` with `tag` in a comment segment, so each copy is a picture of its own (the document
/// keeps equal bytes once).
fn photo(rgb_jpeg: &[u8], tag: u8) -> Vec<u8> {
    let mut jpeg = rgb_jpeg.to_vec();
    jpeg.splice(2..2, [0xFF, 0xFE, 0, 3, tag]);
    jpeg
}

/// Adds `bytes` to `d` under `name`: a media name no other test uses, as the picture cache is
/// shared by every test running at once.
fn add_named(d: &mut Document, name: String, bytes: Vec<u8>) -> String {
    d.media.insert(name.clone(), Arc::new(bytes));
    name
}

/// A `w` × `h` JPEG with detail in it.
fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let rgb: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| [(x / 16) as u8, (y / 12) as u8, ((x ^ y) & 0xFF) as u8])).collect();
    wordcraft_geom::picture::encode_jpeg(&rgb, w, h, 80).unwrap()
}

/// An inline picture `w` × `h` points.
fn inline_picture(media: String, w: f32, h: f32, crop: [f32; 4]) -> wordcraft_doc::para::InlineObject {
    wordcraft_doc::para::InlineObject::Image { media, w, h, alt: String::new(), float: Default::default(), crop, fx: Default::default(), ole: None }
}

/// A paragraph holding `objects`.
fn picture_paragraph(objects: Vec<wordcraft_doc::para::InlineObject>) -> Arc<wordcraft_doc::Block> {
    let mut p = wordcraft_doc::Paragraph::new();
    for o in objects {
        p.insert_object(0, o, &Default::default()).unwrap();
    }
    wordcraft_doc::para_block(p)
}

/// Seven phone photos (one with sides that are not a multiple of the reduction), one a page, are
/// far more than the picture cache holds at full size. Kept at the size they are drawn at, they
/// are decoded once: zooming out reuses them and drawing the pages again decodes nothing.
#[test]
fn photo_pages_redraw_without_decoding_again() {
    let (full, odd) = (jpeg(4032, 3024), jpeg(4031, 3023));
    let mut d = Document::new();
    let keys: Vec<String> =
        (0..7u8).map(|i| add_named(&mut d, format!("redraw-photo{i}.jpg"), photo(if i == 6 { &odd } else { &full }, i))).collect();
    d.body = keys.iter().map(|k| picture_paragraph(vec![inline_picture(k.clone(), 450.0, 500.0, [0.0; 4])])).collect();
    let l = wordcraft_layout::layout(&d, &mut wordcraft_layout::LayoutCache::new(), &wordcraft_layout::LayoutOptions::default());
    assert!(l.pages.len() >= 7, "a photo a page");
    let srcs: Vec<Arc<Vec<u8>>> = keys.iter().map(|k| d.media[k].clone()).collect();
    let before: usize = srcs.iter().map(decodes).sum();
    let count = || srcs.iter().map(decodes).sum::<usize>() - before;
    let opts = RenderOptions::default();
    let render_all = |scale: f32| {
        for p in &l.pages {
            render_page(&d, p, scale, &opts);
        }
    };
    render_all(1.0);
    assert_eq!(count(), 7, "each photo decoded once");
    render_all(0.5);
    assert_eq!(count(), 7, "zooming out reduces the pictures already kept");
    render_all(1.0);
    render_all(0.5);
    assert_eq!(count(), 7, "drawn again at the same zoom: nothing decoded");
}

/// The same picture drawn by several renders at once (a header photo on pages rendered side by
/// side, and the whole page beside a part of it at the same zoom) is decoded once; the others wait for it.
#[test]
fn a_picture_drawn_by_concurrent_renders_is_decoded_once() {
    let mut d = Document::from_text(&"line\n".repeat(300));
    let key = add_named(&mut d, "concurrent-photo.jpg".into(), photo(&jpeg(4032, 3024), 200));
    let id = d.add_part(wordcraft_doc::PartKind::Header, vec![picture_paragraph(vec![inline_picture(key.clone(), 200.0, 150.0, [0.0; 4])])]);
    d.last_section.headers.default = Some(id);
    let l = wordcraft_layout::layout(&d, &mut wordcraft_layout::LayoutCache::new(), &wordcraft_layout::LayoutOptions::default());
    assert!(l.pages.len() >= 4);
    let src = d.media[&key].clone();
    let before = decodes(&src);
    let opts = RenderOptions::default();
    let start = std::sync::Barrier::new(5);
    std::thread::scope(|s| {
        for p in &l.pages[..4] {
            s.spawn(|| {
                start.wait();
                render_page(&d, p, 1.0, &opts);
            });
        }
        s.spawn(|| {
            start.wait();
            render_area(&d, &l.pages[0], wordcraft_geom::Rect::new(0.0, 0.0, 400.0, 250.0), 1.0, &opts);
        });
    });
    assert_eq!(decodes(&src) - before, 1);
}

/// A page's new pictures are decoded ahead, off the drawing thread, at the size the draw loop
/// asks for (crop included), so drawing the page decodes none of them again.
#[test]
fn pictures_decoded_ahead_are_the_ones_drawn() {
    let mut d = Document::new();
    let pic = jpeg(1600, 1200);
    let keys: Vec<String> = (0..4u8).map(|i| add_named(&mut d, format!("ahead-photo{i}.jpg"), photo(&pic, i))).collect();
    let crops = [[0.0; 4], [0.25, 0.0, 0.25, 0.0], [0.0, 0.3, 0.0, 0.3], [0.1, 0.1, 0.1, 0.1]];
    d.body = vec![picture_paragraph(keys.iter().zip(crops).map(|(k, c)| inline_picture(k.clone(), 100.0, 75.0, c)).collect())];
    let l = wordcraft_layout::layout(&d, &mut wordcraft_layout::LayoutCache::new(), &wordcraft_layout::LayoutOptions::default());
    let srcs: Vec<Arc<Vec<u8>>> = keys.iter().map(|k| d.media[k].clone()).collect();
    let before: Vec<usize> = srcs.iter().map(decodes).collect();
    render_page(&d, &l.pages[0], 1.5, &RenderOptions::default());
    let after: Vec<usize> = srcs.iter().map(decodes).collect();
    assert!(before.iter().zip(&after).all(|(b, a)| a - b == 1), "{before:?} {after:?}");
    if std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
        assert!(srcs.iter().all(|s| decodes_here(s) == 0), "decoded on worker threads");
    }
}

/// A picture drawn at its full size or larger is kept whole (when it fits the cache), the same
/// pixels as decoding it; one drawn smaller is kept at the power-of-two step that still covers it.
#[test]
fn pictures_are_kept_whole_unless_drawn_smaller() {
    let img = image::RgbaImage::from_fn(64, 48, |x, y| image::Rgba([(x * 7 + y) as u8, (y * 5) as u8, (x * y) as u8, (x * 3 + 40) as u8]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img), image::ImageFormat::Png).unwrap();
    let mut d = Document::new();
    let key = add_named(&mut d, "kept-whole.png".into(), png.clone());
    let whole = decode_pixmap(&png).unwrap();
    let px = |p: &vello_cpu::Pixmap| p.data().iter().map(|q| [q.r, q.g, q.b, q.a]).collect::<Vec<_>>();
    for need in [(64.0, 48.0), (64.0, 30.0), (300.0, 200.0)] {
        let pm = pixmap_for(&d, &key, Default::default(), need).unwrap();
        assert_eq!((pm.width(), pm.height()), (64, 48), "{need:?}");
        assert_eq!(px(&pm), px(&whole), "{need:?}");
    }
    for need in [(31.0, 24.0), (16.0, 12.0)] {
        let pm = pixmap_for(&d, &key, Default::default(), need).unwrap();
        let (w, h) = (f64::from(pm.width()), f64::from(pm.height()));
        assert!(w >= need.0 && h >= need.1 && w < 64.0 && w < 2.0 * need.0 + 1.0, "{need:?}: {w} x {h}");
    }
}

/// A picture drawn at a quarter of its size shows its box average, not a few of its pixels:
/// stripes one column in four are a flat 1/4 grey, within one level of a box filter of the
/// decoded picture.
#[test]
fn a_picture_drawn_smaller_matches_its_box_average() {
    let img = image::RgbImage::from_fn(512, 128, |x, _| if x % 4 == 3 { image::Rgb([255, 255, 255]) } else { image::Rgb([0, 0, 0]) });
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img), image::ImageFormat::Png).unwrap();
    let mut d = Document::new();
    let media = add_named(&mut d, "box-average.png".into(), png.clone());
    let full = decode_pixmap(&png).unwrap();
    let rect = wordcraft_geom::Rect::new(0.0, 0.0, 128.0, 32.0);
    let item = Draw::Image { rect, media, link: None, crop: [0.0; 4], alpha: 1.0, alt: String::new(), fx: Default::default(), decorative: false };
    let r = render_items(&d, &[item], rect, 1.0, &RenderOptions::default());
    for y in 1..31u32 {
        for x in 1..127u32 {
            let mut sum = 0u32;
            for dy in 0..4 {
                for dx in 0..4 {
                    sum += u32::from(full.data()[((y * 4 + dy) * 512 + x * 4 + dx) as usize].r);
                }
            }
            let want = sum as f64 / 16.0;
            let got = f64::from(r.pixel(x, y)[0]);
            assert!((got - want).abs() <= 1.0, "({x}, {y}): {got} against {want}");
        }
    }
}

/// The one-pass premultiply gives the pixels of widening to RGBA8, applying brightness and
/// contrast and premultiplying, for every 8-bit layout a decoder gives (sizes with odd tails).
#[test]
fn one_pass_premultiply_matches_rgba_then_premultiply() {
    use image::DynamicImage as D;
    let v = |x: u32, y: u32, c: u32| ((x * 37 + y * 101 + c * 59) % 256) as u8;
    let (w, h) = (17, 3);
    let images = [
        D::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| image::Rgb([v(x, y, 0), v(x, y, 1), v(x, y, 2)]))),
        D::ImageRgba8(image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([v(x, y, 0), v(x, y, 1), v(x, y, 2), v(x, y, 3)]))),
        D::ImageLumaA8(image::GrayAlphaImage::from_fn(w, h, |x, y| image::LumaA([v(x, y, 0), v(x, y, 3)]))),
        D::ImageLuma8(image::GrayImage::from_fn(w, h, |x, y| image::Luma([v(x, y, 0)]))),
        D::ImageRgba16(image::ImageBuffer::from_fn(w, h, |x, y| image::Rgba([u16::from(v(x, y, 0)) * 257, 9, 65535, u16::from(v(x, y, 3)) * 257]))),
    ];
    let px = |p: &vello_cpu::Pixmap| p.data().iter().map(|q| [q.r, q.g, q.b, q.a]).collect::<Vec<_>>();
    for fx in [wordcraft_doc::picfx::PicFx::default(), wordcraft_doc::picfx::PicFx::new(40_000, -40_000, 0)] {
        for img in &images {
            let mut rgba = img.to_rgba8();
            fx.apply_rgba(&mut rgba);
            let want = premul_pixmap(w, h, rgba.as_raw()).unwrap();
            assert_eq!(px(&premul_image(img.clone(), fx).unwrap()), px(&want), "{:?}", img.color());
        }
    }
}
