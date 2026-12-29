use super::*;
use crate::media::fit_cache;
use wordcraft_layout::display::page_display;
use wordcraft_layout::{LayoutCache, LayoutOptions, layout};

mod color_glyphs;

/// The first and last pixel rows with ink in a black-on-white [`render_text_line`] raster.
fn ink_rows(img: &Rendered) -> Option<(usize, usize)> {
    let w = img.width as usize * 4;
    let rows: Vec<usize> = img.pixels.chunks(w).enumerate().filter(|(_, r)| r.chunks(4).any(|p| p[0] < 128)).map(|(i, _)| i).collect();
    Some((*rows.first()?, *rows.last()?))
}

/// #2570: a font with a very tall ascent (Amiri Quran's is 1.8 em, for stacked marks) put its
/// font list entry's baseline below the row, so the name was cut in half, and every tall-ascent
/// font sat lower than its neighbours. The entry's capitals are now centred in the row,
/// whatever the ascent.
#[test]
fn a_tall_ascent_font_list_entry_sits_where_the_others_do() {
    // Source Sans 3 renamed (same length) with its ascent set to Amiri Quran's 1815/1000 em.
    let mut data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/SourceSans3-Regular.ttf")).unwrap();
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(utf16("Source Sans 3"), utf16("Talled Sans 3")), (b"Source Sans 3".to_vec(), b"Talled Sans 3".to_vec())] {
        let mut i = 0;
        while let Some(at) = data[i..].windows(from.len()).position(|w| w == from) {
            data[i + at..i + at + to.len()].copy_from_slice(&to);
            i += at + to.len();
        }
    }
    let table = |data: &[u8], tag: &[u8; 4]| {
        let n = u16::from_be_bytes([data[4], data[5]]) as usize;
        (0..n)
            .map(|k| 12 + k * 16)
            .find(|&r| &data[r..r + 4] == tag)
            .map(|r| u32::from_be_bytes(data[r + 8..r + 12].try_into().unwrap()) as usize)
            .unwrap()
    };
    let upem = u16::from_be_bytes(data[table(&data, b"head") + 18..][..2].try_into().unwrap()) as f64;
    let tall = ((upem * 1.815) as i16).to_be_bytes();
    let (hhea, os2) = (table(&data, b"hhea"), table(&data, b"OS/2"));
    for at in [hhea + 4, os2 + 68, os2 + 74] {
        data[at..at + 2].copy_from_slice(&tall);
    }
    assert!(wordcraft_fonts::FontDb::global().add_font(data) > 0);
    let db = wordcraft_fonts::FontDb::global();
    let tall_face = db.face("Talled Sans 3", "Regular");
    let normal = db.face(wordcraft_fonts::FALLBACK_FAMILY, "Regular");
    assert_eq!(tall_face.family, "Talled Sans 3");
    assert!(tall_face.ascent > normal.ascent * 1.5, "patched ascent {} vs {}", tall_face.ascent, normal.ascent);
    // The font list's entry: 13 pt text in a 244×22 pt row, 2 pt in.
    let entry = |f: &wordcraft_fonts::FontFace| ink_rows(&render_text_line(f, "Amiri Quran", 13.0, 244.0, 22.0, 2.0, 2.0));
    let (top, bottom) = entry(&normal).unwrap();
    let (tall_top, tall_bottom) = entry(&tall_face).unwrap();
    assert_eq!((tall_top, tall_bottom), (top, bottom), "same glyphs, same place in the row");
    assert!(top > 0 && bottom < 43, "the name isn't clipped: ink rows {top}..={bottom} of 44");
    // Centred: as much room above the capitals as below the descender, within a few pixels.
    let (above, below) = (top as i32, 43 - bottom as i32);
    assert!((above - below).abs() <= 6, "rows above {above}, below {below}");
}

/// #299: the caret's background is the page colour, a highlight, or the dark page.
#[test]
fn background_at_caret_follows_page_colour_highlight_and_dark_mode() {
    use wordcraft_doc::Pos;
    use wordcraft_doc::props::Highlight;
    let mut d = Document::from_text("Hello WordCraft");
    let mid = |d: &Document, off: usize| {
        let l = layout(d, &mut LayoutCache::new(), &LayoutOptions::default());
        let c = l.caret_on(&Pos::body(0, off), 0).unwrap();
        let page = l.pages[c.page].clone();
        (page, c.x, c.top + c.height / 2.0)
    };
    let light = RenderOptions::default();
    let dark = RenderOptions { dark: true, ..Default::default() };
    let (page, x, y) = mid(&d, 2);
    assert_eq!(background_at(&d, &page, &light, x, y), Rgb::WHITE);
    assert_eq!(background_at(&d, &page, &dark, x, y), Rgb(DARK_PAPER, DARK_PAPER, DARK_PAPER));
    assert_eq!(background_at(&d, &page, &light, f32::NAN, f32::INFINITY), Rgb::WHITE, "junk points fall back to the paper");
    d.settings.page_color = Some(Rgb(0x10, 0x10, 0x40));
    assert_eq!(background_at(&d, &page, &light, x, y), Rgb(0x10, 0x10, 0x40));
    d.settings.page_color = None;
    d.format_range(&Pos::body(0, 0), &Pos::body(0, 5), &|c| c.highlight = Some(Highlight::Black)).unwrap();
    let (page, x, y) = mid(&d, 2);
    assert_eq!(background_at(&d, &page, &light, x, y), Rgb::BLACK, "inside the highlight");
    let (page, x, y) = mid(&d, 9);
    assert_eq!(background_at(&d, &page, &light, x, y), Rgb::WHITE, "past the highlight");
}

/// The caret sits over the page's fill, not the paper beneath it: a gradient's colour where the
/// caret is and a pattern's back colour, each composited over the paper.
#[test]
fn background_at_caret_follows_gradient_and_pattern_fills() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = Document::from_text("Hello WordCraft");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = l.pages[0].clone();
    let light = RenderOptions::default();
    d.settings.page_color = Some(Rgb(0x10, 0x10, 0x40));
    assert_eq!(background_at(&d, &page, &light, 72.0, 72.0), Rgb(0x10, 0x10, 0x40), "a solid fill is the page colour");
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb(0x00, 0x00, 0x00), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb(0xFF, 0xFF, 0xFF), transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 90.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    // The page runs black at its top to white at its foot: the caret takes the end it is at,
    // not the mean grey of the whole page.
    let g = background_at(&d, &page, &light, 72.0, 72.0);
    assert!(g.luma() < 64.0, "near the black end of the gradient: {g:?}");
    let mean = light.visible_fill(&d);
    assert!(
        (mean.0 as i32 - 0x80).abs() < 3 && (mean.1 as i32 - 0x80).abs() < 3 && (mean.2 as i32 - 0x80).abs() < 3,
        "the mean stop over white: {mean:?}"
    );
    d.settings.page_gradient = None;
    d.settings.page_pattern =
        Some(wordcraft_doc::PagePattern { preset: "pct50".into(), fore: Rgb::BLACK, back: Rgb(0x33, 0x66, 0x99), transparency: 50.0 });
    // (79, 73.5) is inside an unmarked cell of the 8-point tile; (72, 72) sits on the tile's
    // seam, where the nine samples straddle cells.
    let p = background_at(&d, &page, &light, 79.0, 73.5);
    // The back colour at half transparency over white: each channel halfway to 255.
    assert_eq!(p, Rgb(0x99, 0xB3, 0xCC), "the pattern back over the paper: {p:?}");
    // A marked cell takes the foreground: black at half transparency over white.
    let f = background_at(&d, &page, &light, 3.0, 2.4);
    assert_eq!(f, Rgb(0x80, 0x80, 0x80), "the pattern's marks are sampled too: {f:?}");
    // Read Mode's paper replaces the fill, so the caret contrasts against the reading paper.
    let reading = RenderOptions { read_paper: Some(SEPIA_PAPER), ..Default::default() };
    assert_eq!(background_at(&d, &page, &reading, 72.0, 72.0), SEPIA_PAPER, "Read Mode's paper hides the pattern");
    d.settings.page_pattern = None;
    assert_eq!(background_at(&d, &page, &light, 72.0, 72.0), Rgb(0x10, 0x10, 0x40), "clearing the fill shows the page colour");
}

/// A gradient the raster cannot draw (fewer than two finite-position stops) leaves the page
/// colour showing, as the PDF leaves it, instead of dropping it to paper white.
#[test]
fn a_gradient_that_cannot_paint_leaves_the_page_colour() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = Document::from_text("Hello WordCraft");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = l.pages[0].clone();
    let opts = RenderOptions::default();
    d.settings.page_color = Some(Rgb(255, 0, 0));
    d.settings.page_gradient = Some(Gradient {
        stops: vec![GradStop { pos: 0.0, color: Rgb(0, 0, 0), transparency: 0.0 }],
        kind: GradientKind::Linear { angle: 90.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    assert_eq!(opts.paper_of(&d), Rgb(255, 0, 0), "the page colour a gradient that paints nothing leaves");
    assert_eq!(opts.visible_fill(&d), Rgb(255, 0, 0), "and what the reader sees");
    assert_eq!(background_at(&d, &page, &opts, 5.0, 300.0), Rgb(255, 0, 0), "and what the caret sits on");
    let img = render_page(&d, &page, 1.0, &opts);
    let i = ((300 * img.width + 5) * 4) as usize;
    assert_eq!([img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]], [255, 0, 0], "the raster draws the page colour");
    // A gradient that does paint covers the page colour as before.
    if let Some(g) = d.settings.page_gradient.as_mut() {
        g.stops.push(GradStop { pos: 100.0, color: Rgb(0, 0, 255), transparency: 0.0 });
    }
    assert_eq!(opts.paper_of(&d), Rgb::WHITE, "a gradient that paints covers the page colour");
}

/// A document that keeps both a gradient and a pattern (a `.json` file can) shows the pattern
/// over the gradient, as the raster draws it: the fill a reader sees and the caret's colour
/// evaluate the pattern instead of returning the gradient before the pattern is looked at.
#[test]
fn a_pattern_composites_over_a_gradient_in_the_sampled_fill() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = Document::from_text("Hello WordCraft");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = l.pages[0].clone();
    let opts = RenderOptions::default();
    d.settings.page_gradient = Some(Gradient {
        stops: vec![GradStop { pos: 0.0, color: Rgb(0, 0, 0), transparency: 0.0 }, GradStop { pos: 100.0, color: Rgb(0, 0, 0), transparency: 0.0 }],
        kind: GradientKind::Linear { angle: 90.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    d.settings.page_pattern =
        Some(wordcraft_doc::PagePattern { preset: "pct10".into(), fore: Rgb(0, 0, 0), back: Rgb(255, 255, 255), transparency: 0.0 });
    // Opaque white pattern over the opaque black gradient: the page is white.
    assert_eq!(opts.visible_fill(&d), Rgb(255, 255, 255), "the pattern's back covers the gradient");
    assert_eq!(background_at(&d, &page, &opts, 79.0, 73.5), Rgb(255, 255, 255), "the caret sits on the pattern, not the gradient");
    let img = render_page(&d, &page, 1.0, &opts);
    let i = ((5 * img.width + 5) * 4) as usize;
    assert_eq!([img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]], [255, 255, 255], "the raster draws the pattern over the gradient");
}

/// The caret's gradient samples use the raster's premultiplied interpolation: a stop's colour
/// counts by its opacity, so an opaque-black to 60%-white gradient at 30% matches the page the
/// raster draws instead of a lighter blend that would pick the wrong caret colour.
#[test]
fn background_at_matches_the_rasters_premultiplied_gradient() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = Document::from_text("Hello WordCraft");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = l.pages[0].clone();
    let opts = RenderOptions::default();
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb(0, 0, 0), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb(255, 255, 255), transparency: 40.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let x = page.w * 0.3;
    let y = 300.0;
    let sampled = background_at(&d, &page, &opts, x, y);
    let img = render_page(&d, &page, 1.0, &opts);
    let i = ((y as u32 * img.width + x as u32) * 4) as usize;
    let drawn = [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]];
    assert!(drawn[0] > 60 && drawn[0] < 95, "the raster draws about 77 at 30%: {drawn:?}");
    assert!(
        sampled.0.abs_diff(drawn[0]) <= 6 && sampled.1.abs_diff(drawn[1]) <= 6 && sampled.2.abs_diff(drawn[2]) <= 6,
        "the sampled fill matches the raster: {sampled:?} vs {drawn:?}"
    );
}

/// The tile sampler counts the tile's wraps: a stroke that runs past the tile's edge continues
/// in the neighbouring tile, as the PDF's repeated marks do, so a point near the seam on a
/// `dkDnDiag` tile is inked by the neighbouring diagonal instead of left as a gap the PDF does
/// not have.
#[test]
fn a_pattern_stroke_wraps_across_the_tile_seam() {
    let mut d = Document::from_text("Hello WordCraft");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = l.pages[0].clone();
    let opts = RenderOptions::default();
    d.settings.page_pattern =
        Some(wordcraft_doc::PagePattern { preset: "dkDnDiag".into(), fore: Rgb(0, 0, 0), back: Rgb(255, 255, 255), transparency: 0.0 });
    let pattern = d.settings.page_pattern.as_ref().expect("pattern");
    // Tile-local (0.98, 0.01) in the second tile along each axis: only the wrapped diagonal of
    // the neighbouring tile covers it.
    let (x, y) = (8.0 + 8.0 * 0.98, 8.0 + 8.0 * 0.01);
    let sampled = media::page_pattern_at(pattern, &page, x, y, |c| c).expect("a pattern sample");
    assert_eq!(sampled, (Rgb(0, 0, 0), 1.0), "the wrapped stroke inks the seam point");
    assert_eq!(background_at(&d, &page, &opts, x, y), Rgb(0, 0, 0), "and the caret sees the ink");
    // The raster tile is marked there too (page point (16, 8) lies on the diagonal).
    let img = render_page(&d, &page, 1.0, &opts);
    let i = ((8 * img.width + 16) * 4) as usize;
    assert!(img.pixels[i] < 128, "the raster tile is inked at the seam: {}", img.pixels[i]);
}

/// A gradient's colour is sampled where the caret sits, not averaged over the page: at the two
/// ends of a black-to-white gradient it is black and white, so the caret (which inverts what it
/// sits on) contrasts differently at each end. The page's mean grey gave both ends the same.
#[test]
fn background_at_samples_a_page_gradient_where_the_caret_sits() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = Document::from_text("Hello WordCraft");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = l.pages[0].clone();
    let light = RenderOptions::default();
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb(0x00, 0x00, 0x00), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb(0xFF, 0xFF, 0xFF), transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let black_end = background_at(&d, &page, &light, 4.0, 300.0);
    let white_end = background_at(&d, &page, &light, page.w - 4.0, 300.0);
    assert!(black_end.luma() < 16.0, "the left end is black: {black_end:?}");
    assert!(white_end.luma() > 224.0, "the right end is white: {white_end:?}");
    assert!(contrast(black_end, Rgb::WHITE) > 7.0, "a white caret shows at the black end: {black_end:?}");
    assert!(contrast(white_end, Rgb::BLACK) > 7.0, "a black caret shows at the white end: {white_end:?}");
}

/// #299: a filled shape colours the caret's background only inside its outline: an
/// ellipse's corner shows what lies beneath, its centre the fill.
#[test]
fn background_follows_a_shapes_outline_not_its_box() {
    let opts = RenderOptions::default();
    let ellipse = Draw::Shape {
        rect: wordcraft_geom::Rect::new(100.0, 100.0, 200.0, 100.0),
        kind: ShapeKind::Ellipse,
        fill: Some(wordcraft_layout::display::Paint::solid(Rgb::BLACK)),
        stroke: None,
        stroke_width: 0.0,
        effects: Default::default(),
        corner: None,
        dash: Vec::new(),
        cap: Default::default(),
    };
    let at = |x: f32, y: f32| {
        let mut bg = [255.0; 3];
        blend_backgrounds(std::slice::from_ref(&ellipse), wordcraft_geom::Point::new(x, y), &opts, &mut bg, 0);
        bg
    };
    assert_eq!(at(200.0, 150.0), [0.0; 3], "the centre is the fill");
    assert_eq!(at(103.0, 103.0), [255.0; 3], "the box's corner is outside the ellipse");
    assert_eq!(at(350.0, 150.0), [255.0; 3], "outside the box");
}

#[test]
fn renders_text_dark_pixels() {
    let d = Document::from_text("Hello WordCraft");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    assert_eq!((img.width, img.height), (612, 792));
    // Somewhere in the first text line there are dark pixels; the margins are white.
    let dark = (72..300).flat_map(|x| (72..100).map(move |y| (x, y))).filter(|(x, y)| img.pixel(*x, *y)[0] < 128).count();
    assert!(dark > 30, "dark {dark}");
    assert_eq!(img.pixel(5, 5), [255, 255, 255, 255]);
    assert!(!img.to_png().is_empty());
}

/// Table Layout › Text Direction (#226): a turned cell's text is painted running down the
/// cell, not across it.
#[test]
fn turned_cell_text_is_painted_turned() {
    use wordcraft_doc::props::TextDirection;
    let ink = |dir: TextDirection| {
        let mut d = Document::from_text("before\nafter");
        let mut t = wordcraft_doc::Table::new(1, 2, 400.0);
        t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("WWWWWWWWWWWW", Default::default()))];
        t.rows[0].cells[0].props.text_direction = dir;
        d.insert_block(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(1), wordcraft_doc::Block::Table(t)).unwrap();
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
        // Dark pixels inside the first cell (x 72..272, clear of its borders), well below
        // the first text line.
        (80..264).flat_map(|x| (140..190).map(move |y| (x, y))).filter(|(x, y)| img.pixel(*x, *y)[0] < 128).count()
    };
    assert_eq!(ink(TextDirection::Horizontal), 0, "horizontal text stays in its line");
    assert!(ink(TextDirection::Down) > 30, "down");
    assert!(ink(TextDirection::Up) > 30, "up");
}

/// Shape Effects (#275): an outer shadow paints dark pixels beside the shape on the side it is
/// cast to, and none on the other; a glow surrounds it.
#[test]
fn shape_shadow_is_cast_offset_from_the_shape() {
    use wordcraft_doc::effects::{Glow, Shadow, ShapeEffects};
    use wordcraft_doc::para::InlineObject;
    let draw = |effects: ShapeEffects| {
        let mut d = Document::from_text("");
        let shape = InlineObject::Shape {
            kind: ShapeKind::Rectangle,
            w: 100.0,
            h: 60.0,
            fill: Some(wordcraft_doc::fill::Fill::solid(Rgb(0, 0, 255))),
            stroke: None,
            stroke_width: 0.0,
            float: Default::default(),
            story: None,
            freeform: None,
            effects,
            extra: Default::default(),
        };
        let at = wordcraft_doc::Pos { story: wordcraft_doc::StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 0 };
        d.insert_object(&at, shape, &Default::default()).unwrap();
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        render_page(&d, &l.pages[0], 1.0, &RenderOptions::default())
    };
    let plain = draw(ShapeEffects::default());
    let blue = |img: &Rendered| {
        let px: Vec<(u32, u32)> = (0..612)
            .flat_map(|x| (0..400).map(move |y| (x, y)))
            .filter(|(x, y)| matches!(img.pixel(*x, *y), [r, _, b, _] if r < 40 && b > 200))
            .collect();
        let (x0, x1) = (px.iter().map(|p| p.0).min().unwrap(), px.iter().map(|p| p.0).max().unwrap());
        let (y0, y1) = (px.iter().map(|p| p.1).min().unwrap(), px.iter().map(|p| p.1).max().unwrap());
        (x0, y0, x1, y1)
    };
    let (x0, y0, x1, y1) = blue(&plain);
    assert!(x1 - x0 > 90 && y1 - y0 > 50, "{:?}", (x0, y0, x1, y1));
    // Grey (not white, not blue) pixels in a strip just outside an edge.
    let grey = |img: &Rendered, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| {
        xs.flat_map(|x| ys.clone().map(move |y| (x, y)))
            .filter(|(x, y)| matches!(img.pixel(*x, *y), [r, g, b, _] if r < 200 && r == g && g == b))
            .count()
    };
    let right = |img: &Rendered| grey(img, x1 + 2..x1 + 6, y0 + 10..y1);
    let left = |img: &Rendered| grey(img, x0.saturating_sub(6)..x0.saturating_sub(2), y0 + 10..y1);
    assert_eq!((right(&plain), left(&plain)), (0, 0));
    let shadow = Shadow { color: Rgb::BLACK, transparency: 30.0, blur: 2.0, distance: 8.0, angle: 0.0, rot_with_shape: false };
    let img = draw(ShapeEffects { shadow: Some(shadow), ..Default::default() });
    assert_eq!(blue(&img), (x0, y0, x1, y1), "the shape itself is unchanged");
    assert!(right(&img) > 100, "shadow to the right: {}", right(&img));
    assert_eq!(left(&img), 0, "nothing on the left");
    let img = draw(ShapeEffects { glow: Some(Glow { color: Rgb(255, 0, 0), size: 6.0, transparency: 0.0 }), ..Default::default() });
    let reddish = |x: u32, y: u32| matches!(img.pixel(x, y), [r, g, _, _] if r > 200 && g < 200);
    assert!(reddish(x1 + 2, (y0 + y1) / 2) && reddish(x0 - 2, (y0 + y1) / 2), "glow on both sides");
}

/// #1500: gradient fills shade across the shape, circular ones from the centre out, and a
/// transparent fill lets what is behind show through.
#[test]
fn shape_gradients_and_transparency_are_drawn() {
    use std::sync::Arc;
    use wordcraft_doc::fill::{Fill, Gradient, GradientFlip, GradientKind, PathShape};
    use wordcraft_doc::para::{Float, InlineObject, Wrap};
    use wordcraft_doc::wordart::GradStop;
    let shape = |fill: Fill, x: f32| InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 100.0,
        h: 100.0,
        fill: Some(fill),
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::InFrontOfText, x, y: 0.0, ..Default::default() },
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let stops = vec![GradStop { pos: 0.0, color: Rgb::BLACK, transparency: 0.0 }, GradStop { pos: 100.0, color: Rgb::WHITE, transparency: 0.0 }];
    let grad = |kind| Fill::Gradient(Arc::new(Gradient { stops: stops.clone(), kind, tile: None, rot_with_shape: true, flip: GradientFlip::None }));
    let mut d = Document::from_text("");
    let at = wordcraft_doc::Pos { story: wordcraft_doc::StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 0 };
    // Left to right: top-to-bottom linear, circular, navy under 30%-opaque white.
    let objs = [
        shape(grad(GradientKind::Linear { angle: 90.0, scaled: false }), 0.0),
        shape(grad(GradientKind::Path { shape: PathShape::Circle, focus: [50.0; 4] }), 150.0),
        shape(Fill::solid(Rgb(0, 0, 0x80)), 300.0),
        shape(Fill::Solid { color: Rgb::WHITE, transparency: 70.0 }, 300.0),
    ];
    for o in objs.into_iter().rev() {
        d.insert_object(&at, o, &Default::default()).unwrap();
    }
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    // Each shape's frame (the dark corner of the linear one is its top-left pixel).
    let dark = |x0: u32, x1: u32| -> Vec<(u32, u32)> {
        (x0..x1).flat_map(|x| (0..400).map(move |y| (x, y))).filter(|(x, y)| img.pixel(*x, *y)[0] < 40).collect()
    };
    let lin = dark(60, 200);
    let (lx, ly) = (lin.iter().map(|p| p.0).min().unwrap(), lin.iter().map(|p| p.1).min().unwrap());
    let luma = |x: u32, y: u32| img.pixel(x, y)[0];
    assert!(
        luma(lx + 50, ly + 5) < luma(lx + 50, ly + 50) && luma(lx + 50, ly + 50) < luma(lx + 50, ly + 95),
        "dark at the top, light at the bottom"
    );
    let (cx, cy) = (lx + 150 + 50, ly + 50);
    assert!(luma(cx, cy) < 30 && luma(cx - 48, cy - 48) > 200, "black at the centre, white at the corners");
    let [r, _, b, _] = img.pixel(lx + 300 + 50, cy);
    assert!((150..230).contains(&b) && (60..120).contains(&r), "white over navy blends: {r} {b}");
}

#[test]
fn stem_darkening_follows_the_macos_curve() {
    assert_eq!(stem_darkening(0.0), 0.0);
    assert_eq!(stem_darkening(f64::NAN), 0.0);
    assert_eq!(stem_darkening(-5.0), 0.0);
    // Small text grows in proportion to its pixel size...
    assert!((stem_darkening(10.0) - 10.0 * 0.0121).abs() < 1e-9);
    // ...body text on a Retina screen hits the 0.3 px cap...
    assert_eq!(stem_darkening(30.0), 0.3);
    assert_eq!(stem_darkening(72.0), 0.3);
    // ...and display sizes aren't darkened at all.
    assert_eq!(stem_darkening(72.5), 0.0);
}

/// Ink in a raster: the sum of how far each pixel is from white.
fn ink(img: &Rendered) -> u64 {
    img.pixels.as_chunks::<4>().0.iter().map(|p| 255 - p[0] as u64).sum()
}

#[test]
fn text_darkening_adds_ink_on_screen_only() {
    let d = Document::from_text("Marketing analytics lead with twelve years of measurement work.");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let plain = render_page(&d, &l.pages[0], 2.0, &RenderOptions::default());
    let dark = render_page(&d, &l.pages[0], 2.0, &RenderOptions { text_darkening: 1.0, ..Default::default() });
    let (a, b) = (ink(&plain), ink(&dark));
    // About 0.3 px more on every edge of an 11 pt line at 2x: clearly more ink, not bold.
    assert!(b as f64 > a as f64 * 1.08 && (b as f64) < a as f64 * 1.6, "plain {a}, darkened {b}");
    // Off by default: exports and thumbnails are untouched.
    assert_eq!(RenderOptions::default().text_darkening, 0.0);
}

#[test]
fn text_darkening_is_a_strength() {
    let d = Document::from_text("Marketing analytics lead with twelve years of measurement work.");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let at = |strength: f32| ink(&render_page(&d, &l.pages[0], 2.0, &RenderOptions { text_darkening: strength, ..Default::default() }));
    // The system's lighter, default and stronger steps each add ink.
    let (none, light, default, strong) = (at(0.0), at(0.5), at(1.0), at(1.5));
    assert!(none < light && light < default && default < strong, "{none} {light} {default} {strong}");
    assert_eq!(none, ink(&render_page(&d, &l.pages[0], 2.0, &RenderOptions::default())));
    // No more than twice the default, and junk is no darkening at all.
    assert_eq!(at(2.0), at(50.0));
    assert_eq!(at(2.0), at(f32::INFINITY.min(f32::MAX)));
    for junk in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
        assert_eq!(at(junk), none, "{junk}");
    }
}

/// Inked pixels that are only partly covered (grey): an edge between two pixel rows.
fn grey(img: &Rendered) -> usize {
    img.pixels.as_chunks::<4>().0.iter().filter(|p| (40..215).contains(&p[0])).count()
}

/// The first and last pixel columns with any ink.
fn ink_columns(img: &Rendered) -> (usize, usize) {
    let w = img.width as usize;
    let inked: Vec<usize> = img.pixels.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[0] < 250).map(|(i, _)| i % w.max(1)).collect();
    (inked.iter().copied().min().unwrap_or(0), inked.iter().copied().max().unwrap_or(0))
}

/// The first and last pixel rows with any ink.
fn ink_row_span(img: &Rendered) -> (usize, usize) {
    let w = img.width as usize;
    let inked: Vec<usize> = img.pixels.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[0] < 250).map(|(i, _)| i / w.max(1)).collect();
    (inked.iter().copied().min().unwrap_or(0), inked.iter().copied().max().unwrap_or(0))
}

/// One line of flat-footed capitals in a bundled face: no letter dips under the baseline.
fn flat_capitals() -> (Document, wordcraft_layout::DocLayout) {
    let mut d = Document::from_text("THE FELT HILT FILE LIFT HEFT TILT");
    let styles = std::sync::Arc::make_mut(&mut d.styles);
    styles.default_chr.font = Some("Source Sans 3".into());
    styles.default_chr.size = Some(12.0);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    (d, l)
}

#[test]
fn a_snapped_baseline_ends_the_letters_on_a_whole_pixel_row() {
    let (d, l) = flat_capitals();
    let snap = RenderOptions { baseline_snap: true, ..Default::default() };
    // Scales that put the baseline at different places between two pixel rows.
    let mut sharper = 0;
    for scale in [1.0, 1.25, 1.45, 96.0 / 72.0 * 1.45, 2.0, 2.3] {
        let plain = render_page(&d, &l.pages[0], scale, &RenderOptions::default());
        let snapped = render_page(&d, &l.pages[0], scale, &snap);
        // The row under the letters' feet: all of it white once the baseline is on a pixel
        // boundary, where the unsnapped feet leave a grey row or end a row early.
        let (_, foot) = ink_row_span(&snapped);
        let w = snapped.width as usize;
        let foot_row = &snapped.pixels[foot * w * 4..(foot + 1) * w * 4];
        let darkest = foot_row.as_chunks::<4>().0.iter().map(|p| p[0]).min().unwrap_or(255);
        assert!(darkest < 16, "scale {scale}: the feet fill their last row (darkest pixel {darkest})");
        let (g0, g1) = (grey(&plain), grey(&snapped));
        assert!(g1 <= g0, "scale {scale}: grey pixels: plain {g0}, snapped {g1}");
        sharper += usize::from(g1 < g0);
        // The same weight, and nothing moves sideways.
        let (a, b) = (ink(&plain), ink(&snapped));
        assert!((b as f64 - a as f64).abs() < a as f64 * 0.02, "scale {scale}: ink: plain {a}, snapped {b}");
        assert_eq!(ink_columns(&plain), ink_columns(&snapped), "scale {scale}");
        // No more than half a pixel up or down.
        let ((t0, b0), (t1, b1)) = (ink_row_span(&plain), ink_row_span(&snapped));
        assert!(t0.abs_diff(t1) <= 1 && b0.abs_diff(b1) <= 1, "scale {scale}: plain {t0}..{b0}, snapped {t1}..{b1}");
    }
    assert!(sharper >= 3, "snapping sharpened {sharper} of 6 scales");
    // Off by default: exports and thumbnails are untouched.
    assert!(!RenderOptions::default().baseline_snap);
}

#[test]
fn rotated_views_keep_their_baselines() {
    let (d, l) = flat_capitals();
    let snap = RenderOptions { baseline_snap: true, ..Default::default() };
    let view = Affine::translate((300.0, -50.0)) * Affine::rotate(0.3) * Affine::scale(1.9);
    let plain = render_region(&d, &l.pages[0], 600, 300, view, &RenderOptions::default());
    assert!(ink(&plain) > 0);
    assert_eq!(plain.pixels, render_region(&d, &l.pages[0], 600, 300, view, &snap).pixels);
}

#[test]
fn darkening_thickens_stems_and_leaves_the_tops_and_feet_of_letters_alone() {
    let (d, l) = flat_capitals();
    let snap = RenderOptions { baseline_snap: true, ..Default::default() };
    let dark = RenderOptions { text_darkening: 1.0, ..snap.clone() };
    for scale in [1.0, 1.45, 2.0] {
        let plain = render_page(&d, &l.pages[0], scale, &snap);
        let darkened = render_page(&d, &l.pages[0], scale, &dark);
        // More ink, in the same pixel rows: nothing is added above the letters or under them
        // (the stroke this replaces put a third of a pixel of grey on both).
        assert!(ink(&darkened) as f64 > ink(&plain) as f64 * 1.05, "scale {scale}");
        assert_eq!(ink_row_span(&plain), ink_row_span(&darkened), "scale {scale}");
        // Sideways, less than a pixel each way.
        let ((l0, r0), (l1, r1)) = (ink_columns(&plain), ink_columns(&darkened));
        assert!(l1 <= l0 && l0 - l1 <= 1 && r1 >= r0 && r1 - r0 <= 1, "scale {scale}: plain {l0}..{r0}, darkened {l1}..{r1}");
    }
}

#[test]
fn widening_moves_edges_sideways_away_from_the_ink() {
    // A 10 x 10 square with a 4 x 4 hole, the hole running the other way round.
    let mut ring = kurbo::Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.1);
    ring.move_to((3.0, 3.0));
    for p in [(3.0, 7.0), (7.0, 7.0), (7.0, 3.0)] {
        ring.line_to(p);
    }
    ring.close_path();
    for path in [ring.clone(), ring.reverse_subpaths()] {
        let wide = widened(&path, 0.5);
        // The square is 1 wider and the hole 1 narrower; neither is any taller.
        let b = wide.bounding_box();
        assert_eq!((b.x0, b.x1, b.y0, b.y1), (-0.5, 10.5, 0.0, 10.0));
        assert!((wide.area().abs() - (11.0 * 10.0 - 3.0 * 4.0)).abs() < 1e-9, "{}", wide.area());
        assert_eq!(wide.elements().len(), path.elements().len());
    }
    // A round shape: wider, no taller, and its top and bottom points stay put.
    let disc = kurbo::Circle::new((0.0, 0.0), 5.0).to_path(1e-3);
    let b = widened(&disc, 0.25).bounding_box();
    assert!((b.width() - 10.5).abs() < 0.02 && (b.height() - 10.0).abs() < 0.02, "{b:?}");
    // Nothing to widen, or nothing to widen by: the path comes back as it was.
    let line = BezPath::from_vec(vec![kurbo::PathEl::MoveTo((0.0, 0.0).into()), kurbo::PathEl::LineTo((5.0, 5.0).into())]);
    for (path, d) in [(&line, 0.5), (&ring, 0.0), (&ring, -1.0), (&ring, f64::NAN), (&ring, f64::INFINITY), (&BezPath::new(), 0.5)] {
        assert_eq!(widened(path, d).elements(), path.elements(), "{d}");
    }
    // Hostile outlines don't panic: points that aren't numbers, and one point repeated.
    let mut odd = BezPath::new();
    odd.move_to((f64::NAN, 0.0));
    odd.line_to((1.0, f64::INFINITY));
    odd.quad_to((2.0, 2.0), (0.0, 0.0));
    let _ = widened(&odd, 0.5);
    let mut same = BezPath::new();
    same.move_to((1.0, 1.0));
    for _ in 0..50 {
        same.line_to((1.0, 1.0));
    }
    same.line_to((4.0, 1.0));
    same.line_to((4.0, 5.0));
    same.close_path();
    assert_eq!(widened(&same, 0.5).elements().len(), same.elements().len());
}

/// The sum of one colour channel's distance from white.
fn channel_ink(img: &Rendered, channel: usize) -> u64 {
    img.pixels.as_chunks::<4>().0.iter().map(|p| 255 - p[channel] as u64).sum()
}

#[test]
fn lcd_text_takes_each_channel_from_around_its_own_stripe() {
    let d = Document::from_text("Nobody has assembled this board yet. Italic and round strokes gain the most.");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let (w, h) = (700, 200);
    let view = Affine::scale(1.25);
    let lcd = |order| RenderOptions { lcd: Some(order), ..Default::default() };
    let grey = render_region(&d, &l.pages[0], w, h, view, &RenderOptions::default());
    let rgb = render_region(&d, &l.pages[0], w, h, view, &lcd(LcdOrder::Rgb));
    let bgr = render_region(&d, &l.pages[0], w, h, view, &lcd(LcdOrder::Bgr));
    assert!(ink(&grey) > 0);
    // The page a third of a pixel to the right and to the left, in greyscale.
    let moved = |dx: f64| render_region(&d, &l.pages[0], w, h, Affine::translate((dx, 0.0)) * view, &RenderOptions::default());
    let (right, left) = (moved(1.0 / 3.0), moved(-1.0 / 3.0));
    let mut coloured = 0;
    let rasters = [&grey, &rgb, &bgr, &right, &left].map(|r| r.pixels.as_chunks::<4>().0);
    for i in 0..rasters[0].len() {
        let [g, c, m, r, l] = rasters.map(|px| px[i]);
        // Green sits in the middle of the pixel: it and the alpha are the greyscale raster's.
        assert_eq!((c[1], c[3]), (g[1], g[3]));
        // Red is what a pixel a third to the left would see, blue a third to the right.
        assert_eq!((c[0], c[2]), (r[0], l[2]), "pixel {i}");
        // BGR stripes are the mirror image.
        assert_eq!((m[0], m[1], m[2], m[3]), (c[2], c[1], c[0], c[3]));
        coloured += usize::from(c[0] != c[2]);
    }
    assert!(coloured > 200, "{coloured} pixels have red and blue apart");
    // No colour cast: each channel carries the same ink, to within a hundredth.
    let [r, g, b] = [0, 1, 2].map(|c| channel_ink(&rgb, c) as f64);
    assert!((r - g).abs() < g * 0.01 && (b - g).abs() < g * 0.01, "{r} {g} {b}");
    // Off by default: exports and thumbnails are untouched.
    assert_eq!(RenderOptions::default().lcd, None);
}

#[test]
fn lcd_changes_nothing_but_text() {
    let lcd = RenderOptions { lcd: Some(LcdOrder::Rgb), ..Default::default() };
    // A page with no text: the same raster, from one pass.
    let mut blank = Document::from_text("");
    blank.settings.page_color = Some(Rgb(0x20, 0x60, 0xA0));
    let l = layout(&blank, &mut LayoutCache::new(), &LayoutOptions::default());
    assert_eq!(render_page(&blank, &l.pages[0], 0.5, &lcd).pixels, render_page(&blank, &l.pages[0], 0.5, &RenderOptions::default()).pixels);
    // A page with text on a page colour: pixels differ only where the text is.
    let mut d = Document::from_text("Coloured paper under one line of text.");
    d.settings.page_color = Some(Rgb(0xFF, 0xF0, 0xC0));
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let (grey, sub) = (render_page(&d, &l.pages[0], 1.25, &RenderOptions::default()), render_page(&d, &l.pages[0], 1.25, &lcd));
    let w = grey.width as usize;
    let paper = grey.pixels[..4].to_vec();
    let inked: Vec<usize> = grey.pixels.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[..] != paper[..]).map(|(i, _)| i).collect();
    let (top, bottom) = (inked.iter().map(|i| i / w).min().unwrap(), inked.iter().map(|i| i / w).max().unwrap());
    let (first, last) = (inked.iter().map(|i| i % w).min().unwrap(), inked.iter().map(|i| i % w).max().unwrap());
    let mut changed = 0;
    for (i, (a, b)) in grey.pixels.as_chunks::<4>().0.iter().zip(sub.pixels.as_chunks::<4>().0).enumerate() {
        if a != b {
            changed += 1;
            let (x, y) = (i % w, i / w);
            assert!((top..=bottom).contains(&y) && x + 1 >= first && x <= last + 1, "pixel {x},{y} is outside the text");
        }
    }
    assert!(changed > 50, "{changed}");
}

#[test]
fn lcd_channels_never_exceed_the_alpha() {
    // Premultiplied pixels: a colour above its alpha would be brighter than white.
    let mut px = vec![10, 20, 30, 40, 200, 200, 200, 255];
    take_lcd_channels(&mut px, &[90, 0, 0, 255, 7, 0, 0, 255], &[0, 0, 80, 255, 0, 0, 9, 255]);
    assert_eq!(px, [40, 20, 40, 40, 7, 200, 9, 255]);
    // Rasters of other sizes leave the rest alone and don't panic.
    let mut px = vec![1, 2, 3, 255, 4, 5, 6, 255, 9];
    take_lcd_channels(&mut px, &[50, 0, 0, 255], &[]);
    assert_eq!(px, [1, 2, 3, 255, 4, 5, 6, 255, 9]);
}

/// The glyph runs of `text` in a bundled face at 12 pt, as the page draws them, each changed by
/// `change`; and the area they are in.
fn glyph_runs(text: &str, change: impl Fn(&mut Draw)) -> (Document, Vec<Draw>, wordcraft_geom::Rect) {
    let mut d = Document::from_text(text);
    let styles = std::sync::Arc::make_mut(&mut d.styles);
    styles.default_chr.font = Some("Source Sans 3".into());
    styles.default_chr.size = Some(12.0);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let mut runs: Vec<Draw> = page_layers(&d, page, &DisplayOptions::default())
        .into_iter()
        .flat_map(|(_, items)| items)
        .filter(|it| matches!(it, Draw::Glyphs { .. }))
        .collect();
    assert!(!runs.is_empty());
    runs.iter_mut().for_each(change);
    (d, runs, wordcraft_geom::Rect::new(0.0, 0.0, page.w, 200.0))
}

/// How much is drawn on nothing: the sum of the pixels' opacity.
fn opacity(img: &Rendered) -> u64 {
    img.pixels.as_chunks::<4>().0.iter().map(|p| p[3] as u64).sum()
}

#[test]
fn synthetic_bold_is_darkened_too() {
    // A face with no bold of its own is made bold by stroking its outlines. The stroke reaches
    // further than the darkening does, so it has to stroke the darkened outline: the darkening
    // then moves the bold text's edges as far as the regular text's, and adds about as much ink.
    let added = |bold: bool, scale: f32| {
        let (d, runs, area) = glyph_runs("Bold made by stroking the outline", |run| {
            if let Draw::Glyphs { synth_bold, .. } = run {
                *synth_bold = bold;
            }
        });
        let dark = RenderOptions { text_darkening: 1.0, ..Default::default() };
        let (plain, darkened) =
            (opacity(&render_items(&d, &runs, area, scale, &RenderOptions::default())), opacity(&render_items(&d, &runs, area, scale, &dark)));
        assert!(plain > 0 && darkened > plain, "bold {bold}: plain {plain}, darkened {darkened}");
        (darkened - plain) as f64
    };
    for scale in [1.0, 2.0] {
        let (regular, bold) = (added(false, scale), added(true, scale));
        assert!(bold > regular * 0.75, "scale {scale}: ink added: {regular} regular, {bold} bold");
    }
}

#[test]
fn stretched_hinted_text_is_darkened_as_far_as_unstretched() {
    // One letter, hinted, at its own width and scaled to 400 % (`w:w`): the darkening moves each
    // edge the same distance on screen, so it adds about the same ink to both.
    let added = |stretch: f32| {
        let (d, runs, area) = glyph_runs("H", |run| {
            if let Draw::Glyphs { x_scale, .. } = run {
                *x_scale = stretch;
            }
        });
        let hint = RenderOptions { hinting: true, ..Default::default() };
        let dark = RenderOptions { text_darkening: 1.0, ..hint.clone() };
        let (plain, darkened) = (opacity(&render_items(&d, &runs, area, 2.0, &hint)), opacity(&render_items(&d, &runs, area, 2.0, &dark)));
        assert!(darkened > plain, "stretch {stretch}: plain {plain}, darkened {darkened}");
        (darkened - plain) as f64
    };
    let (own, stretched) = (added(1.0), added(4.0));
    assert!(stretched < own * 1.5 && stretched > own * 0.6, "ink added: {own} unstretched, {stretched} stretched");
    // The conversion itself: a widening of `px` device pixels, in outline units, is `px` again
    // once the outline is on screen.
    for (hinted, font_px, stretch) in [(true, 0.02, 1.0), (true, 0.02, 4.0), (false, 0.02, 1.0), (false, 0.02, 4.0)] {
        let on_screen = if hinted { stretch } else { font_px * stretch };
        assert!((0.25 / widen_unit(hinted, font_px, stretch) * on_screen - 0.25).abs() < 1e-12, "{hinted} {stretch}");
    }
}

#[test]
fn an_area_rendered_to_a_pixel_size_fills_it_and_keeps_its_text_on_the_grid() {
    let (d, l) = flat_capitals();
    let page = &l.pages[0];
    let area = wordcraft_geom::Rect::new(0.0, 0.0, page.w, page.h);
    let snap = RenderOptions { baseline_snap: true, ..Default::default() };
    // A page 1746.155 × 2469.544 pixels at its scale, made 1746 × 2470: a pixel in two thousand off each way.
    let scale = 1746.155 / page.w;
    let (w, h) = (1746, (page.h * scale).round() as u32 + 1);
    let exact = render_area_to(&d, page, area, w, h, &snap);
    assert_eq!((exact.width, exact.height), (w, h));
    // One scale gives the next whole pixel up each way: not the size asked for.
    let up = render_area(&d, page, area, scale, &snap);
    assert_eq!(up.width, 1747);
    // The text is as it is at the page's own scale, feet on a whole pixel row: scaled that little differently
    // across and down, the page is still upright.
    let foot_is_dark = |img: &Rendered| {
        let (_, foot) = ink_row_span(img);
        let w = img.width as usize;
        img.pixels[foot * w * 4..(foot + 1) * w * 4].as_chunks::<4>().0.iter().map(|p| p[0]).min().unwrap_or(255) < 16
    };
    assert!(foot_is_dark(&exact) && foot_is_dark(&up));
    assert!(is_upright(Affine::scale_non_uniform(2.0, 2.002)) && is_upright(Affine::scale_non_uniform(2.933, 2.9334)));
    assert!(!is_upright(Affine::scale_non_uniform(2.0, 2.01)));
    // Hostile sizes and areas: clamped, never a panic.
    for (area, w, h) in [
        (wordcraft_geom::Rect::new(0.0, 0.0, 0.0, 0.0), 10, 10),
        (wordcraft_geom::Rect::new(f32::NAN, f32::INFINITY, f32::NAN, -5.0), 10, 10),
        (area, 0, 0),
        (area, u32::MAX, 3),
    ] {
        let img = render_area_to(&d, page, area, w, h, &snap);
        assert!(img.width >= 1 && img.height >= 1 && img.pixels.len() == img.width as usize * img.height as usize * 4);
    }
}

#[test]
fn hinting_sharpens_screen_text_without_making_it_bolder_or_moving_it() {
    let mut d =
        Document::from_text("Every Thursday evening the old print shop fills with people who make things. Painters set up by the north windows.");
    // A bundled face at a fixed size, so the pixel thresholds below do not follow the machine's
    // default-font substitution.
    let styles = std::sync::Arc::make_mut(&mut d.styles);
    styles.default_chr.font = Some("Source Sans 3".into());
    styles.default_chr.size = Some(12.0);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    // 100 % zoom on a 145 % desktop: glyph edges land between pixels.
    let scale = 96.0 / 72.0 * 1.45;
    let plain = render_page(&d, &l.pages[0], scale, &RenderOptions::default());
    let hinted = render_page(&d, &l.pages[0], scale, &RenderOptions { hinting: true, ..Default::default() });
    // Fewer grey pixels: the baseline, x-height and cap height fill whole pixel rows. Only
    // horizontal edges snap (the vertical stems stay put), so on the bundled face the drop is
    // 4 to 5 %: asked for at least 3 %.
    let (g0, g1) = (grey(&plain), grey(&hinted));
    assert!((g1 as f64) < g0 as f64 * 0.97, "grey pixels: plain {g0}, hinted {g1}");
    // The same weight, as FreeType's light hinting draws it: no darker than a few percent.
    let (a, b) = (ink(&plain), ink(&hinted));
    assert!(b as f64 > a as f64 * 0.95 && (b as f64) < a as f64 * 1.12, "ink: plain {a}, hinted {b}");
    // Nothing moves sideways: the text starts and ends in the same pixel columns.
    let ((l0, r0), (l1, r1)) = (ink_columns(&plain), ink_columns(&hinted));
    assert!(l0.abs_diff(l1) <= 1 && r0.abs_diff(r1) <= 1, "plain {l0}..{r0}, hinted {l1}..{r1}");
    // Off by default: exports and thumbnails are untouched.
    assert!(!RenderOptions::default().hinting);
}

#[test]
fn rotated_or_mirrored_views_are_not_hinted() {
    let d = Document::from_text("Rotated text stays as the font draws it.");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let hint = RenderOptions { hinting: true, ..Default::default() };
    for view in [
        Affine::translate((300.0, -50.0)) * Affine::rotate(0.3) * Affine::scale(1.9),
        Affine::translate((600.0, 0.0)) * Affine::scale_non_uniform(-1.9, 1.9),
        Affine::scale_non_uniform(1.9, 2.4),
    ] {
        let plain = render_region(&d, &l.pages[0], 600, 300, view, &RenderOptions::default());
        let hinted = render_region(&d, &l.pages[0], 600, 300, view, &hint);
        assert!(ink(&plain) > 0, "{view:?}");
        assert_eq!(plain.pixels, hinted.pixels, "{view:?}");
    }
    assert!(is_upright(Affine::translate((3.5, 7.25)) * Affine::scale(1.93)));
    assert!(!is_upright(Affine::scale(f64::NAN)));
    assert!(!is_upright(Affine::scale(0.0)));
}

#[test]
fn page_picture_is_painted_behind_the_text() {
    let png = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 200, 30, 255])).clone()),
        image::ImageFormat::Png,
    )
    .unwrap();
    let mut d = Document::new();
    d.media.insert("bg.png".into(), Arc::new(png));
    for kind in ["tile", "frame"] {
        d.settings.page_picture =
            Some(wordcraft_doc::PagePicture { media: "bg.png".into(), fill_type: kind.into(), title: String::new(), transparency: 0.0 });
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
        let i = ((300 * img.width + 300) * 4) as usize;
        assert_eq!(&img.pixels[i..i + 3], &[10, 200, 30], "{kind}");
    }
    // Centred once at its own size (8 px = 6 pt), the rest of the page paper.
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "bg.png".into(), fill_type: "center".into(), title: String::new(), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    let px = |x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]]
    };
    assert_eq!(px(img.width / 2, img.height / 2), [10, 200, 30], "centred");
    assert_eq!(px(5, 5), [255, 255, 255], "only in the middle");
    // An undecodable picture leaves the paper alone.
    d.media.insert("bg.png".into(), Arc::new(b"junk".to_vec()));
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    assert_eq!(&img.pixels[0..3], &[255, 255, 255]);
}

/// A gradient page background runs at its angle across the whole page.
#[test]
fn page_gradient_is_painted_left_to_right_and_top_to_bottom() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = Document::new();
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb(255, 0, 0), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb(0, 0, 255), transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    let px = |x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]]
    };
    let (left, mid, right) = (px(2, 300), px(img.width / 2, 300), px(img.width - 3, 300));
    assert!(left[0] > 200 && left[2] < 40, "left is red: {left:?}");
    assert!(right[2] > 200 && right[0] < 40, "right is blue: {right:?}");
    assert!(mid[0] > 80 && mid[2] > 80, "middle is between them: {mid:?}");
    // 90° runs downwards instead.
    if let Some(g) = d.settings.page_gradient.as_mut() {
        g.kind = GradientKind::Linear { angle: 90.0, scaled: false };
    }
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    let top = &img.pixels[((5 * img.width + 300) * 4) as usize..][..3];
    let bottom = &img.pixels[(((img.height - 5) * img.width + 300) * 4) as usize..][..3];
    assert!(top[0] > 200 && bottom[2] > 200, "top red, bottom blue: {top:?} {bottom:?}");
}

/// A pattern page background repeats its two colours over the page.
#[test]
fn page_pattern_is_painted_as_its_tile() {
    let mut d = Document::new();
    d.settings.page_pattern =
        Some(wordcraft_doc::PagePattern { preset: "lgCheck".into(), fore: Rgb(20, 40, 60), back: Rgb(230, 240, 250), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    let px = |x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]]
    };
    // The 8 pt tile's first and fourth quarters are ink, the other two its paper.
    assert_eq!(px(2, 2), [20, 40, 60]);
    assert_eq!(px(6, 6), [20, 40, 60]);
    assert_eq!(px(6, 2), [230, 240, 250]);
    assert_eq!(px(10, 10), [20, 40, 60], "the tile repeats");
}

/// #589: Print Markup widens a page by its comment column (`page.markup`), which is not part of
/// the page's fill. A pattern covers the document page and stops there, and a gradient runs
/// across it, so neither paints nor stretches over the balloons.
#[test]
fn page_fill_stops_at_the_markup_column() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    const MARKUP: f32 = 100.0;
    let at = |img: &Rendered, x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]]
    };
    let mut d = Document::new();
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let mut page = l.pages[0].clone();
    let doc_w = page.w as u32;
    page.w += MARKUP;
    page.markup = MARKUP;
    d.settings.page_pattern =
        Some(wordcraft_doc::PagePattern { preset: "lgCheck".into(), fore: Rgb(20, 40, 60), back: Rgb(230, 240, 250), transparency: 0.0 });
    let img = render_page(&d, &page, 1.0, &RenderOptions::default());
    assert_eq!(at(&img, 6, 2), [230, 240, 250], "the pattern's back colour on the document page");
    assert_eq!(at(&img, doc_w + 6, 2), [255, 255, 255], "the comment column stays on the paper");
    // A horizontal gradient ends at the document page's right edge, not the widened one.
    d.settings.page_pattern = None;
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb(255, 0, 0), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb(0, 0, 255), transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let img = render_page(&d, &page, 1.0, &RenderOptions::default());
    let right = at(&img, doc_w - 4, 300);
    assert!(right[2] > 230 && right[0] < 24, "the gradient's blue end is at the document page's edge: {right:?}");
    assert_eq!(at(&img, doc_w + 4, 300), [255, 255, 255], "and it doesn't stretch over the comment column");
}

/// A translucent page fill composites over the page's paper, not over `page_color` — the
/// fallback older readers use, which `design.pageFill` writes as a gradient's first stop or a
/// pattern's back colour. Blending over that made a 50% gradient's left end solid, and left a
/// pattern at full transparency showing its back colour instead of the paper.
#[test]
fn translucent_page_fills_composite_over_the_paper() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let paper = Rgb(0x20, 0xC0, 0x40);
    let opts = RenderOptions { paper, ..Default::default() };
    let at = |img: &Rendered, x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]]
    };
    let mut d = Document::new();
    d.settings.page_color = Some(Rgb(255, 0, 0));
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb(255, 0, 0), transparency: 50.0 },
            GradStop { pos: 100.0, color: Rgb(0, 0, 255), transparency: 50.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &opts);
    let left = at(&img, 2, 300);
    let want = [143, 96, 32];
    assert!(left.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 8), "the left end is half red over the paper {want:?}: {left:?}");
    // A pattern at full transparency is the paper alone; its back colour is not the paper.
    d.settings.page_gradient = None;
    d.settings.page_pattern =
        Some(wordcraft_doc::PagePattern { preset: "lgCheck".into(), fore: Rgb(0, 0, 0), back: Rgb(255, 255, 255), transparency: 100.0 });
    d.settings.page_color = Some(Rgb(255, 255, 255));
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &opts);
    assert_eq!(at(&img, 2, 2), [paper.0, paper.1, paper.2], "an invisible pattern leaves the paper");
    assert_eq!(at(&img, 6, 2), [paper.0, paper.1, paper.2], "over the whole tile");
    // At 50% the tile's ink and back colour composite over the paper too.
    if let Some(p) = d.settings.page_pattern.as_mut() {
        p.transparency = 50.0;
    }
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &opts);
    let ink = at(&img, 2, 2);
    assert!(ink.iter().zip([16, 96, 32]).all(|(a, b)| a.abs_diff(b) <= 8), "half black ink over the paper: {ink:?}");
    let back = at(&img, 6, 2);
    assert!(back.iter().zip([143, 223, 159]).all(|(a, b)| a.abs_diff(b) <= 8), "half the back colour over the paper: {back:?}");
}

/// A narrow stop inside a rectangle's span is sampled itself: the midpoints of the segments on
/// either side of it are grey128 (readable against black text), so a black stop between two white
/// neighbours would otherwise be missed.
#[test]
fn visible_fills_in_samples_the_stops_inside_the_rectangles() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = Document::new();
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb::WHITE, transparency: 0.0 },
            GradStop { pos: 49.9, color: Rgb::WHITE, transparency: 0.0 },
            GradStop { pos: 50.0, color: Rgb::BLACK, transparency: 0.0 },
            GradStop { pos: 50.1, color: Rgb::WHITE, transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb::WHITE, transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let rect = Rect::new(page.w * 0.2, page.h * 0.2, page.w * 0.61, page.h * 0.6);
    let fills = RenderOptions::default().visible_fills_in(&d, page, &[rect]);
    assert!(fills.iter().any(|c| c.luma() < 8.0), "the black stop inside the rect is sampled: {fills:?}");
}

/// A narrow gradient stop interval can hide a failing colour away from its midpoint: for stops at
/// 50.61% red and 51.69% green, a blend near 50.9% reaches only ~3.9:1 against black, while the
/// interval's endpoints and its midpoint reach 4.5:1 or more. Samples distributed inside each
/// interval catch it.
#[test]
fn visible_fills_in_samples_inside_each_gradient_stop_interval() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = Document::new();
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb::WHITE, transparency: 0.0 },
            GradStop { pos: 50.61, color: Rgb(255, 0, 0), transparency: 0.0 },
            GradStop { pos: 51.69, color: Rgb(0, 255, 0), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb::WHITE, transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let rect = Rect::new(page.w * 0.12, page.h * 0.2, page.w * 0.88, page.h * 0.6);
    let fills = RenderOptions::default().visible_fills_in(&d, page, &[rect]);
    let worst = fills.iter().map(|c| contrast(*c, Rgb::BLACK)).fold(f32::INFINITY, f32::min);
    assert!(worst < 4.5, "the reddish interior blend fails 4.5:1 against black: {worst} in {fills:?}");
}

/// Accessibility fill samples include the page picture: an opaque picture replaces the fill it
/// covers, a translucent one blends over it, and Read Mode's paper still wins.
#[test]
fn visible_fills_in_composites_the_page_picture() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let white = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]))),
        image::ImageFormat::Png,
    )
    .unwrap();
    let mut d = Document::new();
    d.media.insert("bg.png".into(), Arc::new(white));
    d.settings.page_color = Some(Rgb(255, 255, 255));
    d.settings.page_gradient = Some(Gradient {
        stops: vec![GradStop { pos: 0.0, color: Rgb(0, 0, 0), transparency: 0.0 }, GradStop { pos: 100.0, color: Rgb(0, 0, 0), transparency: 0.0 }],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "bg.png".into(), fill_type: "frame".into(), title: String::new(), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let rect = Rect::new(page.w * 0.2, page.h * 0.2, page.w * 0.6, page.h * 0.2);
    let light = RenderOptions::default();
    let fills = light.visible_fills_in(&d, page, &[rect]);
    assert!(!fills.is_empty() && fills.iter().all(|c| *c == Rgb(255, 255, 255)), "the white picture covers the black gradient: {fills:?}");
    let whole = light.visible_fills_in(&d, page, &[]);
    assert!(!whole.is_empty() && whole.iter().all(|c| *c == Rgb(255, 255, 255)), "the whole-page fallback too: {whole:?}");
    d.settings.page_picture.as_mut().unwrap().transparency = 50.0;
    let mid = light.visible_fills_in(&d, page, &[rect]);
    assert!(mid.iter().all(|c| c.0.abs_diff(128) <= 2 && c.1.abs_diff(128) <= 2 && c.2.abs_diff(128) <= 2), "half white over black: {mid:?}");
    let read = RenderOptions { read_paper: Some(Rgb(200, 200, 200)), ..Default::default() };
    assert_eq!(read.visible_fills_in(&d, page, &[rect]), vec![Rgb(200, 200, 200)]);
}

/// A fully transparent picture (transparency below 100, pixels alpha 0) leaves the gradient
/// unchanged: the stop-aware sampler still includes a narrow dark stop inside the rectangle.
#[test]
fn visible_fills_in_keeps_gradient_stops_under_a_transparent_picture() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let clear = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 0]))),
        image::ImageFormat::Png,
    )
    .unwrap();
    let mut d = Document::new();
    d.media.insert("clear.png".into(), Arc::new(clear));
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb(255, 255, 255), transparency: 0.0 },
            GradStop { pos: 24.0, color: Rgb(255, 255, 255), transparency: 0.0 },
            GradStop { pos: 25.0, color: Rgb(0, 0, 0), transparency: 0.0 },
            GradStop { pos: 26.0, color: Rgb(255, 255, 255), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb(255, 255, 255), transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "clear.png".into(), fill_type: "frame".into(), title: String::new(), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let rect = Rect::new(page.w * 0.12, page.h * 0.2, page.w * 0.76, page.h * 0.2);
    let fills = RenderOptions::default().visible_fills_in(&d, page, &[rect]);
    assert!(fills.iter().any(|c| c.luma() < 8.0), "the black stop is sampled through the transparent picture: {fills:?}");
}

/// A pattern under a picture has two colours (its ink and its gaps): both are sampled where the
/// text sits, so ink between the picture's sample points is not missed.
#[test]
fn visible_fills_in_samples_the_pattern_under_a_picture() {
    use wordcraft_doc::pattern::PagePattern;
    let clear = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 0]))),
        image::ImageFormat::Png,
    )
    .unwrap();
    let mut d = Document::new();
    d.media.insert("clear.png".into(), Arc::new(clear));
    d.settings.page_color = Some(Rgb(255, 255, 255));
    d.settings.page_pattern = Some(PagePattern { preset: "pct10".into(), fore: Rgb(0, 0, 0), back: Rgb(255, 255, 255), transparency: 0.0 });
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "clear.png".into(), fill_type: "frame".into(), title: String::new(), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    // A 16-point rectangle whose grid points fall on tile seams (white for pct10) while black
    // ink sits inside it at (75.0, 74.4): only real pattern positions find the ink.
    let rect = Rect::new(72.0, 72.0, 16.0, 16.0);
    let fills = RenderOptions::default().visible_fills_in(&d, page, &[rect]);
    assert!(fills.iter().any(|c| c.luma() < 8.0), "the pattern's ink is sampled at a real ink position: {fills:?}");
    assert!(fills.iter().any(|c| c.luma() > 247.0), "the pattern's gaps are sampled too: {fills:?}");
}

/// An opaque picture hides the pattern ink under it: a rectangle over hidden ink has no black
/// sample, while a transparent window over another ink mark still yields it.
#[test]
fn visible_fills_in_hides_pattern_ink_under_an_opaque_picture() {
    use wordcraft_doc::pattern::PagePattern;
    let mut d = Document::new();
    d.settings.page_color = Some(Rgb(255, 255, 255));
    d.settings.page_pattern = Some(PagePattern { preset: "pct10".into(), fore: Rgb(0, 0, 0), back: Rgb(255, 255, 255), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let (pw, ph) = (l.pages[0].w.ceil() as u32, l.pages[0].h.ceil() as u32);
    let mut img = image::RgbaImage::from_pixel(pw, ph, image::Rgba([255, 255, 255, 255]));
    for y in 76..79 {
        for x in 72..74 {
            img.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
        }
    }
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img), image::ImageFormat::Png).unwrap();
    d.media.insert("window.png".into(), Arc::new(png));
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "window.png".into(), fill_type: "frame".into(), title: String::new(), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let light = RenderOptions::default();
    // Cell (74..76) x (73.6..75.2) is ink hidden under the opaque picture: no black there.
    let hidden = light.visible_fills_in(&d, page, &[Rect::new(73.0, 73.0, 4.0, 3.0)]);
    assert!(hidden.iter().all(|c| c.luma() > 247.0), "hidden ink is not reported as a sample: {hidden:?}");
    // Cell (72..74) x (76.8..78.4) lies under the transparent window: its ink is visible.
    let windowed = light.visible_fills_in(&d, page, &[Rect::new(71.0, 76.0, 4.0, 3.5)]);
    assert!(windowed.iter().any(|c| c.luma() < 8.0), "visible ink through the window is sampled: {windowed:?}");
}

/// A pattern scan at huge page coordinates (where an f32 step can vanish) stays bounded and
/// returns samples instead of looping forever.
#[test]
fn visible_fills_in_handles_patterns_at_huge_page_coordinates() {
    use wordcraft_doc::pattern::PagePattern;
    let mut d = Document::new();
    d.last_section.page_w = 134_217_728.0;
    d.last_section.page_h = 134_217_728.0;
    d.settings.page_pattern = Some(PagePattern { preset: "pct10".into(), fore: Rgb(0, 0, 0), back: Rgb(255, 255, 255), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let rect = Rect::new(134_217_728.0 - 32.0, 134_217_728.0 - 32.0, 16.0, 16.0);
    let fills = RenderOptions::default().visible_fills_in(&d, page, &[rect]);
    assert!(!fills.is_empty(), "samples return at huge coordinates");
}

/// Picture samples for a text rectangle read the picture where the rectangle sits, not on the
/// gradient line through the page centre: a black band low on the page stays black for text there
/// and the white band above stays white for text at the top.
#[test]
fn visible_fills_in_samples_pictures_inside_the_text_rectangle() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let bands = image::RgbaImage::from_fn(8, 8, |_, y| if y < 3 { image::Rgba([255, 255, 255, 255]) } else { image::Rgba([0, 0, 0, 255]) });
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(bands), image::ImageFormat::Png).unwrap();
    let mut d = Document::new();
    d.media.insert("bands.png".into(), Arc::new(png));
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb(255, 255, 255), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb(255, 255, 255), transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "bands.png".into(), fill_type: "frame".into(), title: String::new(), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let light = RenderOptions::default();
    for (top, want) in [(0.08, Rgb(255, 255, 255)), (0.85, Rgb(0, 0, 0))] {
        let rect = Rect::new(page.w * 0.2, page.h * top, page.w * 0.6, page.h * 0.08);
        let fills = light.visible_fills_in(&d, page, &[rect]);
        assert!(!fills.is_empty() && fills.iter().all(|c| *c == want), "text at {:.0}% reads the picture there: {fills:?}", top * 100.0);
    }
}

/// Unsorted stops from a native file keep the same narrow-interval sampling: the blend between
/// 50.61% red and 51.69% green is still found beside black text.
#[test]
fn visible_fills_in_sorts_gradient_stop_intervals() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = Document::new();
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 51.69, color: Rgb(0, 255, 0), transparency: 0.0 },
            GradStop { pos: 20.0, color: Rgb(255, 255, 255), transparency: 0.0 },
            GradStop { pos: 80.0, color: Rgb(255, 255, 255), transparency: 0.0 },
            GradStop { pos: 50.61, color: Rgb(255, 0, 0), transparency: 0.0 },
            GradStop { pos: 0.0, color: Rgb(255, 255, 255), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb(255, 255, 255), transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let rect = Rect::new(page.w * 0.12, page.h * 0.2, page.w * 0.76, page.h * 0.6);
    let fills = RenderOptions::default().visible_fills_in(&d, page, &[rect]);
    let worst = fills.iter().map(|c| contrast(*c, Rgb::BLACK)).fold(f32::INFINITY, f32::min);
    assert!(worst < 4.5, "the narrow reddish blend is sampled despite unsorted stops: {worst} in {fills:?}");
}

/// A page picture is painted after the gradient and pattern; the caret samples the picture where
/// it covers them, keeping the fill elsewhere and the Read Mode paper override.
#[test]
fn background_at_composites_the_page_picture_over_the_fill() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let white = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]))),
        image::ImageFormat::Png,
    )
    .unwrap();
    let mut d = Document::new();
    d.media.insert("bg.png".into(), Arc::new(white));
    d.settings.page_color = Some(Rgb(255, 255, 255));
    d.settings.page_gradient = Some(Gradient {
        stops: vec![GradStop { pos: 0.0, color: Rgb(0, 0, 0), transparency: 0.0 }, GradStop { pos: 100.0, color: Rgb(0, 0, 0), transparency: 0.0 }],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "bg.png".into(), fill_type: "frame".into(), title: String::new(), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = l.pages[0].clone();
    let light = RenderOptions::default();
    assert_eq!(background_at(&d, &page, &light, 72.0, 72.0), Rgb(255, 255, 255), "the opaque white picture covers the black gradient");
    // Half transparency blends the picture over the gradient underneath.
    d.settings.page_picture.as_mut().unwrap().transparency = 50.0;
    let mid = background_at(&d, &page, &light, 72.0, 72.0);
    assert!(mid.0.abs_diff(128) <= 2 && mid.1.abs_diff(128) <= 2 && mid.2.abs_diff(128) <= 2, "half white over black: {mid:?}");
    // Read Mode's paper replaces the finished fill, picture included.
    d.settings.page_picture.as_mut().unwrap().transparency = 0.0;
    let read = RenderOptions { read_paper: Some(Rgb(200, 200, 200)), ..Default::default() };
    assert_eq!(background_at(&d, &page, &read, 72.0, 72.0), Rgb(200, 200, 200));
}

/// A dark page inks a pattern's and a gradient's colours as it does every other colour, so a light
/// fill doesn't stay light under the page's white text (#1252).
#[test]
fn page_gradient_and_pattern_follow_a_dark_page() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let dark = RenderOptions { dark: true, ..Default::default() };
    let at = |img: &Rendered, x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]]
    };
    let ink = |c: Rgb| {
        let c = dark.ink(c);
        [c.0, c.1, c.2]
    };
    let mut d = Document::new();
    d.settings.page_pattern =
        Some(wordcraft_doc::PagePattern { preset: "lgCheck".into(), fore: Rgb(20, 40, 60), back: Rgb(230, 240, 250), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &dark);
    assert_eq!(at(&img, 2, 2), ink(Rgb(20, 40, 60)), "the ink is the dark page's");
    assert_eq!(at(&img, 6, 2), ink(Rgb(230, 240, 250)), "so is the paper behind it");
    // The same page in light mode keeps the file's colours.
    let light = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    assert_eq!(at(&light, 2, 2), [20, 40, 60]);
    // A gradient's stops are inked too: a light end doesn't stay light.
    d.settings.page_pattern = None;
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: Rgb(255, 0, 0), transparency: 0.0 },
            GradStop { pos: 100.0, color: Rgb(255, 255, 255), transparency: 0.0 },
        ],
        kind: GradientKind::Linear { angle: 0.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &dark);
    let left = at(&img, 2, 300);
    let want = ink(Rgb(255, 0, 0));
    assert!(left.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 12), "the left end is the dark page's red {want:?}: {left:?}");
    assert_ne!(want, [255, 0, 0], "the dark page does change it");
}

/// A dark page inks a translucent fill's colours and the paper under it before compositing them,
/// as the raster does. Inking the mix instead gave a colour the page never shows: a red pattern at
/// 50% over a blue paper came out #FF98FF where the raster draws #993399, and the caret took that.
#[test]
fn a_dark_pages_translucent_fill_composites_the_inked_colours() {
    let opts = RenderOptions { dark: true, paper: Rgb(0, 0, 255), ..Default::default() };
    let mut d = Document::new();
    d.settings.page_pattern =
        Some(wordcraft_doc::PagePattern { preset: "pct50".into(), fore: Rgb(255, 0, 0), back: Rgb(255, 0, 0), transparency: 50.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = l.pages[0].clone();
    let img = render_page(&d, &page, 1.0, &opts);
    let i = ((5 * img.width + 5) * 4) as usize;
    let drawn = [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]];
    let want = Rgb(153, 51, 153);
    assert!(
        drawn.iter().zip([want.0, want.1, want.2]).all(|(a, b)| a.abs_diff(b) <= 2),
        "the raster draws inked red over inked blue {want:?}: {drawn:?}"
    );
    assert_eq!(opts.visible_fill(&d), want, "the visible fill agrees with the raster");
    assert_eq!(background_at(&d, &page, &opts, 5.0, 5.0), want, "and so does the colour under the caret");
}

/// A tiled page picture repeats at its natural size at any zoom, also when it is kept reduced
/// by a step that does not divide its sides (101 px at half size: a tile every 37.875 px).
#[test]
fn tiled_page_picture_repeats_at_its_natural_size_when_zoomed_out() {
    let tile = image::RgbaImage::from_fn(101, 8, |x, _| if x < 4 { image::Rgba([0, 0, 0, 255]) } else { image::Rgba([255, 255, 255, 255]) });
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(tile), image::ImageFormat::Png).unwrap();
    let mut d = Document::new();
    d.media.insert("bg.png".into(), Arc::new(png));
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "bg.png".into(), fill_type: "tile".into(), title: String::new(), transparency: 0.0 });
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 0.5, &RenderOptions::default());
    let row = |x: u32| img.pixels[((100 * img.width + x) * 4) as usize];
    let starts: Vec<u32> = (1..img.width).filter(|&x| row(x) < 128 && row(x - 1) >= 128).collect();
    assert!(starts.len() >= 6, "{starts:?}");
    for (k, x) in starts.iter().enumerate() {
        let want = (k + 1) as f64 * 37.875;
        assert!((f64::from(*x) - want).abs() <= 1.5, "band {k} starts at {x}, want {want}: {starts:?}");
    }
}

/// Read Mode's Page Color: the reading paper replaces the document's page color and page
/// picture on screen, in the raster and under the caret; the text keeps its color on Sepia.
#[test]
fn read_paper_replaces_the_page_background() {
    let png = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 200, 30, 255])).clone()),
        image::ImageFormat::Png,
    )
    .unwrap();
    let mut d = Document::from_text("Hello WordCraft");
    d.media.insert("bg.png".into(), Arc::new(png));
    d.settings.page_color = Some(Rgb(0x10, 0x10, 0x40));
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let at = |img: &Rendered, x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]]
    };
    let sepia = RenderOptions { read_paper: Some(SEPIA_PAPER), ..Default::default() };
    let white = RenderOptions { read_paper: Some(Rgb::WHITE), ..Default::default() };
    assert_eq!(at(&render_page(&d, page, 1.0, &RenderOptions::default()), 5, 5), [0x10, 0x10, 0x40], "the page color");
    assert_eq!(at(&render_page(&d, page, 1.0, &sepia), 5, 5), [0xE2, 0xD9, 0xD0]);
    assert_eq!(at(&render_page(&d, page, 1.0, &white), 5, 5), [255, 255, 255]);
    assert_eq!(background_at(&d, page, &sepia, 5.0, 5.0), SEPIA_PAPER);
    assert_eq!(background_at(&d, page, &white, 5.0, 5.0), Rgb::WHITE);
    let inverse = RenderOptions { read_paper: Some(Rgb::WHITE), dark: true, ..Default::default() };
    assert_eq!(background_at(&d, page, &inverse, 5.0, 5.0), Rgb(DARK_PAPER, DARK_PAPER, DARK_PAPER));
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "bg.png".into(), fill_type: "tile".into(), title: String::new(), transparency: 0.0 });
    assert_eq!(at(&render_page(&d, page, 1.0, &RenderOptions::default()), 300, 300), [10, 200, 30], "the page picture");
    assert_eq!(at(&render_page(&d, page, 1.0, &sepia), 300, 300), [0xE2, 0xD9, 0xD0]);
    // The text is drawn in its own color on sepia paper: its darkest pixel is within 8 levels of its value on white.
    d.settings.page_picture = None;
    d.settings.page_color = None;
    let darkest = |img: &Rendered| img.pixels.chunks(4).map(|p| p[0].min(p[1]).min(p[2])).min().unwrap_or(255);
    let plain = render_page(&d, page, 2.0, &RenderOptions::default());
    let on_sepia = render_page(&d, page, 2.0, &sepia);
    assert!(darkest(&plain) < 0x40 && darkest(&on_sepia) <= darkest(&plain) + 8, "{} {}", darkest(&plain), darkest(&on_sepia));
}

/// The paper the canvas draws under a page before its raster: white, the reading paper, or
/// the dark paper grey on a dark page, never the document's page color.
#[test]
fn blank_paper_is_the_reading_paper_or_white_on_screen() {
    let mut d = Document::from_text("Hello");
    d.settings.page_color = Some(Rgb(0x10, 0x10, 0x40));
    let grey = Rgb(DARK_PAPER, DARK_PAPER, DARK_PAPER);
    for (opts, paper) in [
        (RenderOptions::default(), Rgb::WHITE),
        (RenderOptions { read_paper: Some(SEPIA_PAPER), ..Default::default() }, SEPIA_PAPER),
        (RenderOptions { read_paper: Some(Rgb::WHITE), dark: true, ..Default::default() }, grey),
        (RenderOptions { dark: true, ..Default::default() }, grey),
    ] {
        assert_eq!(opts.blank_paper(), paper);
        if opts.read_paper.is_some() {
            assert_eq!(opts.paper_of(&d), paper, "the reading paper hides the page color");
        }
    }
}

/// A PNG signature, an IHDR declaring `w`×`h` 8-bit RGBA and a short IDAT (all CRCs valid, so
/// the header parses), with no real pixel data.
fn ihdr_only_png(w: u32, h: u32) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        let mut crc = 0xFFFF_FFFFu32;
        for b in &body {
            crc ^= *b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &[0x78, 0x9c, 0, 0]);
    out
}

#[test]
fn decode_budget_is_checked_from_the_header() {
    let img = image::RgbaImage::from_fn(16, 8, |x, y| image::Rgba([x as u8, y as u8, 9, 255]));
    let buf = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img.clone()), image::ImageFormat::Png).unwrap();
    // Decode, the RGBA conversion and the premultiplied copy are charged: two buffers at peak.
    assert!(decode_pixmap_within(&buf, wordcraft_doc::picfx::PicFx::default(), 1024).is_ok());
    // Past the budget it is refused as too large, so the grey box says so (#5637).
    assert_eq!(
        decode_pixmap_within(&buf, wordcraft_doc::picfx::PicFx::default(), 1023).err(),
        Some(wordcraft_geom::picture::Refusal::TooLarge { width: 16, height: 8 })
    );
    // 16-bit RGBA decodes to 8 bytes a pixel, alive with its RGBA8 copy: 12 bytes a pixel.
    let img16 = image::ImageBuffer::<image::Rgba<u16>, _>::from_fn(16, 8, |x, y| image::Rgba([x as u16 * 999, y as u16, 9, 65535]));
    let wide = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba16(img16).clone(), image::ImageFormat::Png).unwrap();
    assert!(decode_pixmap_within(&wide, wordcraft_doc::picfx::PicFx::default(), 1024).is_err(), "two RGBA8 buffers' worth is not enough for RGBA16");
    assert!(decode_pixmap_within(&wide, wordcraft_doc::picfx::PicFx::default(), 1536).is_ok());
    // A header (valid CRC) claiming 60000x60000 with no pixel data reads fine, then the budget refuses it.
    let hdr = ihdr_only_png(60_000, 60_000);
    assert_eq!(image_size(&hdr), Some((60_000, 60_000)));
    assert!(decode_pixmap(&hdr).is_none());
}

/// A `Rendered` whose pixels don't match its claimed size isn't padded out to that size: a
/// 60000×60000 claim over no pixels would allocate 14 GB. It, and any mismatch, encodes to
/// nothing (JPEG used to assert on the length).
#[test]
fn encoders_refuse_pixels_that_dont_match_the_size() {
    let huge = Rendered { width: 60_000, height: 60_000, pixels: Vec::new() };
    assert!(huge.to_png().is_empty());
    assert!(huge.to_jpeg(80).is_empty());
    let short = Rendered { width: 2, height: 2, pixels: vec![255; 4] };
    assert!(short.to_png().is_empty());
    assert!(short.to_jpeg(80).is_empty());
    let long = Rendered { width: 1, height: 1, pixels: vec![255; 8] };
    assert!(long.to_png().is_empty());
    let ok = Rendered { width: 2, height: 2, pixels: vec![255; 16] };
    assert!(!ok.to_png().is_empty());
    assert!(!ok.to_jpeg(80).is_empty());
}

#[test]
fn page_raster_is_capped_by_total_pixels() {
    let d = Document::new();
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions::default();
    let big = render_region_capped(&d, &l.pages[0], 3000, 2000, Affine::scale(4.0), &opts, 100_000);
    assert!(big.width as u64 * big.height as u64 <= 100_000, "{}x{}", big.width, big.height);
    assert!(big.width > 300 && big.height > 200);
    assert_eq!(big.pixels.len() as u64, big.width as u64 * big.height as u64 * 4);
    let ok = render_region_capped(&d, &l.pages[0], 300, 200, Affine::IDENTITY, &opts, 100_000);
    assert_eq!((ok.width, ok.height), (300, 200));
}

#[test]
fn hostile_scale_is_clamped() {
    let d = Document::new();
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], f32::NAN, &RenderOptions::default());
    assert_eq!(img.width, 612);
    let big = render_page(&d, &l.pages[0], 1e9, &RenderOptions::default());
    assert!(big.width <= MAX_SIDE);
    assert!(decode_pixmap(b"not an image").is_none());
}

/// A JPEG whose headers say progressive (SOF2, a DC-only first scan) and `w` × `h`, its three
/// components unsubsampled, with no pixel data that size.
fn progressive_jpeg_header(w: u16, h: u16) -> Vec<u8> {
    let mut jpeg =
        wordcraft_geom::picture::encode_format(&image::DynamicImage::from(image::RgbImage::new(16, 16).clone()), image::ImageFormat::Jpeg).unwrap();
    let sof = jpeg.windows(2).position(|m| m == [0xFF, 0xC0]).unwrap();
    jpeg[sof + 1] = 0xC2;
    jpeg[sof + 5..sof + 7].copy_from_slice(&h.to_be_bytes());
    jpeg[sof + 7..sof + 9].copy_from_slice(&w.to_be_bytes());
    for c in 0..3 {
        jpeg[sof + 11 + 3 * c] = 0x11;
    }
    let sos = jpeg.windows(2).position(|m| m == [0xFF, 0xDA]).unwrap();
    let n = usize::from(jpeg[sos + 4]);
    jpeg[sos + 6 + 2 * n] = 0;
    jpeg
}

#[test]
fn progressive_jpeg_coefficients_count_toward_the_decode_budget() {
    // Two RGBA buffers of 7900 × 7900 fit 512 MB, but RGB output beside three full-size
    // coefficient planes (9 bytes a pixel) doesn't (#3644).
    let jpeg = progressive_jpeg_header(7900, 7900);
    assert!(wordcraft_geom::decode_fits(7900, 7900, wordcraft_geom::MAX_DECODED_BYTES));
    assert!(decode_pixmap(&jpeg).is_none());
    let baseline =
        wordcraft_geom::picture::encode_format(&image::DynamicImage::from(image::RgbImage::new(64, 64).clone()), image::ImageFormat::Jpeg).unwrap();
    assert!(decode_pixmap(&baseline).is_some(), "other JPEGs still draw");
}

/// #3665: a picture too large for the whole cache is kept at half of it, so it is cached
/// instead of decoded again on every render.
#[test]
fn pictures_too_large_for_the_cache_are_kept_smaller() {
    let px = vello_cpu::color::PremulRgba8 { r: 40, g: 80, b: 120, a: 200 };
    // 6000 × 6000 is 144 MB of RGBA, past the 128 MB cache.
    let big = Pixmap::from_parts(vec![px; 6000 * 6000], 6000, 6000);
    let small = cacheable(Arc::new(big));
    let bytes = small.width() as usize * small.height() as usize * 4;
    assert!(bytes <= CACHE_BYTES / 2, "{} x {}", small.width(), small.height());
    assert!(small.width() >= 3000 && small.width() == small.height(), "aspect kept");
    assert!(small.data().iter().all(|p| (p.r, p.g, p.b, p.a) == (40, 80, 120, 200)), "flat stays flat");
    let mut cache = MediaCache::default();
    // A source file larger than the whole cache (an uncompressed BMP, say) doesn't count against it.
    let src = Arc::new(vec![0u8; CACHE_BYTES + 1]);
    cache.insert("big", &src, Some(small), bytes);
    assert!(cache.get("big", &src).is_some(), "cached");
    // Pictures the cache holds as they are keep their size.
    assert_eq!(cacheable(Arc::new(Pixmap::from_parts(vec![px; 100 * 50], 100, 50))).width(), 100);
}

#[test]
fn shrinking_averages_premultiplied_pixels() {
    let p = |v: u8| vello_cpu::color::PremulRgba8 { r: v, g: v, b: v, a: 255 };
    let pm = Pixmap::from_parts(vec![p(0), p(100), p(200), p(40)], 4, 1);
    let out = shrink(&pm, 2).unwrap();
    assert_eq!((out.width(), out.height()), (2, 1));
    assert_eq!(out.data().iter().map(|q| q.r).collect::<Vec<_>>(), [50, 120]);
    assert!(shrink(&pm, 4).is_none() && shrink(&pm, 0).is_none());
}

#[test]
fn dimmed_header_image_renders() {
    let mut d = Document::from_text("body");
    let png = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbaImage::from_pixel(4, 4, image::Rgba([200, 0, 0, 255])).clone()),
        image::ImageFormat::Png,
    )
    .unwrap();
    let media = d.add_media(png, "png");
    let mut hp = wordcraft_doc::Paragraph::new();
    let obj = wordcraft_doc::para::InlineObject::Image {
        media,
        w: 40.0,
        h: 40.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    hp.insert_object(0, obj, &Default::default()).unwrap();
    let id = d.add_part(wordcraft_doc::PartKind::Header, vec![wordcraft_doc::para_block(hp)]);
    d.last_section.headers.default = Some(id);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions::default();
    assert!(opts.display.dim_header);
    let img = render_page(&d, &l.pages[0], 1.0, &opts);
    assert!(!img.to_png().is_empty());
}

/// A grey picture with brightness and contrast (#1766) is drawn lighter, inline and floating
/// behind text; one with transparency is faded (and both, the same picture, side by side).
#[test]
fn picture_brightness_contrast_transparency() {
    use wordcraft_doc::para::{Anchor, Float, InlineObject, Wrap};
    use wordcraft_doc::picfx::PicFx;
    let mut d = Document::from_text("");
    let png = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbaImage::from_pixel(4, 4, image::Rgba([100, 100, 100, 255])).clone()),
        image::ImageFormat::Png,
    )
    .unwrap();
    let media = d.add_media(png, "png");
    let pic = |fx: PicFx, x: f32| InlineObject::Image {
        media: media.clone(),
        w: 40.0,
        h: 40.0,
        alt: String::new(),
        float: Float { wrap: Wrap::BehindText, h_rel: Anchor::Page, v_rel: Anchor::Page, x, y: 400.0, ..Default::default() },
        crop: [0.0; 4],
        fx,
        ole: None,
    };
    let mut p = wordcraft_doc::Paragraph::new();
    p.insert_object(0, pic(PicFx::default(), 100.0), &Default::default()).unwrap();
    p.insert_object(0, pic(PicFx::new(80_000, -80_000, 0), 200.0), &Default::default()).unwrap();
    p.insert_object(0, pic(PicFx::new(0, 0, 50_000), 300.0), &Default::default()).unwrap();
    // The same picture inline, lightened.
    let mut inline = pic(PicFx::new(80_000, -80_000, 0), 0.0);
    if let InlineObject::Image { float, .. } = &mut inline {
        *float = Float::default();
    }
    p.insert_object(0, inline, &Default::default()).unwrap();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    let grey = |x: u32| img.pixel(x, 420);
    assert_eq!(grey(120), [100, 100, 100, 255]);
    // Word: 100 → 0.2 · 100 + 224.4 = 244.
    let light = grey(220);
    assert!(light[..3].iter().all(|c| c.abs_diff(244) <= 2), "{light:?}");
    // Half transparent on white paper.
    let faded = grey(320);
    assert!(faded[..3].iter().all(|c| c.abs_diff(177) <= 3), "{faded:?}");
    // Inline at the top margin: lightened, no full-strength grey anywhere up there.
    let top: Vec<[u8; 4]> = (60..140).flat_map(|y| (60..140).map(move |x| (x, y))).map(|(x, y)| img.pixel(x, y)).collect();
    assert!(top.iter().filter(|p| p[0].abs_diff(244) <= 2 && p[0] == p[2]).count() > 1000);
    assert!(!top.iter().any(|p| p[0] == 100));
}

/// A letterhead's page frame (a `frame` shape in the header) is drawn as a border with a hole,
/// not a filled box over the whole page.
#[test]
fn header_frame_shape_has_a_hole() {
    use wordcraft_doc::fill::Fill;
    use wordcraft_doc::para::{Float, InlineObject, Wrap};
    let mut d = Document::from_text("body");
    let mut hp = wordcraft_doc::Paragraph::new();
    let frame = InlineObject::Shape {
        kind: ShapeKind::Frame,
        w: 200.0,
        h: 100.0,
        fill: Some(Fill::solid(Rgb::BLACK)),
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::BehindText, ..Default::default() },
        story: None,
        freeform: None,
        effects: Default::default(),
        // A border a tenth of the shorter side: 10 pt.
        extra: wordcraft_doc::connector::ShapeExtra { corner: Some(10_000), ..Default::default() },
    };
    hp.insert_object(0, frame, &Default::default()).unwrap();
    let id = d.add_part(wordcraft_doc::PartKind::Header, vec![wordcraft_doc::para_block(hp)]);
    d.last_section.headers.default = Some(id);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let rect = page
        .header
        .iter()
        .find_map(|it| if let wordcraft_layout::Placed::Shape { rect, .. } = it { Some(*rect) } else { None })
        .expect("the frame is placed");
    // Undimmed, as while the header is edited, so the border's own colour is read.
    let mut opts = RenderOptions::default();
    opts.display.dim_header = false;
    let img = render_page(&d, page, 1.0, &opts);
    let px = |x: f32, y: f32| img.pixel(x as u32, y as u32)[0];
    let mid_y = rect.y + rect.h / 2.0;
    assert_eq!(px(rect.x + 5.0, mid_y), 0, "the border is drawn");
    assert_eq!(px(rect.x + rect.w - 5.0, mid_y), 0, "both sides of it");
    assert_eq!(px(rect.x + rect.w / 2.0, mid_y), 255, "the middle is a hole");
    assert_eq!(px(rect.x + rect.w / 2.0, rect.y + 15.0), 255, "the hole starts past the border");
}

/// A header's pictures are drawn in their place among its text, not before it: a shape in front
/// of a shaded header paragraph stays in front of the shading, whether the header is dimmed or
/// not. Dimmed, the black square fades to a grey, with none of the red shading under it.
#[test]
fn header_shape_in_front_of_shaded_paragraph_stays_in_front() {
    use wordcraft_doc::fill::Fill;
    use wordcraft_doc::para::{Float, InlineObject, Wrap};
    let mut d = Document::from_text("body");
    let mut hp = wordcraft_doc::Paragraph::with_text("Letterhead", Default::default());
    hp.props.shading = Some(Rgb(0xFF, 0x00, 0x00));
    let square = InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 40.0,
        h: 40.0,
        fill: Some(Fill::solid(Rgb::BLACK)),
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::InFrontOfText, ..Default::default() },
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    hp.insert_object(0, square, &Default::default()).unwrap();
    let id = d.add_part(wordcraft_doc::PartKind::Header, vec![wordcraft_doc::para_block(hp)]);
    d.last_section.headers.default = Some(id);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let rect = page
        .header
        .iter()
        .find_map(|it| if let wordcraft_layout::Placed::Shape { rect, .. } = it { Some(*rect) } else { None })
        .expect("the square is placed");
    for dim_header in [false, true] {
        let mut opts = RenderOptions::default();
        opts.display.dim_header = dim_header;
        let img = render_page(&d, page, 1.0, &opts);
        // Just inside the square's top edge, where the paragraph's shading lies too.
        let p = img.pixel((rect.x + rect.w / 2.0) as u32, (rect.y + 3.0) as u32);
        assert!(p[0] == p[1] && p[1] == p[2], "the square covers the shading (dimmed header: {dim_header}): {p:?}");
        if !dim_header {
            assert_eq!(&p[..3], &[0, 0, 0], "undimmed, the square is black");
        }
    }
}

/// #2892: a rule is stroked with flat ends, as the PDF export and Word draw them. Round caps
/// used to stick half the width out past every end — a blob over the neighbouring border at
/// each corner of a table with thick borders, while the exported PDF had square corners.
#[test]
fn a_thick_rule_ends_flat_not_round() {
    let d = Document::new();
    let rule = |stroke| Draw::Line { x0: 10.0, y0: 10.0, x1: 30.0, y1: 10.0, width: 8.0, color: Rgb::BLACK, stroke, alpha: 1.0, text_bg: None };
    let shot = |stroke| render_items(&d, &[rule(stroke)], wordcraft_geom::Rect::new(0.0, 0.0, 40.0, 20.0), 1.0, &RenderOptions::default());
    let ink = |img: &Rendered, x: u32, y: u32| img.pixel(x, y)[3] > 128;
    // An 8 pt rule from x=10 to x=30 covers y 6..14, and nothing beyond either end.
    let img = shot(Stroke::Solid);
    assert!(ink(&img, 15, 10), "the rule itself is drawn");
    assert!(!ink(&img, 6, 10) && !ink(&img, 33, 10), "no round cap past x=10 or x=30");
    // The double style's two strands end flat as well: its upper strand is centred on y=2.8
    // with a 4.8 pt width, so x=31 lies in the half-disc a round cap would add.
    let img = shot(Stroke::Double);
    assert!(ink(&img, 15, 3), "the double rule's upper strand is drawn");
    assert!(!ink(&img, 31, 3), "the upper strand ends at x=30");
}

/// A dimmed header is its full-strength picture faded once, as Word dims it: where a header
/// table's borders meet they are the tone of the borders, not darker.
#[test]
fn dimmed_header_borders_dont_darken_where_they_meet() {
    let mut d = Document::from_text("");
    let t = wordcraft_doc::Table::new(2, 2, 200.0);
    let blocks = vec![std::sync::Arc::new(wordcraft_doc::Block::Table(t)), wordcraft_doc::para_block(wordcraft_doc::Paragraph::new())];
    let id = d.add_part(wordcraft_doc::PartKind::Header, blocks);
    d.last_section.headers.default = Some(id);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let render = |dim_header: bool| {
        let mut opts = RenderOptions::default();
        opts.display.dim_header = dim_header;
        render_page(&d, &l.pages[0], 3.0, &opts)
    };
    let (full, dim) = (render(false), render(true));
    let mut ink = 0;
    for y in 0..full.height {
        for x in 0..full.width {
            let (f, g) = (full.pixel(x, y)[0] as f32, dim.pixel(x, y)[0] as f32);
            ink += usize::from(f < 128.0);
            let want = 255.0 - 0.45 * (255.0 - f);
            assert!((g - want).abs() <= 2.0, "({x}, {y}): {g} dimmed, {want} wanted ({f} at full strength)");
        }
    }
    assert!(ink > 100, "the borders are drawn: {ink}");
}

/// #2946: a dimmed header's items are faded as one group, so two of its lines that cross come
/// out the same tone as the lines themselves, and so does a border two cells share. Faded item
/// by item, the crossing kept 0.55² of the background instead of 0.55, and a shared border read
/// darker than the outer ones.
#[test]
fn dimmed_header_borders_keep_one_tone_where_they_meet() {
    let mut d = Document::from_text("Body");
    // Two rows and two columns: the middle border is drawn by both cells beside it, and a cell's
    // top and left rules cross at its top-left corner.
    let header = vec![std::sync::Arc::new(wordcraft_doc::Block::Table(wordcraft_doc::Table::new(2, 2, 300.0)))];
    let id = d.add_part(wordcraft_doc::PartKind::Header, header);
    d.last_section.headers.default = Some(id);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let page = &l.pages[0];
    let rules: Vec<(f32, f32, f32, f32)> = page
        .header
        .iter()
        .filter_map(|it| if let wordcraft_layout::Placed::Rule { x0, y0, x1, y1, .. } = it { Some((*x0, *y0, *x1, *y1)) } else { None })
        .collect();
    let (vx, vy0, _, vy1) = *rules.iter().filter(|(x0, _, x1, _)| x0 == x1).min_by(|a, b| a.0.total_cmp(&b.0)).expect("a vertical rule");
    let (hx0, hy, hx1, _) = *rules.iter().find(|(_, y0, _, y1)| y0 == y1 && (y0 - vy0).abs() < 0.01).expect("the horizontal rule at the cell's top");
    assert!(hx0 <= vx && vx <= hx1 && vy0 <= hy && hy <= vy1, "the rules cross: ({hx0}, {hy}, {hx1}) across ({vx}, {vy0}, {vy1})");
    let bottom = rules.iter().filter(|(_, y0, _, y1)| y0 == y1).map(|(_, y, _, _)| *y).fold(f32::NEG_INFINITY, f32::max);
    let row = hy + (bottom - hy) * 0.25; // inside the first row, clear of any rule across it
    // The darkest pixel in a small box: the tone of a line, however it is antialiased.
    let scale = 8.0;
    let darkest = |img: &Rendered, cx: f32, cy: f32| {
        let (px, py) = ((cx * scale) as i64, (cy * scale) as i64);
        (px - 2..=px + 2)
            .flat_map(|x| (py - 2..=py + 2).map(move |y| (x, y)))
            .filter(|(x, y)| *x >= 0 && *y >= 0)
            .map(|(x, y)| img.pixel(x as u32, y as u32)[0])
            .min()
            .expect("a pixel")
    };
    let dimmed = render_page(&d, page, scale, &RenderOptions::default());
    let undimmed = RenderOptions { display: DisplayOptions { dim_header: false, ..Default::default() }, ..Default::default() };
    let undimmed = render_page(&d, page, scale, &undimmed);
    // One border, well clear of any crossing or shared edge: the tone the others must keep.
    let line = darkest(&dimmed, vx + 30.0, hy);
    assert!(line > 0, "the dimmed border is drawn, faded: {line}");
    assert_eq!(darkest(&dimmed, vx, hy), line, "the crossing is darker than the line");
    assert_eq!(darkest(&dimmed, hx0 + 150.0, row), line, "a shared border is darker than the outer ones");
    assert_eq!(darkest(&undimmed, vx, hy), darkest(&undimmed, vx + 30.0, hy), "undimmed too");
    assert!(darkest(&undimmed, vx + 30.0, hy) < line, "the header is faded");
}

#[test]
fn dark_page_inverts_lightness() {
    assert_eq!(invert_lightness(Rgb::WHITE), Rgb::BLACK);
    assert_eq!(invert_lightness(Rgb::BLACK), Rgb::WHITE);
    // Pure hues keep their colour; dark blue turns light blue.
    assert_eq!(invert_lightness(Rgb(255, 0, 0)), Rgb(255, 0, 0));
    assert_eq!(invert_lightness(Rgb(0, 0, 0x80)), Rgb(0x7F, 0x7F, 0xFF));
    let d = Document::from_text("Hello WordCraft");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions { dark: true, ..Default::default() };
    assert_eq!(opts.ink(Rgb::WHITE), Rgb(DARK_PAPER, DARK_PAPER, DARK_PAPER));
    assert_eq!(opts.ink(Rgb::BLACK), Rgb::WHITE);
    let img = render_page(&d, &l.pages[0], 1.0, &opts);
    assert_eq!(img.pixel(5, 5), [DARK_PAPER, DARK_PAPER, DARK_PAPER, 255]);
    let light = (72..300).flat_map(|x| (72..100).map(move |y| (x, y))).filter(|(x, y)| img.pixel(*x, *y)[0] > 128).count();
    assert!(light > 30, "light {light}");
}

/// #2534: legacy font effects are drawn: outlined letters are hollow; shadowed and embossed
/// ones have a grey copy down-right, imprinted ones up-left.
#[test]
fn legacy_font_effects_are_drawn() {
    use wordcraft_doc::CharProps;
    use wordcraft_doc::wordart::{TextEffects, TextFill};
    const SIZE: f32 = 40.0;
    const SCALE: f32 = 2.0;
    const MIN_DIRECTION_PIXELS: usize = 100;
    let shot = |c: CharProps, offset: f32| {
        let mut d = Document::from_text("x");
        let cp = CharProps { size: Some(SIZE), bold: Some(true), ..c };
        d.body = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("HHHH", cp))];
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        render_area(&d, &l.pages[0], wordcraft_geom::Rect::new(-offset, -offset, 400.0, 150.0), SCALE, &RenderOptions::default())
    };
    let counts = |img: &Rendered| {
        let (mut dark, mut grey) = (0usize, 0usize);
        for (x, y) in (100..800).flat_map(|x| (100..300).map(move |y| (x, y))) {
            let v = img.pixel(x, y)[0];
            dark += usize::from(v < 60);
            grey += usize::from((120..=136).contains(&v));
        }
        (dark, grey)
    };
    let (plain_dark, plain_grey) = counts(&shot(CharProps::default(), 0.0));
    assert!(plain_dark > 2000, "plain {plain_dark}");
    let (dark, _) = counts(&shot(CharProps { outline: Some(true), ..Default::default() }, 0.0));
    assert!(dark < plain_dark / 3, "outline is hollow: {dark} vs {plain_dark}");
    // An explicit fill keeps the reference on the same Art path as legacy effects.
    let reference = || CharProps {
        text_effects: Some(Box::new(TextEffects { fill: Some(TextFill::Solid { color: Rgb::BLACK, transparency: 0.0 }), ..Default::default() })),
        ..Default::default()
    };
    let base = shot(reference(), 0.0);
    for (c, sign) in [
        (CharProps { shadow: Some(true), ..Default::default() }, 1.0),
        (CharProps { emboss: Some(true), ..Default::default() }, 1.0),
        (CharProps { engrave: Some(true), ..Default::default() }, -1.0),
    ] {
        let img = shot(c, 0.0);
        let (_, grey) = counts(&img);
        assert!(grey > plain_grey * 2, "a grey copy: {grey} vs {plain_grey}");
        // A 2pt diagonal displacement at 40pt has sqrt(2)pt on each axis.
        // Check the visible copy against its translated mask, accounting for occlusion.
        let offset = sign * std::f32::consts::SQRT_2;
        let expected = shot(reference(), offset);
        let opposite = shot(reference(), -offset);
        let (mut visible, mut directional) = (0usize, 0usize);
        for (x, y) in (100..800).flat_map(|x| (100..300).map(move |y| (x, y))) {
            let v = img.pixel(x, y)[0];
            if !(120..=136).contains(&v) || base.pixel(x, y)[0] != 255 {
                continue;
            }
            visible += 1;
            assert!(expected.pixel(x, y)[0] < 255, "grey outside translated Art mask: sign {sign}, pixel {x},{y}");
            directional += usize::from(expected.pixel(x, y)[0] < 60 && opposite.pixel(x, y)[0] == 255);
        }
        assert!(directional > MIN_DIRECTION_PIXELS, "directional grey: sign {sign}, {directional} of {visible}");
        eprintln!("spatial shadow sign={sign} grey={grey} visible={visible} directional={directional}");
    }
}

/// A document whose only text is a yellow-highlighted run.
fn yellow_highlight_doc() -> (Document, wordcraft_layout::DocLayout) {
    let cp = wordcraft_doc::CharProps { highlight: Some(wordcraft_doc::props::Highlight::Yellow), size: Some(24.0), ..Default::default() };
    let mut d = Document::from_text("x");
    d.body = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("HHHH HHHH", cp))];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    (d, l)
}

/// #1252: on a dark page a highlight is drawn dimmed (keeping its hue) so the white text on it
/// reads; a light page is unchanged.
#[test]
fn dark_page_dims_a_highlight_raster() {
    let (d, l) = yellow_highlight_doc();
    let items = page_display(&d, &l.pages[0], &DisplayOptions::default());
    let r = items
        .iter()
        .find_map(|i| match i {
            Draw::Fill { rect, color, .. } if *color == Rgb(255, 255, 0) => Some(*rect),
            _ => None,
        })
        .unwrap();
    // Just inside the top-left corner of the highlight: above the capitals, so pure background.
    let (px, py) = ((r.x + 1.5) as u32, (r.y + 1.5) as u32);
    let light = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    assert_eq!(light.pixel(px, py), [255, 255, 0, 255], "light page keeps bright yellow");
    let dark = render_page(&d, &l.pages[0], 1.0, &RenderOptions { dark: true, ..Default::default() });
    let [r8, g8, b8, _] = dark.pixel(px, py);
    assert!(r8 < 0x60 && g8 < 0x60, "dark page highlight is dim, got {:?}", (r8, g8, b8));
    assert!(r8.abs_diff(g8) <= 4 && g8 > b8.saturating_add(0x20), "dark page highlight stays yellow in hue, got {:?}", (r8, g8, b8));
}

/// #1252: on a dark page every highlight colour is dimmed so the text drawn on it reads
/// (Automatic and explicit black text both draw white); a light page is the identity.
#[test]
fn dark_page_text_backgrounds_keep_text_readable() {
    use wordcraft_doc::props::{Highlight, TextColor};
    use wordcraft_layout::display::text_color;
    let dark = RenderOptions { dark: true, ..Default::default() };
    let light = RenderOptions::default();
    let colours: Vec<Rgb> = Highlight::ALL.iter().filter_map(|h| h.rgb()).collect();
    assert_eq!(colours.len(), 16);
    for c in colours {
        let bg = dark.ink_bg(c);
        for (what, tc) in [("automatic", text_color(&TextColor::Auto, Some(c))), ("black", Rgb::BLACK)] {
            let fg = dark.ink_text(tc, Some(c));
            assert_eq!(fg, Rgb::WHITE, "{what} text on {c:?} draws white");
            let k = contrast(fg, bg);
            assert!(k >= 4.5, "{what} text on {c:?}: {fg:?} on {bg:?} has contrast {k:.2}");
        }
        assert_eq!(light.ink_bg(c), c, "light page keeps {c:?}");
        assert_eq!(light.ink_text(c, Some(c)), c, "light page keeps text {c:?}");
    }
    // Yellow turns a dim olive (~#4a4a10), still yellow in hue.
    let Rgb(r, g, b) = dark.ink_bg(Rgb(255, 255, 0));
    assert!(r.abs_diff(0x4A) <= 8 && g.abs_diff(0x4A) <= 8 && b.abs_diff(0x10) <= 8, "yellow → {:?}", (r, g, b));
    assert!(r == g && g > b);
    // Text off a highlight keeps the plain inversion.
    assert_eq!(dark.ink_text(Rgb::WHITE, None), dark.ink(Rgb::WHITE));
}

/// #1252 review: explicit coloured text (pure blue, red, every highlight colour) on every
/// dimmed highlight still reaches 4.5:1 on a dark page.
#[test]
fn dark_page_coloured_text_on_highlights_reads() {
    use wordcraft_doc::props::Highlight;
    let dark = RenderOptions { dark: true, ..Default::default() };
    let colours: Vec<Rgb> = Highlight::ALL.iter().filter_map(|h| h.rgb()).collect();
    let texts: Vec<Rgb> = [Rgb(0, 0, 255), Rgb(255, 0, 0)].into_iter().chain(colours.iter().copied()).collect();
    for &h in &colours {
        let bg = dark.ink_bg(h);
        for &tc in &texts {
            let fg = dark.ink_text(tc, Some(h));
            let k = contrast(fg, bg);
            assert!(k >= 4.5, "text {tc:?} on {h:?}: {fg:?} on {bg:?} has contrast {k:.2}");
        }
    }
}

/// #1252 review: an Automatic underline on a dark highlight (black) draws light on a dark page,
/// like the text it underlines, not the dark grey plain inversion gives white.
#[test]
fn dark_page_underline_on_a_dark_highlight_reads() {
    use wordcraft_doc::props::{Highlight, Underline};
    let cp =
        wordcraft_doc::CharProps { highlight: Some(Highlight::Black), underline: Some(Underline::Thick), size: Some(24.0), ..Default::default() };
    let mut d = Document::from_text("x");
    d.body = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("HHHH HHHH", cp))];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let items = page_display(&d, &l.pages[0], &DisplayOptions::default());
    let (x0, x1, y, w) = items
        .iter()
        .find_map(|i| match i {
            Draw::Line { x0, x1, y0, width, .. } => Some((*x0, *x1, *y0, *width)),
            _ => None,
        })
        .unwrap();
    assert!(w >= 1.5, "thick underline {w}");
    let (px, py) = (((x0 + x1) / 2.0) as u32, y.round() as u32);
    let dark = render_page(&d, &l.pages[0], 4.0, &RenderOptions { dark: true, ..Default::default() });
    let [r8, g8, b8, _] = dark.pixel(px * 4, py * 4);
    assert!(r8 > 0xC0 && g8 > 0xC0 && b8 > 0xC0, "underline draws light, got {:?}", (r8, g8, b8));
}

/// #2534 review: Automatic text with a legacy shadow (drawn from its outlines) on a black
/// highlight draws light on a dark page, like plain text does, not dark grey on near-black.
#[test]
fn dark_page_shadowed_text_on_a_dark_highlight_reads() {
    use wordcraft_doc::props::Highlight;
    let cp = wordcraft_doc::CharProps { highlight: Some(Highlight::Black), shadow: Some(true), size: Some(24.0), ..Default::default() };
    let mut d = Document::from_text("x");
    d.body = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("HHHH HHHH", cp))];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let items = page_display(&d, &l.pages[0], &DisplayOptions::default());
    let b = items
        .iter()
        .find_map(|i| match i {
            Draw::Art { path, text_bg, .. } => {
                assert!(text_bg.is_some(), "the run's highlight is the letters' background");
                wordcraft_layout::wordart::path_box(path)
            }
            _ => None,
        })
        .unwrap();
    let dark = render_page(&d, &l.pages[0], 2.0, &RenderOptions { dark: true, ..Default::default() });
    let light = (b.x0 as u32 * 2..b.x1 as u32 * 2)
        .flat_map(|x| (b.y0 as u32 * 2..b.y1 as u32 * 2).map(move |y| (x, y)))
        .filter(|&(x, y)| dark.pixel(x, y)[..3].iter().all(|&v| v > 0xE0))
        .count();
    assert!(light > 200, "letters draw light, {light} light pixels");
}

/// One EMF record: type, size, payload (a multiple of 4 bytes).
fn emf_rec(typ: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = typ.to_le_bytes().to_vec();
    v.extend(((8 + payload.len()) as u32).to_le_bytes());
    v.extend(payload);
    v
}

fn le32(vals: &[i32]) -> Vec<u8> {
    vals.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// A 25 mm square EMF (device units 0.04 per 0.01 mm, so 100 device units) with a red rectangle over
/// its right half.
fn red_right_half_emf() -> Vec<u8> {
    let mut h = vec![0u8; 88];
    h[0..4].copy_from_slice(&1u32.to_le_bytes());
    h[4..8].copy_from_slice(&88u32.to_le_bytes());
    h[8..24].copy_from_slice(&le32(&[0, 0, 100, 100]));
    h[24..40].copy_from_slice(&le32(&[0, 0, 2500, 2500]));
    h[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
    h[72..88].copy_from_slice(&le32(&[1000, 1000, 250, 250]));
    let brush = emf_rec(39, &le32(&[1, 0, 0x0000_00FF, 0]));
    let select = emf_rec(37, &le32(&[1]));
    let rect = emf_rec(43, &le32(&[50, 0, 100, 100]));
    let eof = emf_rec(14, &[0; 12]);
    [h, brush, select, rect, eof].concat()
}

#[test]
fn metafile_picture_is_drawn_as_vectors() {
    let mut d = Document::new();
    let media = d.add_media(red_right_half_emf(), "emf");
    let mut p = wordcraft_doc::Paragraph::new();
    let obj = wordcraft_doc::para::InlineObject::Image {
        media,
        w: 70.0,
        h: 70.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, obj, &Default::default()).unwrap();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions::default();
    let rect = page_display(&d, &l.pages[0], &opts.display)
        .iter()
        .find_map(|i| match i {
            Draw::Image { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("a picture on the page");
    let img = render_page(&d, &l.pages[0], 1.0, &opts);
    let y = (rect.y + rect.h / 2.0) as u32;
    let right = img.pixel((rect.x + rect.w * 0.75) as u32, y);
    let left = img.pixel((rect.x + rect.w * 0.25) as u32, y);
    assert!(right[0] > 200 && right[1] < 60 && right[2] < 60, "right half should be red: {right:?}");
    assert!(left[..3].iter().all(|c| *c > 200), "left half should be paper, not the grey box: {left:?}");
}

/// An EMF whose only record is one `w` x `h` 1 bpp black and white bitmap over the whole picture.
fn emf_with_1bpp_bitmap(w: i32, h: i32) -> Vec<u8> {
    let mut hdr = vec![0u8; 88];
    hdr[0..4].copy_from_slice(&1u32.to_le_bytes());
    hdr[4..8].copy_from_slice(&88u32.to_le_bytes());
    hdr[8..24].copy_from_slice(&le32(&[0, 0, 100, 100]));
    hdr[24..40].copy_from_slice(&le32(&[0, 0, 2500, 2500]));
    hdr[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
    hdr[72..88].copy_from_slice(&le32(&[1000, 1000, 250, 250]));
    let stride = (w as usize).div_ceil(32) * 4;
    let mut payload = vec![0u8; 16];
    payload.extend(le32(&[0, 0, 0, 0, w, h, 80, 48, 128, (stride * h as usize) as i32, 0, 0x00CC_0020, 100, 100]));
    payload.extend(le32(&[40, w, h, 1 | (1 << 16), 0, 0, 0, 0, 0, 0]));
    payload.extend([0, 0, 0, 0, 255, 255, 255, 0]);
    payload.extend((0..stride * h as usize).map(|i| (i * 31) as u8));
    [hdr, emf_rec(81, &payload), emf_rec(14, &[0; 12])].concat()
}

/// #5482: a metafile whose bitmaps are past the whole cache budget was parsed and decoded again on
/// every repaint, because the cache refused it. It is now kept (its bitmaps at a smaller size).
#[test]
fn a_metafile_with_a_huge_bitmap_is_parsed_once() {
    // 8000 x 5000 is 160 MB of RGBA, past the 128 MB cache, from a 5 MB file.
    let mut d = Document::new();
    let key = "huge-parsed-once.emf";
    d.media.insert(key.to_string(), Arc::new(emf_with_1bpp_bitmap(8000, 5000)));
    let cache = media::VectorCache::default();
    let first = vector_for(&cache, &d, key).expect("the metafile reads");
    let again = vector_for(&cache, &d, key).expect("the metafile reads");
    assert!(Arc::ptr_eq(&first, &again), "the second repaint reuses the parsed picture");
    assert!(first.bytes() <= CACHE_BYTES / 8, "{} bytes", first.bytes());
}

/// Several huge metafiles on screen together (zoomed-out pages, thumbnails) sit side by side in the
/// cache instead of clearing it, so a small metafile drawn with them stays a hit.
#[test]
fn huge_metafiles_do_not_push_a_small_one_out_of_the_cache() {
    let mut d = Document::new();
    let small = "evict-small.emf";
    d.media.insert(small.to_string(), Arc::new(emf_with_1bpp_bitmap(64, 64)));
    let huge: Vec<String> = (0..4).map(|n| format!("evict-huge-{n}.emf")).collect();
    for (n, k) in huge.iter().enumerate() {
        // Distinct bytes per file (the width differs; 8000 x 5000 is the most pixels a metafile decodes), so each is its own cache entry.
        d.media.insert(k.clone(), Arc::new(emf_with_1bpp_bitmap(8000 - n as i32, 5000)));
    }
    let cache = media::VectorCache::default();
    let small_first = vector_for(&cache, &d, small).expect("the small metafile reads");
    for round in 0..2 {
        for k in &huge {
            assert!(vector_for(&cache, &d, k).is_some(), "round {round}");
        }
    }
    let kept: Vec<_> = huge.iter().map(|k| vector_for(&cache, &d, k).unwrap()).collect();
    let again: Vec<_> = huge.iter().map(|k| vector_for(&cache, &d, k).unwrap()).collect();
    for (a, b) in kept.iter().zip(&again) {
        assert!(Arc::ptr_eq(a, b), "a huge metafile is parsed once while four are drawn together");
    }
    assert!(Arc::ptr_eq(&small_first, &vector_for(&cache, &d, small).unwrap()), "the small metafile is still cached");
}

/// Time of three repaints of a picture with a 160 MB bitmap:
/// `cargo test -p wordcraft-render --release -- --ignored --nocapture huge_metafile_repaint_time`.
#[test]
#[ignore = "timing only"]
fn huge_metafile_repaint_time() {
    let mut d = Document::new();
    let key = d.add_media(emf_with_1bpp_bitmap(8000, 5000), "emf");
    let cache = media::VectorCache::default();
    for n in 1..=4 {
        let t = std::time::Instant::now();
        assert!(vector_for(&cache, &d, &key).is_some());
        eprintln!("repaint {n}: vector_for {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    }
}

/// A 400 mm square EMF (1600 device units of 0.25 mm) with `n` shapes in a grid, ellipses and
/// rectangles in turn, filled red and outlined with the default pen.
fn emf_with_shapes(n: usize) -> Vec<u8> {
    let mut h = vec![0u8; 88];
    h[0..4].copy_from_slice(&1u32.to_le_bytes());
    h[4..8].copy_from_slice(&88u32.to_le_bytes());
    h[8..24].copy_from_slice(&le32(&[0, 0, 1600, 1600]));
    h[24..40].copy_from_slice(&le32(&[0, 0, 40000, 40000]));
    h[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
    h[72..88].copy_from_slice(&le32(&[1000, 1000, 250, 250]));
    let mut emf = [h, emf_rec(39, &le32(&[1, 0, 0x0000_00FF, 0])), emf_rec(37, &le32(&[1]))].concat();
    let side = (n as f64).sqrt().ceil().max(1.0) as usize;
    let cell = (1600 / side).max(2) as i32;
    for i in 0..n {
        let (x, y) = ((i % side) as i32 * cell, (i / side) as i32 * cell);
        emf.extend(emf_rec(if i % 2 == 0 { 42 } else { 43 }, &le32(&[x, y, x + cell - 1, y + cell - 1])));
    }
    emf.extend(emf_rec(14, &[0; 12]));
    emf
}

/// The paths of placed metafile items, to compare two placements.
fn placed_paths(items: &[PlacedItem]) -> Vec<BezPath> {
    items
        .iter()
        .filter_map(|it| match it {
            PlacedItem::Path { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

/// A metafile picture drawn again in the same frame with the same crop (the page redrawn after an
/// edit elsewhere on it, the next tile of a zoomed-in page) reuses its placed items; another frame
/// or crop places it anew, and coming back to the first frame gives the first placement again.
#[test]
fn a_metafile_drawn_again_in_the_same_frame_reuses_its_placement() {
    let mut doc = Document::new();
    let key = doc.add_media(emf_with_shapes(20), "emf");
    let cache = media::VectorCache::default();
    let v = vector_for(&cache, &doc, &key).expect("a picture");
    let place = |rect, crop| placed_for(&cache, &doc, &key, &v, rect, crop);
    let (a, b) = (kurbo::Rect::new(10.0, 10.0, 80.0, 80.0), kurbo::Rect::new(10.0, 10.0, 45.0, 45.0));
    let (whole, cropped) = ([0.0; 4], [0.25, 0.0, 0.0, 0.0]);
    let first = place(&a, &whole);
    assert_eq!(placed_paths(&first).len(), 20);
    assert!(Arc::ptr_eq(&first, &place(&a, &whole)), "the same frame and crop reuse the placement");
    let smaller = place(&b, &whole);
    assert!(!Arc::ptr_eq(&first, &smaller));
    assert_ne!(placed_paths(&first), placed_paths(&smaller), "another frame is placed anew");
    let cut = place(&a, &cropped);
    assert_ne!(placed_paths(&first), placed_paths(&cut), "another crop is placed anew");
    assert_eq!(placed_paths(&first), placed_paths(&place(&a, &whole)), "back in the first frame");
}

#[test]
fn retaining_a_metafile_placement_does_not_evict_another_parsed_drawing() {
    let mut doc = Document::new();
    let first_key = doc.add_media(emf_with_shapes(20), "emf");
    let second_key = "second.emf";
    // Keep this source owned only by the media map. The deduplication index used by
    // add_media retains a separate strong reference after removing the map entry.
    doc.media.insert(second_key.into(), Arc::new(emf_with_shapes(21)));
    let cache = media::VectorCache::default();
    let first = vector_for(&cache, &doc, &first_key).expect("first drawing");
    let second = vector_for(&cache, &doc, second_key).expect("second drawing");
    // Simulate a full cache without allocating a large metafile.
    lock(&cache).insert(second_key, &doc.media[second_key], Some(Arc::clone(&second)), CACHE_BYTES - first.bytes());

    let frame = kurbo::Rect::new(0.0, 0.0, 100.0, 100.0);
    let placed = placed_for(&cache, &doc, &first_key, &first, &frame, &[0.0; 4]);
    assert_eq!(placed_paths(&placed).len(), 20);
    let drawn_again = placed_for(&cache, &doc, &first_key, &first, &frame, &[0.0; 4]);
    assert!(!Arc::ptr_eq(&placed, &drawn_again), "the placement is used for one draw when the cache is full");
    assert!(Arc::ptr_eq(&first, &vector_for(&cache, &doc, &first_key).expect("first drawing is still cached")));
    assert!(Arc::ptr_eq(&second, &vector_for(&cache, &doc, second_key).expect("second drawing is still cached")));
    assert_eq!(lock(&cache).bytes, CACHE_BYTES);

    drop(doc.media.remove(second_key));
    let placed = placed_for(&cache, &doc, &first_key, &first, &frame, &[0.0; 4]);
    let drawn_again = placed_for(&cache, &doc, &first_key, &first, &frame, &[0.0; 4]);
    assert!(Arc::ptr_eq(&placed, &drawn_again), "a dropped source must not crowd out a live placement");
    assert!(lock(&cache).bytes < CACHE_BYTES);
}

/// Parsing another drawing into a cache that kept placements have filled drops those placements and
/// keeps every parsed drawing, so drawings redrawn in turn are not parsed again.
#[test]
fn parsing_a_drawing_drops_kept_placements_before_evicting_parsed_drawings() {
    let mut doc = Document::new();
    let keys: Vec<String> = [20, 21, 22].iter().map(|n| format!("drawing{n}.emf")).collect();
    for (key, n) in keys.iter().zip([20, 21, 22]) {
        doc.media.insert(key.clone(), Arc::new(emf_with_shapes(n)));
    }
    let filler_key = "filler.emf";
    doc.media.insert(filler_key.into(), Arc::new(vec![0]));
    let cache = media::VectorCache::default();
    let frame = kurbo::Rect::new(0.0, 0.0, 100.0, 100.0);
    let draw = |key: &str| {
        let v = vector_for(&cache, &doc, key).expect("a drawing");
        let items = placed_for(&cache, &doc, key, &v, &frame, &[0.0; 4]);
        (v, items)
    };
    let (first, first_items) = draw(&keys[0]);
    let (second, second_items) = draw(&keys[1]);
    let third_bytes = media::build_vector(&doc.media[&keys[2]]).expect("a drawing").bytes();
    // Leave room for the third drawing's parse only after the first drawing's placement is dropped.
    let used = lock(&cache).bytes;
    let filler = CACHE_BYTES - third_bytes + 1 - used;
    lock(&cache).insert(filler_key, &doc.media[filler_key], None, filler);
    assert!(lock(&cache).bytes + third_bytes > CACHE_BYTES);

    let (third, _) = draw(&keys[2]);
    assert!(lock(&cache).bytes <= CACHE_BYTES);
    let cached = |key: &str| vector_for(&cache, &doc, key).expect("a drawing");
    assert!(Arc::ptr_eq(&first, &cached(&keys[0])), "the first drawing is still parsed");
    assert!(Arc::ptr_eq(&second, &cached(&keys[1])), "the second drawing is still parsed");
    assert!(Arc::ptr_eq(&third, &cached(&keys[2])), "the third drawing is cached");
    let (again, again_items) = draw(&keys[0]);
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(placed_paths(&first_items), placed_paths(&again_items), "the dropped placement is made again alike");
    let (_, second_again) = draw(&keys[1]);
    assert!(Arc::ptr_eq(&second_items, &second_again), "only the oldest placement was dropped");
}

#[test]
fn a_detailed_metafile_is_charged_for_the_paths_that_are_placed() {
    let mut emf = red_right_half_emf()[..88].to_vec();
    let mut polyline = le32(&[0, 0, 100, 100, 500]);
    for i in 0..500 {
        polyline.extend(le32(&[i % 100, i % 99]));
    }
    let record = emf_rec(4, &polyline);
    for _ in 0..5000 {
        emf.extend(&record);
    }
    emf.extend(emf_rec(14, &[0; 12]));
    let mut doc = Document::new();
    let key = doc.add_media(emf, "emf");
    let cache = media::VectorCache::default();
    let first = vector_for(&cache, &doc, &key).expect("a detailed drawing");
    let parsed = lock(&cache).bytes;
    let frame = kurbo::Rect::new(0.0, 0.0, 100.0, 100.0);
    let paths = placed_for(&cache, &doc, &key, &first, &frame, &[0.0; 4]);
    assert!(!paths.is_empty() && paths.len() < 5000, "only the placed part of the drawing is kept");
    let placed = lock(&cache).bytes;
    let path_bytes: usize = paths
        .iter()
        .map(|item| match item {
            PlacedItem::Path { path, .. } => std::mem::size_of_val(path.elements()),
            _ => 0,
        })
        .sum();
    assert!(path_bytes > 0 && placed >= parsed + path_bytes && placed <= CACHE_BYTES, "the cache charges for the retained paths");

    let again = vector_for(&cache, &doc, &key).expect("the same detailed drawing");
    assert!(Arc::ptr_eq(&first, &again), "a redraw reuses the parsed drawing");
    let paths_again = placed_for(&cache, &doc, &key, &again, &frame, &[0.0; 4]);
    assert!(Arc::ptr_eq(&paths, &paths_again), "a redraw reuses the placed paths");
    assert_eq!(lock(&cache).bytes, placed, "a redraw does not charge for the same paths twice");
}

#[test]
fn the_metafile_placement_charge_counts_each_shared_region_once() {
    let charge = |lefts: [i32; 4]| {
        let mut emf = red_right_half_emf()[..88].to_vec();
        for left in lefts {
            emf.extend(emf_rec(33, &[]));
            emf.extend(emf_rec(30, &le32(&[left, 0, 100, 100])));
            emf.extend(emf_rec(43, &le32(&[0, 0, 100, 100])));
            emf.extend(emf_rec(34, &le32(&[-1])));
        }
        emf.extend(emf_rec(14, &[0; 12]));
        let mut doc = Document::new();
        let key = doc.add_media(emf, "emf");
        let cache = media::VectorCache::default();
        let vector = vector_for(&cache, &doc, &key).expect("a clipped drawing");
        let parsed = lock(&cache).bytes;
        let frame = kurbo::Rect::new(0.0, 0.0, 100.0, 100.0);
        let items = placed_for(&cache, &doc, &key, &vector, &frame, &[0.0; 4]);
        assert_eq!(items.len(), 4);
        let placed = lock(&cache).bytes;
        placed - parsed
    };
    let same = charge([10, 10, 10, 10]);
    let runs = charge([10, 10, 20, 20]);
    let alternating = charge([10, 20, 10, 20]);
    assert!(runs > same);
    assert_eq!(alternating - runs, 2 * (runs - same));
}

/// Time of drawing a page with a metafile of 1,000, 10,000 and 100,000 shapes again (as after an
/// edit elsewhere on the page) and in 16 tiles at 400 % (a zoomed-in page):
/// `cargo test -p wordcraft-render --release --lib -- --ignored --nocapture metafile_redraw_time`.
#[test]
#[ignore = "timing only"]
fn metafile_redraw_time() {
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    for n in [1_000, 10_000, 100_000] {
        let mut d = Document::new();
        let media = d.add_media(emf_with_shapes(n), "emf");
        let mut p = wordcraft_doc::Paragraph::new();
        let obj = wordcraft_doc::para::InlineObject::Image {
            media,
            w: 300.0,
            h: 300.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        p.insert_object(0, obj, &Default::default()).unwrap();
        d.body = vec![wordcraft_doc::para_block(p)];
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let (page, opts) = (&l.pages[0], RenderOptions::default());
        render_page(&d, page, 1.0, &opts);
        let time = |f: &dyn Fn()| {
            let t = std::time::Instant::now();
            f();
            t.elapsed().as_secs_f64() * 1e3
        };
        let redraw = median((0..9).map(|_| time(&|| drop(render_page(&d, page, 1.0, &opts)))).collect());
        let (tw, th) = (page.w / 4.0, page.h / 4.0);
        let tiles = || {
            for i in 0..16 {
                let area = wordcraft_geom::Rect::new((i % 4) as f32 * tw, (i / 4) as f32 * th, tw, th);
                drop(render_area(&d, page, area, 4.0, &opts));
            }
        };
        let tiled = median((0..9).map(|_| time(&tiles)).collect());
        eprintln!("RESULT n={n} redraw_ms={redraw:.2} tiles16_ms={tiled:.2}");
    }
}

#[test]
fn bitmaps_are_shrunk_in_proportion_only_when_the_picture_is_past_the_cache() {
    let px = vello_cpu::color::PremulRgba8 { r: 1, g: 2, b: 3, a: 255 };
    let pm = |w: u16, h: u16| Some(Pixmap::from_parts(vec![px; usize::from(w) * usize::from(h)], w, h));
    let bytes = |v: &[Option<Pixmap>]| v.iter().flatten().map(|p| usize::from(p.width()) * usize::from(p.height()) * 4).sum::<usize>();
    // Within the budget: untouched.
    let kept = fit_cache(vec![pm(1000, 1000), None, pm(2000, 2000)], 1_000_000);
    assert_eq!(kept.iter().flatten().map(|p| (p.width(), p.height())).collect::<Vec<_>>(), [(1000, 1000), (2000, 2000)]);
    assert!(kept[1].is_none(), "a path item keeps its place in the list");
    // A 144 MB and a 36 MB bitmap: both shrink by the same factor.
    let fit = fit_cache(vec![pm(6000, 6000), pm(3000, 3000)], 4_000_000);
    assert!(bytes(&fit) + 4_000_000 <= CACHE_BYTES / 8, "{} bytes", bytes(&fit));
    let (a, b) = (fit[0].as_ref().unwrap(), fit[1].as_ref().unwrap());
    assert_eq!((a.width(), b.width()), (1500, 750), "each bitmap keeps its share of the pixels that fit");
    assert!(a.data().iter().all(|p| (p.r, p.g, p.b, p.a) == (1, 2, 3, 255)), "flat stays flat");
}

/// Geometry of an eighth of the budget or more leaves the bitmaps a positive allowance, so the
/// picture is still kept (and reused) when it fits the whole budget after shrinking; one whose
/// geometry alone fills the budget stays uncached.
#[test]
fn heavy_geometry_still_leaves_the_bitmaps_a_cacheable_size() {
    let px = vello_cpu::color::PremulRgba8 { r: 1, g: 2, b: 3, a: 255 };
    let pm = |w: u16, h: u16| Some(Pixmap::from_parts(vec![px; usize::from(w) * usize::from(h)], w, h));
    let bytes = |v: &[Option<Pixmap>]| v.iter().flatten().map(|p| usize::from(p.width()) * usize::from(p.height()) * 4).sum::<usize>();
    let geometry = CACHE_BYTES / 8 + 4_000_000;
    let fit = fit_cache(vec![pm(6000, 6000)], geometry);
    let size = bytes(&fit);
    assert!(size > 0 && size < 6000 * 6000 * 4, "shrunk, not dropped: {size} bytes");
    assert!(size + geometry <= CACHE_BYTES, "{size} bytes");
    // The shrunk picture is accepted by the cache and hit again.
    let src = Arc::new(vec![0u8; 1]);
    let mut c: MediaCache<u8> = MediaCache::default();
    c.insert("heavy", &src, 7, size + geometry);
    assert_eq!(c.get("heavy", &src), Some(7));
    // Just under and just over the eighth: both shrink the bitmap to a positive size, none to nothing.
    for g in [CACHE_BYTES / 8 - 1, CACHE_BYTES / 8, CACHE_BYTES / 8 + 1] {
        let size = bytes(&fit_cache(vec![pm(6000, 6000)], g));
        assert!(size > 0 && size < 6000 * 6000 * 4 && size + g <= CACHE_BYTES / 4, "geometry {g}: {size} bytes");
    }
    // Geometry that takes the whole budget leaves nothing to shrink to: the bitmap stays as it is.
    let full = fit_cache(vec![pm(6000, 6000)], CACHE_BYTES);
    assert_eq!(bytes(&full), 6000 * 6000 * 4);
}

/// #6636: an EMF+ only file (no plain EMF drawing records) whose EmfPlusDrawImage draws a
/// 32bppPARGB bitmap over the right half: the bitmap's pixels are drawn.
#[test]
fn emf_plus_only_bitmap_is_drawn() {
    // EmfPlusObject 0, an image (type 5): a 2 × 1 bitmap in PixelFormat32bppPARGB, opaque red
    // and then red at half opacity (premultiplied BGRA 0, 0, 128, 128).
    let mut image = le32(&[0xDBC0_1002_u32 as i32, 1, 2, 1, 8, 0x000E_200B, 0]);
    image.extend([0u8, 0, 255, 255, 0, 0, 128, 128]);
    let object = plus_rec(0x4008, 0x0500, &image);
    // EmfPlusDrawImage of image 0: the whole bitmap (pixel units) into x 50..100, y 0..100.
    let mut draw = le32(&[-1, 2]);
    draw.extend([0.0f32, 0.0, 2.0, 1.0, 50.0, 0.0, 50.0, 100.0].iter().flat_map(|v| v.to_le_bytes()));
    let emf = emf_plus_file(&[object, plus_rec(0x401A, 0, &draw)]);

    let (img, rect) = emf_on_page(emf, [0.0; 4], 1.0);
    let at = |fx: f32| img.pixel((rect.x + rect.w * fx) as u32, (rect.y + rect.h * 0.5) as u32);
    let (opaque, half, left) = (at(0.6), at(0.9), at(0.25));
    assert!(is_red(opaque), "the bitmap's opaque red is drawn on the right half: {opaque:?}");
    // Premultiplied half-opacity red over white paper is (255, 127, 127); read as straight
    // color it would be about (191, 127, 127).
    assert!(half[0] > 235 && (110..145).contains(&half[1]) && (110..145).contains(&half[2]), "half-opacity red: {half:?}");
    assert!(is_paper(left), "left half should be paper: {left:?}");
}

/// #6636: EmfPlusDrawImage draws a bitmap in PixelFormat32bppARGB, 24bppRGB and 32bppRGB, and a
/// compressed PNG or JPEG bitmap, in an EMF+ only file.
#[test]
fn emf_plus_only_bitmap_formats_are_drawn() {
    let encoded = |png: bool| {
        let red = [255u8, 0, 0].repeat(64);
        if png {
            let img = image::RgbImage::from_raw(8, 8, red).unwrap();
            wordcraft_geom::picture::encode_png(&image::DynamicImage::from(img)).unwrap()
        } else {
            wordcraft_geom::picture::encode_jpeg(&red, 8, 8, 100).unwrap()
        }
    };
    // Name, width, height, stride, pixel format, bitmap type (0 pixels, 1 compressed) and data.
    let cases: [(&str, i32, i32, i32, u32, i32, Vec<u8>); 5] = [
        ("32bppARGB", 2, 1, 8, 0x0026_200A, 0, [0u8, 0, 255, 255].repeat(2)),
        ("24bppRGB", 2, 1, 8, 0x0002_1808, 0, vec![0, 0, 255, 0, 0, 255, 0, 0]),
        ("32bppRGB", 2, 1, 8, 0x0002_2009, 0, [0u8, 0, 255, 0].repeat(2)),
        ("PNG", 8, 8, 0, 0, 1, encoded(true)),
        ("JPEG", 8, 8, 0, 0, 1, encoded(false)),
    ];
    for (name, w, h, stride, format, kind, data) in cases {
        let mut image = le32(&[0xDBC0_1002_u32 as i32, 1, w, h, stride, format as i32, kind]);
        image.extend(data);
        // Records are a multiple of 4 bytes long.
        image.resize(image.len().next_multiple_of(4), 0);
        let mut draw = le32(&[-1, 2]);
        draw.extend([0.0f32, 0.0, w as f32, h as f32, 50.0, 0.0, 50.0, 100.0].iter().flat_map(|v| v.to_le_bytes()));
        let emf = emf_plus_file(&[plus_rec(0x4008, 0x0500, &image), plus_rec(0x401A, 0, &draw)]);

        let (img, rect) = emf_on_page(emf, [0.0; 4], 1.0);
        let at = |fx: f32| img.pixel((rect.x + rect.w * fx) as u32, (rect.y + rect.h * 0.5) as u32);
        let (right, left) = (at(0.75), at(0.25));
        assert!(is_red(right), "{name}: the red bitmap is drawn on the right half: {right:?}");
        assert!(is_paper(left), "{name}: left half should be paper: {left:?}");
    }
}

/// An EMF+ record for [`emf_plus_file`]: type, flags and data.
fn plus_rec(typ: u16, flags: u16, data: &[u8]) -> Vec<u8> {
    let mut v = typ.to_le_bytes().to_vec();
    v.extend(flags.to_le_bytes());
    v.extend(((12 + data.len()) as u32).to_le_bytes());
    v.extend((data.len() as u32).to_le_bytes());
    v.extend(data);
    v
}

/// An EMF+ only file with the frame of [`red_right_half_emf`]: an EmfPlusHeader (96 dpi), then
/// `records`, then EmfPlusEndOfFile, in one comment record.
fn emf_plus_file(records: &[Vec<u8>]) -> Vec<u8> {
    let mut comment = 0x2B46_4D45u32.to_le_bytes().to_vec();
    comment.extend(plus_rec(0x4001, 0, &le32(&[0xDBC0_1002_u32 as i32, 1, 96, 96])));
    comment.extend(records.concat());
    comment.extend(plus_rec(0x4002, 0, &[]));
    let mut payload = (comment.len() as u32).to_le_bytes().to_vec();
    payload.extend(comment);
    let mut emf = red_right_half_emf()[..88].to_vec();
    emf.extend([emf_rec(70, &payload), emf_rec(14, &[0; 12])].concat());
    emf
}

/// Renders a document holding one 70 pt metafile picture with `crop` at `scale`: the page and the
/// picture's frame (points).
fn emf_on_page(emf: Vec<u8>, crop: [f32; 4], scale: f32) -> (Rendered, wordcraft_geom::Rect) {
    emf_on_page_sized(emf, (70.0, 70.0), crop, scale)
}

/// [`emf_on_page`] with the picture `size` (points).
fn emf_on_page_sized(emf: Vec<u8>, size: (f32, f32), crop: [f32; 4], scale: f32) -> (Rendered, wordcraft_geom::Rect) {
    let mut d = Document::new();
    let media = d.add_media(emf, "emf");
    let mut p = wordcraft_doc::Paragraph::new();
    let obj = wordcraft_doc::para::InlineObject::Image {
        media,
        w: size.0,
        h: size.1,
        alt: String::new(),
        float: Default::default(),
        crop,
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, obj, &Default::default()).unwrap();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions::default();
    let rect = page_display(&d, &l.pages[0], &opts.display)
        .iter()
        .find_map(|i| match i {
            Draw::Image { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("a picture on the page");
    (render_page(&d, &l.pages[0], scale, &opts), rect)
}

/// Whether a pixel is close to pure red.
fn is_red(p: [u8; 4]) -> bool {
    p[0] > 200 && p[1] < 60 && p[2] < 60
}

/// Whether a pixel is paper.
fn is_paper(p: [u8; 4]) -> bool {
    p[..3].iter().all(|c| *c > 200)
}

/// A clip region (INTERSECTCLIPRECT to the left half) keeps a red rectangle over the whole
/// picture to that half; once RESTOREDC drops it, a second rectangle across the bottom shows on
/// both halves.
#[test]
fn metafile_clip_region_clips_and_ends() {
    let mut emf = red_right_half_emf()[..88].to_vec();
    let brush = emf_rec(39, &le32(&[1, 0, 0x0000_00FF, 0]));
    let recs = [
        brush,
        emf_rec(37, &le32(&[1])),
        emf_rec(33, &[]),
        emf_rec(30, &le32(&[0, 0, 50, 100])),
        emf_rec(43, &le32(&[0, 0, 100, 60])),
        emf_rec(34, &le32(&[-1])),
        emf_rec(43, &le32(&[0, 80, 100, 100])),
        emf_rec(14, &[0; 12]),
    ];
    emf.extend(recs.concat());
    let (img, rect) = emf_on_page(emf, [0.0; 4], 1.0);
    let at = |fx: f32, fy: f32| img.pixel((rect.x + rect.w * fx) as u32, (rect.y + rect.h * fy) as u32);
    assert!(is_red(at(0.25, 0.3)), "inside the clip: {:?}", at(0.25, 0.3));
    assert!(is_paper(at(0.75, 0.3)), "outside the clip: {:?}", at(0.75, 0.3));
    assert!(is_red(at(0.75, 0.9)), "after the clip is restored away: {:?}", at(0.75, 0.9));
}

/// The vector cache counts each item's copy of the clip region: 100 rectangles drawn inside a
/// clip region hold 100 copies of its rectangle more than without it.
#[test]
fn metafile_cache_counts_clip_regions() {
    let bytes = |clip: bool| {
        let mut emf = red_right_half_emf()[..88].to_vec();
        if clip {
            emf.extend(emf_rec(30, &le32(&[0, 0, 50, 100])));
        }
        for i in 0..100 {
            emf.extend(emf_rec(43, &le32(&[i % 50, 0, i % 50 + 10, 10])));
        }
        emf.extend(emf_rec(14, &[0; 12]));
        media::build_vector(&emf).map(|v| v.bytes())
    };
    let (with, without) = (bytes(true).expect("a picture"), bytes(false).expect("a picture"));
    assert!(with >= without + 100 * 16, "{with} and {without}");
}

/// A hatch tile squeezed to well under a pixel tall but several pixels wide (the picture is 70 pt
/// wide and 2 pt tall) keeps its vertical lines: the row crosses red lines and the background
/// between them, not one blended color.
#[test]
fn metafile_narrow_hatch_tile_keeps_its_lines() {
    let mut emf = red_right_half_emf()[..88].to_vec();
    let brush = emf_rec(39, &le32(&[1, 2, 0x0000_00FF, 1]));
    // The stock NULL_PEN leaves the rectangle without an outline.
    let no_pen = emf_rec(37, &le32(&[0x8000_0008_u32 as i32]));
    emf.extend([brush, emf_rec(37, &le32(&[1])), no_pen, emf_rec(43, &le32(&[0, 0, 100, 100])), emf_rec(14, &[0; 12])].concat());
    let (img, rect) = emf_on_page_sized(emf, (70.0, 2.0), [0.0; 4], 1.0);
    let y = (rect.y + rect.h / 2.0) as u32;
    let row: Vec<u8> = ((rect.x + 2.0) as u32..(rect.x + rect.w - 2.0) as u32).map(|x| img.pixel(x, y)[1]).collect();
    assert!(row.iter().any(|g| *g < 160) && row.iter().any(|g| *g > 240), "red lines and background: {row:?}");
}

/// A clip path (a rectangle path over the left half, SELECTCLIPPATH with RGN_COPY) keeps a red
/// rectangle over the whole picture to that half.
#[test]
fn metafile_clip_path_clips() {
    let mut emf = red_right_half_emf()[..88].to_vec();
    let brush = emf_rec(39, &le32(&[1, 0, 0x0000_00FF, 0]));
    let recs = [
        brush,
        emf_rec(37, &le32(&[1])),
        emf_rec(59, &[]),
        emf_rec(43, &le32(&[0, 0, 50, 100])),
        emf_rec(60, &[]),
        emf_rec(67, &le32(&[5])),
        emf_rec(43, &le32(&[0, 0, 100, 100])),
        emf_rec(14, &[0; 12]),
    ];
    emf.extend(recs.concat());
    let (img, rect) = emf_on_page(emf, [0.0; 4], 1.0);
    let at = |fx: f32| img.pixel((rect.x + rect.w * fx) as u32, (rect.y + rect.h * 0.5) as u32);
    assert!(is_red(at(0.25)), "inside the clip path: {:?}", at(0.25));
    assert!(is_paper(at(0.75)), "outside the clip path: {:?}", at(0.75));
}

/// A bitmap under a world transform that turns it a quarter turn clockwise about the picture's
/// center (EmfPlusSetWorldTransform): its left pixel (red) is drawn at the top and its right pixel
/// (blue) at the bottom.
#[test]
fn emf_plus_turned_bitmap_is_drawn_turned() {
    let mut image = le32(&[0xDBC0_1002_u32 as i32, 1, 2, 1, 8, 0x000E_200B, 0]);
    // BGRA: red, then blue.
    image.extend([0u8, 0, 255, 255, 255, 0, 0, 255]);
    let turn = plus_rec(0x402A, 0, &[0.0f32, 1.0, -1.0, 0.0, 100.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
    let mut draw = le32(&[-1, 2]);
    draw.extend([0.0f32, 0.0, 2.0, 1.0, 25.0, 25.0, 50.0, 50.0].iter().flat_map(|v| v.to_le_bytes()));
    let emf = emf_plus_file(&[plus_rec(0x4008, 0x0500, &image), turn, plus_rec(0x401A, 0, &draw)]);
    let (img, rect) = emf_on_page(emf, [0.0; 4], 1.0);
    let at = |fx: f32, fy: f32| img.pixel((rect.x + rect.w * fx) as u32, (rect.y + rect.h * fy) as u32);
    let (top_right, bottom_left) = (at(0.65, 0.37), at(0.35, 0.62));
    assert!(is_red(top_right), "red at the top: {top_right:?}");
    assert!(bottom_left[2] > 200 && bottom_left[0] < 60, "blue at the bottom: {bottom_left:?}");
}

/// A geometric PS_USERSTYLE pen whose dashes and gaps are far below a pixel draws its line solid
/// instead of splitting it into dashes too small to see.
#[test]
fn metafile_sub_pixel_dashes_draw_solid() {
    let mut emf = red_right_half_emf()[..88].to_vec();
    // 10,000 device pixels over 250 mm: a device unit is 0.025 mm. The picture is 1000 units wide.
    emf[8..24].copy_from_slice(&le32(&[0, 0, 1000, 1000]));
    emf[72..80].copy_from_slice(&le32(&[10_000, 10_000]));
    // EXTCREATEPEN 1: PS_GEOMETRIC | PS_ENDCAP_FLAT | PS_USERSTYLE, 80 units wide, black, two
    // entries of 1 unit.
    let pen = emf_rec(95, &le32(&[1, 0, 0, 0, 0, 0x0001_0207, 80, 0, 0, 0, 2, 1, 1]));
    let recs = [pen, emf_rec(37, &le32(&[1])), emf_rec(27, &le32(&[0, 500])), emf_rec(54, &le32(&[1000, 500])), emf_rec(14, &[0; 12])];
    emf.extend(recs.concat());
    let (img, rect) = emf_on_page(emf, [0.0; 4], 1.0);
    let y = (rect.y + rect.h * 0.5) as u32;
    let (x0, x1) = ((rect.x + 5.0) as u32, (rect.x + rect.w - 5.0) as u32);
    let dark = (x0..x1).filter(|&x| img.pixel(x, y)[..3].iter().all(|c| *c < 60)).count();
    assert_eq!(dark, (x1 - x0) as usize, "the line is solid black");
}

/// A hatched brush (CREATEBRUSHINDIRECT, BS_HATCHED, HS_VERTICAL) fills with its red lines over
/// the background, not with a solid red.
#[test]
fn metafile_hatch_brush_draws_its_lines() {
    let mut emf = red_right_half_emf()[..88].to_vec();
    let brush = emf_rec(39, &le32(&[1, 2, 0x0000_00FF, 1]));
    emf.extend([brush, emf_rec(37, &le32(&[1])), emf_rec(43, &le32(&[0, 0, 100, 100])), emf_rec(14, &[0; 12])].concat());
    let scale = 4.0;
    let (img, rect) = emf_on_page(emf, [0.0; 4], scale);
    let y = ((rect.y + rect.h / 2.0) * scale) as u32;
    let (x0, x1) = (((rect.x + 2.0) * scale) as u32, ((rect.x + rect.w - 2.0) * scale) as u32);
    let red = (x0..x1).filter(|&x| img.pixel(x, y)[1] < 128).count();
    let n = (x1 - x0) as usize;
    assert!(red > 0 && red < n * 3 / 4, "the row crosses red lines and the background between them: {red} of {n} red");
}

/// #1899: a crop that keeps a sliver of the picture (3% here; a header's bar can be 2.7% of a
/// page-sized metafile) stretches that sliver over the frame, as the file says, for vector and
/// bitmap pictures alike. Both pictures are paper on the left half and red on the right.
#[test]
fn a_crop_keeping_a_sliver_fills_the_frame_with_it() {
    let img = image::RgbaImage::from_fn(100, 100, |x, _| image::Rgba(if x >= 50 { [255, 0, 0, 255] } else { [255; 4] }));
    let png = wordcraft_geom::picture::encode_png(&image::DynamicImage::from(img)).unwrap();
    for (bytes, ext) in [(red_right_half_emf(), "emf"), (png, "png")] {
        // (crop, where in the frame, red?): 47–50% of the source is all paper; 50–53% all red.
        for (crop, at, red) in [([0.47, 0.47, 0.5, 0.5], 0.7, false), ([0.5, 0.47, 0.47, 0.5], 0.3, true)] {
            let mut d = Document::new();
            let media = d.add_media(bytes.clone(), ext);
            let mut p = wordcraft_doc::Paragraph::new();
            let obj = wordcraft_doc::para::InlineObject::Image {
                media,
                w: 70.0,
                h: 70.0,
                alt: String::new(),
                float: Default::default(),
                crop,
                fx: Default::default(),
                ole: None,
            };
            p.insert_object(0, obj, &Default::default()).unwrap();
            d.body = vec![wordcraft_doc::para_block(p)];
            let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
            let opts = RenderOptions::default();
            let rect = page_display(&d, &l.pages[0], &opts.display)
                .iter()
                .find_map(|i| match i {
                    Draw::Image { rect, .. } => Some(*rect),
                    _ => None,
                })
                .expect("a picture on the page");
            let img = render_page(&d, &l.pages[0], 1.0, &opts);
            let px = img.pixel((rect.x + rect.w * at) as u32, (rect.y + rect.h * at) as u32);
            let is_red = px[0] > 200 && px[1] < 60 && px[2] < 60;
            let is_paper = px[..3].iter().all(|c| *c > 200);
            assert!(if red { is_red } else { is_paper }, "{ext} crop {crop:?} at {at}: {px:?}");
        }
    }
}

/// A negative crop side draws as no crop on that side, for vector and bitmap pictures alike: a
/// left side of -0.5 does not pad the source, so the frame at 55% shows the source at 55% (red).
#[test]
fn a_negative_crop_side_draws_uncropped() {
    let img = image::RgbaImage::from_fn(100, 100, |x, _| image::Rgba(if x >= 50 { [255, 0, 0, 255] } else { [255; 4] }));
    let png = wordcraft_geom::picture::encode_png(&image::DynamicImage::from(img)).unwrap();
    for (bytes, ext) in [(red_right_half_emf(), "emf"), (png, "png")] {
        let mut d = Document::new();
        let media = d.add_media(bytes, ext);
        let mut p = wordcraft_doc::Paragraph::new();
        let obj = wordcraft_doc::para::InlineObject::Image {
            media,
            w: 70.0,
            h: 70.0,
            alt: String::new(),
            float: Default::default(),
            crop: [-0.5, 0.0, 0.0, 0.0],
            fx: Default::default(),
            ole: None,
        };
        p.insert_object(0, obj, &Default::default()).unwrap();
        d.body = vec![wordcraft_doc::para_block(p)];
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let opts = RenderOptions::default();
        let rect = page_display(&d, &l.pages[0], &opts.display)
            .iter()
            .find_map(|i| match i {
                Draw::Image { rect, .. } => Some(*rect),
                _ => None,
            })
            .expect("a picture on the page");
        let img = render_page(&d, &l.pages[0], 1.0, &opts);
        let px = img.pixel((rect.x + rect.w * 0.55) as u32, (rect.y + rect.h * 0.5) as u32);
        assert!(is_red(px), "{ext}: {px:?}");
    }
}

#[test]
fn cosmetic_metafile_pen_is_one_device_pixel_wide() {
    // MOVETO (0, 50), LINETO (100, 50) with the default cosmetic black pen: a hairline across the middle.
    let mut emf = red_right_half_emf()[..88].to_vec();
    emf.extend([emf_rec(27, &le32(&[0, 50])), emf_rec(54, &le32(&[100, 50])), emf_rec(14, &[0; 12])].concat());
    let mut d = Document::new();
    let media = d.add_media(emf, "emf");
    let mut p = wordcraft_doc::Paragraph::new();
    let obj = wordcraft_doc::para::InlineObject::Image {
        media,
        w: 70.0,
        h: 70.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, obj, &Default::default()).unwrap();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions::default();
    let rect = page_display(&d, &l.pages[0], &opts.display)
        .iter()
        .find_map(|i| match i {
            Draw::Image { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("a picture on the page");
    let scale = 2.0;
    let img = render_page(&d, &l.pages[0], scale, &opts);
    let (x, y) = (((rect.x + rect.w / 2.0) * scale) as u32, ((rect.y + rect.h / 2.0) * scale) as u32);
    let darkest = (y - 3..=y + 3).map(|y| img.pixel(x, y)[0]).min().unwrap_or(255);
    // A 0.1 pt line would cover a fifth of a pixel (about 204); one device pixel covers at least half of one.
    assert!(darkest < 140, "the hairline should be clearly visible: {darkest}");
}

/// #1764: an EMF picture's text (EXTCREATEFONTINDIRECTW, SELECTOBJECT, SETTEXTCOLOR, EXTTEXTOUTW)
/// is painted, not dropped.
#[test]
fn metafile_text_records_are_painted() {
    let mut font = emf_rec(82, &le32(&[1, -20, 0, 0, 0, 700, 0, 0]));
    let mut name: Vec<u8> = "Arial".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    name.resize(64, 0);
    font.extend(name);
    font[4..8].copy_from_slice(&104u32.to_le_bytes());
    // "WWWW" at (5, 40), top-aligned, no dx array.
    let mut text = emf_rec(84, &le32(&[0, 0, 100, 100, 1, 0, 0, 5, 40, 4, 76, 0, 0, 0, 0, 0, 0]));
    text.extend("WWWW".encode_utf16().flat_map(|u| u.to_le_bytes()));
    text[4..8].copy_from_slice(&84u32.to_le_bytes());
    let mut emf = red_right_half_emf()[..88].to_vec();
    emf.extend([font, emf_rec(37, &le32(&[1])), emf_rec(24, &le32(&[0])), text, emf_rec(14, &[0; 12])].concat());
    let mut d = Document::new();
    let media = d.add_media(emf, "emf");
    let mut p = wordcraft_doc::Paragraph::new();
    let obj = wordcraft_doc::para::InlineObject::Image {
        media,
        w: 70.0,
        h: 70.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, obj, &Default::default()).unwrap();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions::default();
    let rect = page_display(&d, &l.pages[0], &opts.display)
        .iter()
        .find_map(|i| match i {
            Draw::Image { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("a picture on the page");
    let scale = 2.0;
    let img = render_page(&d, &l.pages[0], scale, &opts);
    let (x0, y0) = ((rect.x * scale) as u32, (rect.y * scale) as u32);
    let (x1, y1) = (((rect.x + rect.w) * scale) as u32, ((rect.y + rect.h) * scale) as u32);
    let dark = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| img.pixel(x, y)[0] < 100).count();
    assert!(dark > 50, "the text is painted inside the picture: {dark} dark pixels");
}

/// With the opaque background mode (the default) and a red background color (SETBKCOLOR), a text
/// run's character cells are filled red behind the black text.
#[test]
fn metafile_text_fills_its_opaque_background() {
    let mut font = emf_rec(82, &le32(&[1, -20, 0, 0, 0, 400, 0, 0]));
    let mut name: Vec<u8> = "Arial".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    name.resize(64, 0);
    font.extend(name);
    font[4..8].copy_from_slice(&104u32.to_le_bytes());
    let mut text = emf_rec(84, &le32(&[0, 0, 100, 100, 1, 0, 0, 5, 40, 4, 76, 0, 0, 0, 0, 0, 0]));
    text.extend("WWWW".encode_utf16().flat_map(|u| u.to_le_bytes()));
    text[4..8].copy_from_slice(&84u32.to_le_bytes());
    let mut emf = red_right_half_emf()[..88].to_vec();
    let bk = emf_rec(25, &le32(&[0x0000_00FF]));
    emf.extend([bk, font, emf_rec(37, &le32(&[1])), emf_rec(24, &le32(&[0])), text, emf_rec(14, &[0; 12])].concat());
    let scale = 2.0;
    let (img, rect) = emf_on_page(emf, [0.0; 4], scale);
    let (x0, y0) = ((rect.x * scale) as u32, (rect.y * scale) as u32);
    let (x1, y1) = (((rect.x + rect.w) * scale) as u32, ((rect.y + rect.h) * scale) as u32);
    let red = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| is_red(img.pixel(x, y))).count();
    assert!(red > 50, "the character cells are filled red: {red} red pixels");
}

/// An EMF text run whose anchor sits inside the picture but whose font is billions of units
/// tall: each glyph's curves would span billions of device pixels, which the rasteriser
/// subdivides for ever. Glyphs that big (or off the raster) are left out; the page renders.
#[test]
fn metafile_text_with_a_huge_font_is_left_out() {
    let mut font = emf_rec(82, &le32(&[1, -2_000_000_000, 0, 0, 0, 400, 0, 0]));
    let mut name: Vec<u8> = "Arial".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    name.resize(64, 0);
    font.extend(name);
    font[4..8].copy_from_slice(&104u32.to_le_bytes());
    let mut text = emf_rec(84, &le32(&[0, 0, 100, 100, 1, 0, 0, 5, 40, 4, 76, 0, 0, 0, 0, 0, 0]));
    text.extend("WOWS".encode_utf16().flat_map(|u| u.to_le_bytes()));
    text[4..8].copy_from_slice(&84u32.to_le_bytes());
    let mut emf = red_right_half_emf()[..88].to_vec();
    emf.extend([font, emf_rec(37, &le32(&[1])), emf_rec(24, &le32(&[0])), text, emf_rec(14, &[0; 12])].concat());
    let mut d = Document::new();
    let media = d.add_media(emf, "emf");
    let mut p = wordcraft_doc::Paragraph::new();
    let obj = wordcraft_doc::para::InlineObject::Image {
        media,
        w: 70.0,
        h: 70.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, obj, &Default::default()).unwrap();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let start = std::time::Instant::now();
    let img = render_page(&d, &l.pages[0], 1.0, &RenderOptions::default());
    // About 20 ms without the huge glyphs; drawing them ran past 4 minutes without finishing.
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "{:?}", start.elapsed());
    assert_eq!(img.width, 612);
    // Leaving them out is logged (once a run, so it may have been by another test already).
    assert!(OVERSIZED_GLYPHS_NOTED.load(std::sync::atomic::Ordering::Relaxed), "the left-out glyphs are logged");
}

/// Glyphs left out for their size are logged the first time only: a page is drawn on every
/// repaint. A run with none left out logs nothing and doesn't use up the warning.
#[test]
fn oversized_glyphs_are_logged_once_a_run() {
    let noted = std::sync::atomic::AtomicBool::new(false);
    assert!(!note_oversized_glyphs(&noted, 0), "nothing left out, nothing logged");
    assert!(!noted.load(std::sync::atomic::Ordering::Relaxed));
    assert!(note_oversized_glyphs(&noted, 4), "the first glyphs left out are logged");
    assert!(!note_oversized_glyphs(&noted, 2), "later ones aren't");
}

#[test]
fn unreadable_metafile_keeps_the_grey_box() {
    let mut d = Document::new();
    // The header alone has no records, so the metafile does not parse.
    let media = d.add_media(red_right_half_emf()[..88].to_vec(), "emf");
    let mut p = wordcraft_doc::Paragraph::new();
    let obj = wordcraft_doc::para::InlineObject::Image {
        media,
        w: 70.0,
        h: 70.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, obj, &Default::default()).unwrap();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions::default();
    let rect = page_display(&d, &l.pages[0], &opts.display)
        .iter()
        .find_map(|i| match i {
            Draw::Image { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("a picture on the page");
    let img = render_page(&d, &l.pages[0], 1.0, &opts);
    assert_eq!(img.pixel((rect.x + rect.w / 2.0) as u32, (rect.y + rect.h / 2.0) as u32), [0xD0, 0xD0, 0xD0, 255]);
}

#[test]
fn shapes_have_paths() {
    let r = kurbo::Rect::new(0.0, 0.0, 10.0, 10.0);
    for k in [
        ShapeKind::Rectangle,
        ShapeKind::Ellipse,
        ShapeKind::FlowchartOr,
        ShapeKind::Star,
        ShapeKind::Heart,
        ShapeKind::Arrow,
        ShapeKind::ArrowLeft,
        ShapeKind::ArrowUp,
        ShapeKind::ArrowDown,
        ShapeKind::Line,
    ] {
        assert!(!shape_path(k, r, None).elements().is_empty());
    }
}

#[test]
fn dashed_outline_has_gaps() {
    use wordcraft_doc::{
        connector::ShapeExtra,
        line_dash::LineDash,
        para::{Anchor, Float, InlineObject, Wrap},
    };
    let image = |dash| {
        let shape = InlineObject::Shape {
            kind: ShapeKind::Rectangle,
            w: 70.0,
            h: 28.0,
            fill: None,
            stroke: Some(Rgb(192, 0, 0)),
            stroke_width: 1.0,
            float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 100.0, y: 100.0, ..Default::default() },
            story: None,
            freeform: None,
            effects: Default::default(),
            extra: ShapeExtra { dash, ..Default::default() },
        };
        let mut p = wordcraft_doc::Paragraph::new();
        p.insert_object(0, shape, &Default::default()).unwrap();
        let mut d = Document::new();
        d.body = vec![wordcraft_doc::para_block(p)];
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        render_page(&d, &l.pages[0], 4.0, &RenderOptions::default())
    };
    let solid = image(LineDash::Solid);
    let dashed = image(LineDash::Dash);
    assert!(solid.pixel(422, 400)[1] < 80);
    assert_eq!(dashed.pixel(422, 400), [255, 255, 255, 255]);
    assert!(dashed.pixel(406, 400)[1] < 80);
}

/// Distinguish flat, square and round endpoints for both preset lines and connector paths.
#[test]
fn shape_line_caps_reach_the_screen() {
    use wordcraft_doc::{
        connector::{LineCap, ShapeExtra},
        para::{Anchor, Float, InlineObject, Wrap},
    };
    // A preset line uses Draw::Shape; a straight connector uses Draw::Path.
    for kind in [ShapeKind::Line, ShapeKind::StraightConnector] {
        for cap in [LineCap::Flat, LineCap::Square, LineCap::Round] {
            let shape = InlineObject::Shape {
                kind,
                w: 40.0,
                h: 0.0,
                fill: None,
                stroke: Some(Rgb::BLACK),
                stroke_width: 10.0,
                float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 100.0, y: 100.0, ..Default::default() },
                story: None,
                freeform: None,
                effects: Default::default(),
                extra: ShapeExtra { cap, ..Default::default() },
            };
            let mut p = wordcraft_doc::Paragraph::new();
            p.insert_object(0, shape, &Default::default()).unwrap();
            let mut d = Document::new();
            d.body = vec![wordcraft_doc::para_block(p)];
            let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
            let image = render_page(&d, &l.pages[0], 4.0, &RenderOptions::default());
            let painted = |x, y| image.pixel(x, y)[0] < 80;
            assert!(painted(404, 400), "line interior: {kind:?} {cap:?}");
            assert_eq!(painted(388, 400), cap != LineCap::Flat, "past the endpoint: {kind:?} {cap:?}");
            assert_eq!(painted(384, 384), cap == LineCap::Square, "square corner: {kind:?} {cap:?}");
        }
    }
}

/// A dotted line with round or square caps keeps its gaps, as in Word: the caps stay inside each
/// dot. A 4 pt `sysDot` line paints 4 pt dots 4 pt apart (before, the caps closed the gaps).
#[test]
fn capped_dotted_lines_keep_their_gaps() {
    use wordcraft_doc::{
        connector::{LineCap, ShapeExtra},
        line_dash::LineDash,
        para::{Anchor, Float, InlineObject, Wrap},
    };
    for kind in [ShapeKind::Line, ShapeKind::StraightConnector] {
        for cap in [LineCap::Flat, LineCap::Square, LineCap::Round] {
            let shape = InlineObject::Shape {
                kind,
                w: 40.0,
                h: 0.0,
                fill: None,
                stroke: Some(Rgb::BLACK),
                stroke_width: 4.0,
                float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 100.0, y: 100.0, ..Default::default() },
                story: None,
                freeform: None,
                effects: Default::default(),
                extra: ShapeExtra { cap, dash: LineDash::SystemDot, ..Default::default() },
            };
            let mut p = wordcraft_doc::Paragraph::new();
            p.insert_object(0, shape, &Default::default()).unwrap();
            let mut d = Document::new();
            d.body = vec![wordcraft_doc::para_block(p)];
            let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
            let image = render_page(&d, &l.pages[0], 4.0, &RenderOptions::default());
            let painted = |x_pt: f32| image.pixel((x_pt * 4.0) as u32, 400)[0] < 80;
            // Flat: dots 100–104, 108–112 pt. Square and round: the same, centred on 100 and 108.
            let (dot, gap) = if cap == LineCap::Flat { (102.0, 106.0) } else { (100.5, 104.0) };
            assert!(painted(dot), "{kind:?} {cap:?}: first dot");
            assert!(!painted(gap), "{kind:?} {cap:?}: the gap after it");
            assert!(painted(gap + 4.0), "{kind:?} {cap:?}: second dot");
        }
    }
}

#[test]
fn zero_width_connector_dashes() {
    use wordcraft_doc::{
        connector::ShapeExtra,
        line_dash::LineDash,
        para::{Anchor, Float, InlineObject, Wrap},
    };
    let shape = InlineObject::Shape {
        kind: ShapeKind::ElbowConnector,
        w: 70.0,
        h: 28.0,
        fill: None,
        stroke: Some(Rgb(192, 0, 0)),
        stroke_width: 0.0,
        float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 100.0, y: 100.0, ..Default::default() },
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: ShapeExtra { dash: LineDash::Dash, ..Default::default() },
    };
    let mut p = wordcraft_doc::Paragraph::new();
    p.insert_object(0, shape, &Default::default()).unwrap();
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let image = render_page(&d, &l.pages[0], 8.0, &RenderOptions::default());
    // A 0.75 pt stroke has a 3 pt dash followed by a 2.25 pt gap.
    assert!(image.pixel(812, 800)[1] < 80, "inside the first dash");
    assert_eq!(image.pixel(832, 800), [255, 255, 255, 255], "inside the first gap");
}

/// Dash lengths too small to cut the path make kurbo's dash iterator spin without moving along
/// it (and every piece is more stroke to build): such a pattern is drawn solid, as are negative
/// and non-finite ones. A normal dash pattern still dashes.
#[test]
fn hostile_dash_patterns_draw_solid_and_finish() {
    use wordcraft_doc::graphic::PathSeg;
    let line = |dash: Vec<f32>| Draw::Path {
        segs: vec![PathSeg::Move(10.0, 20.0), PathSeg::Line(90.0, 20.0)],
        fill: None,
        stroke: Some(Rgb(0, 0, 0)),
        stroke_width: 2.0,
        dash,
        cap: Default::default(),
    };
    let start = std::time::Instant::now();
    for dash in [vec![1e-30, 1e-30], vec![1e-30], vec![-1.0, 2.0], vec![f32::NAN, 1.0], vec![f32::INFINITY, 1.0], vec![0.0, 0.0]] {
        let img =
            render_items(&Document::new(), &[line(dash.clone())], wordcraft_geom::Rect::new(0.0, 0.0, 100.0, 40.0), 1.0, &RenderOptions::default());
        assert!(img.pixel(50, 20)[3] > 200, "{dash:?} draws solid");
    }
    // Milliseconds drawn solid; drawn as dashes they ran past 4 minutes without finishing.
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "{:?}", start.elapsed());
    let dashed =
        render_items(&Document::new(), &[line(vec![10.0, 10.0])], wordcraft_geom::Rect::new(0.0, 0.0, 100.0, 40.0), 1.0, &RenderOptions::default());
    assert!(dashed.pixel(15, 20)[3] > 200 && dashed.pixel(25, 20)[3] == 0, "a normal pattern dashes");
    assert!(safe_dashes([3.0, 1.0], 1000.0).len() == 2);
    assert!(safe_dashes([1e-3, 1e-3], 1000.0).is_empty(), "a million pieces");
    assert!(safe_dashes(std::iter::repeat_n(1.0, 200_000), 1.0).is_empty(), "too many entries");
}

#[test]
fn flowchart_or_spokes() {
    let r = kurbo::Rect::new(0.0, 0.0, 10.0, 10.0);
    let path = shape_path(ShapeKind::FlowchartOr, r, None);
    let elements = path.elements();
    for pair in [
        [kurbo::PathEl::MoveTo((0.0, 5.0).into()), kurbo::PathEl::LineTo((10.0, 5.0).into())],
        [kurbo::PathEl::MoveTo((5.0, 0.0).into()), kurbo::PathEl::LineTo((5.0, 10.0).into())],
    ] {
        assert!(elements.windows(2).any(|w| w == pair), "missing spoke {pair:?}");
    }
}

/// A rounded rectangle laid out and rendered: its corner pixel is painted when the corner is
/// square, left white with the default corner; turned a quarter, the same.
#[test]
fn rendered_rounded_rectangles_follow_their_corner() {
    use wordcraft_doc::para::{Anchor, Float, ShapeKind, Wrap};
    let rendered = |corner: Option<u32>, rot: f32| {
        let float = Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 100.0, y: 100.0, rot, ..Default::default() };
        let shape = wordcraft_doc::para::InlineObject::Shape {
            kind: ShapeKind::RoundedRectangle,
            w: 200.0,
            h: 200.0,
            fill: Some(wordcraft_doc::fill::Fill::solid(wordcraft_doc::props::Rgb(0, 0, 0))),
            stroke: None,
            stroke_width: 0.0,
            float,
            story: None,
            freeform: None,
            effects: Default::default(),
            extra: wordcraft_doc::connector::ShapeExtra { corner, ..Default::default() },
        };
        let mut p = wordcraft_doc::Paragraph::new();
        p.insert_object(0, shape, &Default::default()).unwrap();
        let mut d = Document::new();
        d.body = vec![wordcraft_doc::para_block(p)];
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        render_page(&d, &l.pages[0], 1.0, &RenderOptions::default())
    };
    for rot in [0.0, 90.0] {
        // 3 pt in from the frame's top-left corner, and its middle.
        let (corner, middle) = ((103, 103), (200, 200));
        let square = rendered(Some(0), rot);
        assert_eq!(square.pixel(corner.0, corner.1)[0], 0, "square corner, turned {rot}");
        let rounded = rendered(None, rot);
        assert_eq!(rounded.pixel(corner.0, corner.1)[0], 255, "default corner, turned {rot}");
        assert_eq!(rounded.pixel(middle.0, middle.1)[0], 0, "filled, turned {rot}");
    }
}

/// A rounded rectangle's corner is its file's (`roundRect`'s `adj`), not always 16%.
#[test]
fn rounded_rectangle_corners_follow_their_radius() {
    use kurbo::Shape;
    let r = kurbo::Rect::new(0.0, 0.0, 200.0, 100.0);
    let inside = |corner, pt: (f64, f64)| shape_path(ShapeKind::RoundedRectangle, r, corner).contains(pt.into());
    // Two points inside the top-left corner: 1 pt and 4 pt in from both edges.
    let (tip, near) = ((1.0, 1.0), (4.0, 4.0));
    assert!(inside(Some(0), tip), "square corner");
    assert!(!inside(Some(3_565), tip) && inside(Some(3_565), near), "3.565 pt corner");
    assert!(!inside(None, near), "16 pt corner by default");
    assert!(!inside(Some(u32::MAX), (14.0, 14.0)) && inside(Some(u32::MAX), (100.0, 1.0)), "round ends");
}

/// #611: a line runs as DrawingML's `line` preset does, top-left to bottom-right (Word's
/// files flip it for the other diagonal), not bottom-left to top-right.
#[test]
fn a_line_runs_from_top_left_to_bottom_right() {
    let p = shape_path(ShapeKind::Line, kurbo::Rect::new(10.0, 20.0, 30.0, 60.0), None);
    assert_eq!(p.elements(), &[kurbo::PathEl::MoveTo((10.0, 20.0).into()), kurbo::PathEl::LineTo((30.0, 60.0).into())]);
}

#[test]
fn paths_far_past_every_canvas_are_not_flattened() {
    let line = |x: f64| {
        let mut p = kurbo::BezPath::new();
        p.move_to((0.0, 0.0));
        p.curve_to((x, 0.0), (x, x), (0.0, x));
        p
    };
    assert!(path_extent_ok(Affine::IDENTITY, &line(500.0)));
    assert!(path_extent_ok(Affine::scale(4.0), &line(200_000.0)), "a large page at a high zoom");
    assert!(!path_extent_ok(Affine::IDENTITY, &line(1e15)));
    assert!(!path_extent_ok(Affine::scale(1e12), &line(10.0)));
    assert!(!path_extent_ok(Affine::IDENTITY, &line(f64::NAN)));
}

#[test]
fn rules_of_one_width_cover_the_same_whole_pixels_at_every_zoom() {
    for zoom in [0.5, 0.6, 0.75] {
        for ppp in [1.0, 1.25] {
            let k = zoom * ppp * 96.0 / 72.0;
            let view = Affine::new([k, 0.0, 0.0, k, 37.3, 12.9]);
            let mut widths = Vec::new();
            for i in 0..20 {
                let pos = 10.0 + f64::from(i) * 17.37;
                let (w_h, (_, oy)) = snap_rule(view, (5.0, pos, 400.0, pos), 0.5).unwrap();
                let (w_v, (ox, _)) = snap_rule(view, (pos, 5.0, pos, 400.0), 0.5).unwrap();
                widths.push(w_h);
                widths.push(w_v);
                for (w, centre) in [(w_h, (pos + oy) * k + 12.9), (w_v, (pos + ox) * k + 37.3)] {
                    let edge = centre - w / 2.0;
                    assert!((edge - edge.round()).abs() < 1e-9, "zoom {zoom} ppp {ppp}: edge {edge} is off the pixel grid");
                }
            }
            assert!(widths.iter().all(|w| *w == widths[0] && *w >= 1.0 && w.fract() == 0.0), "zoom {zoom} ppp {ppp}: {widths:?}");
        }
    }
    assert!(snap_rule(Affine::rotate(0.3), (0.0, 0.0, 9.0, 0.0), 0.5).is_none());
    assert!(snap_rule(Affine::scale(2.0), (0.0, 0.0, 9.0, 4.0), 0.5).is_none());
}

#[test]
fn rules_snap_by_the_scale_across_them_on_a_page_scaled_a_little_differently_each_way() {
    // A page raster made to fill a whole number of pixels is scaled a pixel in a thousand or two
    // differently across and down. A level rule lies where the scale down the page puts it, and
    // an upright one where the scale across does.
    for (kx, ky) in [(2.0, 2.002), (2.002, 2.0), (2.933, 2.9334), (1.3333, 1.3329)] {
        let view = Affine::new([kx, 0.0, 0.0, ky, 37.3, 12.9]);
        assert!(is_upright(view));
        for i in 0..40 {
            let pos = 10.0 + f64::from(i) * 17.37;
            let (w_h, (_, oy)) = snap_rule(view, (5.0, pos, 400.0, pos), 0.5).unwrap();
            let (w_v, (ox, _)) = snap_rule(view, (pos, 5.0, pos, 400.0), 0.5).unwrap();
            for (w, centre, lies) in [(w_h, (pos + oy) * ky + 12.9, pos * ky + 12.9), (w_v, (pos + ox) * kx + 37.3, pos * kx + 37.3)] {
                let edge = centre - w / 2.0;
                assert!((edge - edge.round()).abs() < 1e-9, "scales {kx} {ky}: edge {edge} is off the pixel grid");
                // Snapped onto the grid from where it lies: never further than its own width and half a pixel.
                assert!((centre - lies).abs() <= w / 2.0 + 0.5 + 1e-9, "scales {kx} {ky}: moved {} px", centre - lies);
            }
        }
    }
    // The case from review: a level rule at 250 pt, half a point wide, at 2.0 across and 2.002 down, is a pixel
    // wide and centred on 500.5 already. It stays there.
    let view = Affine::scale_non_uniform(2.0, 2.002);
    let (w, (_, oy)) = snap_rule(view, (5.0, 250.0, 400.0, 250.0), 0.5).unwrap();
    assert_eq!(w, 1.0);
    assert!(((250.0 + oy) * 2.002 - 500.5).abs() < 1e-9, "centre {}", (250.0 + oy) * 2.002);
    assert_eq!((rule_scale(view, true), rule_scale(view, false)), (2.002, 2.0));
}

/// The same three pictures that don't draw as in the PDF test: each stays a grey box, and the page's
/// pixels are what they were before strict export existed (#6005).
#[test]
fn undecodable_pictures_keep_their_grey_box_pixels() {
    let mut whole = wordcraft_geom::picture::encode_format(
        &image::DynamicImage::from(image::RgbaImage::from_fn(16, 8, |x, y| image::Rgba([(x * 15) as u8, (y * 30) as u8, 200, 255])).clone()),
        image::ImageFormat::Png,
    )
    .unwrap();
    let cut = whole.len() - 24;
    whole.truncate(cut);
    let mut d = Document::new();
    let mut p = wordcraft_doc::Paragraph::new();
    for (bytes, ext) in [(b"this is not a picture at all".to_vec(), "bin"), (whole, "png"), (vec![1, 0, 0, 0, 88, 0, 0, 0], "emf")] {
        let media = d.add_media(bytes, ext);
        let n = p.len();
        let obj = wordcraft_doc::para::InlineObject::Image {
            media,
            w: 60.0,
            h: 40.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        p.insert_object(n, obj, &Default::default()).unwrap();
    }
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions::default();
    let img = render_page(&d, &l.pages[0], 1.0, &opts);
    let boxes = page_display(&d, &l.pages[0], &opts.display).iter().filter(|i| matches!(i, Draw::Image { .. })).count();
    assert_eq!(boxes, 3);
    // FNV-1a of the pixels, recorded before the shared decode check existed.
    let h = img.pixels.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3));
    assert_eq!(h, 0x79f9f1d3602a9925, "{h:#x}");
}

/// The cache charge for a metafile's geometry covers what its items keep after their pixels move
/// out: a pattern's path and tile, and the clip rectangles and clip paths of every kind of item.
/// A tile or clip path shared by several items is charged once.
#[test]
fn geometry_bytes_counts_pattern_tiles_and_clips_once() {
    use craft_metafile::{ClipPath, Tile};
    let segs = |n: usize| vec![Seg::Line(0.0, 0.0); n];
    let pic = |items: Vec<Item>| Picture { width: 10.0, height: 10.0, items, ..Default::default() };
    let base = crate::media::geometry_bytes(&pic(vec![]));
    let tile = Arc::new(Tile { width: 1000, height: 1000, rgba: vec![0; 4_000_000], cell: [1.0, 1.0], origin: [0.0, 0.0] });
    let pattern = |tile: &Arc<Tile>| Item::Pattern { segs: segs(1000), even_odd: false, tile: tile.clone(), region: None, clips: vec![] };
    let one = crate::media::geometry_bytes(&pic(vec![pattern(&tile)]));
    assert!(one - base >= 4_000_000 + 1000 * std::mem::size_of::<Seg>(), "{} bytes", one - base);
    // Two fills of the same brush keep one tile.
    let two = crate::media::geometry_bytes(&pic(vec![pattern(&tile), pattern(&tile)]));
    assert!(two - one < 1_000_000, "the shared tile is charged once: {} bytes more", two - one);
    // A clip path shared by two bitmaps is charged once; a clip region is charged per item.
    let clip = Arc::new(ClipPath { segs: segs(100_000), even_odd: false });
    let bitmap = |clips: Vec<Arc<ClipPath>>, region: Option<Vec<[f32; 4]>>| Item::Bitmap {
        rect: [0.0; 4],
        transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        width: 0,
        height: 0,
        rgba: vec![],
        region,
        clips,
    };
    let plain = crate::media::geometry_bytes(&pic(vec![bitmap(vec![], None)]));
    let clipped = crate::media::geometry_bytes(&pic(vec![bitmap(vec![clip.clone()], None), bitmap(vec![clip.clone()], None)]));
    let clip_bytes = 100_000 * std::mem::size_of::<Seg>();
    assert!(clipped - 2 * plain >= clip_bytes && clipped - 2 * plain < 2 * clip_bytes, "{} bytes", clipped - 2 * plain);
    let region = crate::media::geometry_bytes(&pic(vec![bitmap(vec![], Some(vec![[0.0; 4]; 1000]))]));
    assert!(region - plain >= 1000 * 16, "{} bytes", region - plain);
}

/// The parser collects segments and dashes without shrinking them, so the charge follows the
/// capacity a vector keeps, not only its length.
#[test]
fn geometry_bytes_charges_the_capacity_of_segment_and_dash_vectors() {
    use craft_metafile::LineStyle;
    let pic = |items: Vec<Item>| Picture { width: 10.0, height: 10.0, items, ..Default::default() };
    let path = |segs: Vec<Seg>, dash: Vec<f32>| Item::Path {
        segs,
        fill: None,
        stroke: Some(([0, 0, 0, 255], 1.0)),
        line: LineStyle { dash, ..LineStyle::default() },
        even_odd: false,
        region: None,
        clips: vec![],
    };
    let tight = crate::media::geometry_bytes(&pic(vec![path(vec![Seg::Line(0.0, 0.0); 2], vec![1.0; 2])]));
    let mut segs = Vec::with_capacity(10_000);
    segs.extend([Seg::Line(0.0, 0.0); 2]);
    let mut dash = Vec::with_capacity(1_000);
    dash.extend([1.0f32; 2]);
    let slack = crate::media::geometry_bytes(&pic(vec![path(segs, dash)]));
    assert!(slack - tight >= 9_000 * std::mem::size_of::<Seg>(), "{} bytes more", slack - tight);
}

/// A stroked path keeps its dash array on the heap, and a text item keeps its boxed record and font
/// name; the cache charge counts both, so many dashed paths or text records are not under-counted.
#[test]
fn geometry_bytes_counts_dash_arrays_and_text_records() {
    use craft_metafile::{Font, HAlign, LineStyle, Text, VAlign};
    let pic = |items: Vec<Item>| Picture { width: 10.0, height: 10.0, items, ..Default::default() };
    let path = |dash: usize| Item::Path {
        segs: vec![Seg::Line(0.0, 0.0); 2],
        fill: None,
        stroke: Some(([0, 0, 0, 255], 1.0)),
        line: LineStyle { dash: vec![1.0; dash], ..LineStyle::default() },
        even_odd: false,
        region: None,
        clips: vec![],
    };
    let solid = crate::media::geometry_bytes(&pic(vec![path(0)]));
    let dashed = crate::media::geometry_bytes(&pic(vec![path(16)]));
    assert_eq!(dashed - solid, 16 * std::mem::size_of::<f32>());
    let text = |family: &str| {
        Item::Text(Box::new(Text {
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            text: "ab".into(),
            dx: vec![1.0; 2],
            font: Font { family: family.into(), ..Font::default() },
            color: [0, 0, 0, 255],
            background: None,
            h_align: HAlign::default(),
            v_align: VAlign::default(),
            clip: None,
            region: None,
            clips: vec![],
        }))
    };
    let bare = crate::media::geometry_bytes(&pic(vec![text("")]));
    let named = crate::media::geometry_bytes(&pic(vec![text("Some Long Face Name")]));
    assert_eq!(named - bare, "Some Long Face Name".len());
    let empty = crate::media::geometry_bytes(&pic(vec![]));
    assert!(bare - empty >= std::mem::size_of::<Text>(), "the boxed Text struct is charged: {} bytes", bare - empty);
}

/// The placeholder for a picture `bytes` shown 200 × 150 pt, one row per pixel row: `Some(true)`
/// for dark (text) pixels, `Some(false)` for the grey fill, `None` for anything else.
fn placeholder_pixels(bytes: Vec<u8>) -> Vec<Vec<Option<bool>>> {
    let mut d = Document::new();
    let media = d.add_media(bytes, "png");
    let mut p = wordcraft_doc::Paragraph::new();
    let obj = wordcraft_doc::para::InlineObject::Image {
        media,
        w: 200.0,
        h: 150.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, obj, &Default::default()).unwrap();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let opts = RenderOptions::default();
    let rect = page_display(&d, &l.pages[0], &opts.display)
        .iter()
        .find_map(|i| match i {
            Draw::Image { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("a picture on the page");
    let img = render_page(&d, &l.pages[0], 1.0, &opts);
    ((rect.y.ceil() as u32)..((rect.y + rect.h).floor() as u32))
        .map(|y| {
            ((rect.x.ceil() as u32)..((rect.x + rect.w).floor() as u32))
                .map(|x| {
                    let px = img.pixel(x, y);
                    if px[..3] == [0xD0; 3] {
                        Some(false)
                    } else if px[..3].iter().all(|c| *c < 0x90) {
                        Some(true)
                    } else {
                        None
                    }
                })
                .collect()
        })
        .collect()
}

/// #5637: a picture too large to decode is not just a grey box: the box says why, in three
/// upright lines centred in it.
#[test]
fn a_picture_too_large_to_decode_says_so_in_its_box() {
    let huge = ihdr_only_png(8333, 8333);
    assert!(decode_pixmap(&huge).is_none(), "the decode budget refuses it");
    let grid = placeholder_pixels(huge);
    let (h, w) = (grid.len() as f64, grid[0].len() as f64);
    assert!(grid.iter().flatten().any(|p| *p == Some(false)), "the grey placeholder is drawn");
    let inked: Vec<bool> = grid.iter().map(|row| row.contains(&Some(true))).collect();
    let rows: Vec<usize> = (0..inked.len()).filter(|y| inked[*y]).collect();
    assert!(!rows.is_empty(), "the placeholder carries a message, not a plain grey box");
    // Three lines of text: three bands of inked rows with blank rows between them.
    let bands = (0..inked.len()).filter(|y| inked[*y] && (*y == 0 || !inked[*y - 1])).count();
    assert_eq!(bands, 3, "three lines of text, inked rows {rows:?}");
    // Centred both ways; glyphs flipped about their baselines would sit several pixels low.
    let (top, bottom) = (rows[0] as f64, *rows.last().unwrap() as f64);
    assert!(((top + bottom) / 2.0 - h / 2.0).abs() < 3.0, "centred vertically: rows {top}..{bottom} of {h}");
    let cols: Vec<usize> = (0..grid[0].len()).filter(|x| grid.iter().any(|row| row[*x] == Some(true))).collect();
    let (left, right) = (cols[0] as f64, *cols.last().unwrap() as f64);
    assert!(((left + right) / 2.0 - w / 2.0).abs() < 3.0, "centred horizontally: columns {left}..{right} of {w}");
    // The first line starts with the stem of an upright "P": its leftmost inked column runs at
    // least 5 px down from the line's top.
    let first = rows[0]..rows.iter().zip(&rows[1..]).find(|(a, b)| **b != **a + 1).map_or(rows.len(), |(a, _)| *a + 1);
    let lead = (0..grid[0].len()).find(|x| grid[first.clone()].iter().any(|row| row[*x] == Some(true))).unwrap();
    let stem = grid[first.clone()].iter().filter(|row| row[lead] == Some(true) || row.get(lead + 1) == Some(&Some(true))).count();
    assert!(stem >= 5, "the first line starts with an upright P stem ({stem} px)");
    // A damaged picture still gets its plain grey placeholder.
    let grid = placeholder_pixels(b"\x89PNG\r\n\x1a\njunk".to_vec());
    assert!(grid.iter().flatten().any(|p| *p == Some(false)), "a damaged picture keeps its grey placeholder");
    assert!(!grid.iter().flatten().any(|p| *p == Some(true)), "with no size message");
}
