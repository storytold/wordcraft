//! Document grid (`w:docGrid`): line pitch and character pitch (#391). Assertions are relations
//! to the pitch, never font metrics (fonts differ between machines; CJK glyphs may be missing).

#[allow(unused_imports)]
use crate::*;
use wordcraft_doc::Pos;
use wordcraft_doc::props::LineSpacing;
use wordcraft_doc::section::{DocGrid, DocGridType};

fn lay(doc: &Document) -> DocLayout {
    layout(doc, &mut LayoutCache::new(), &LayoutOptions::default())
}

fn with_grid(text: &str, kind: DocGridType, char_space: i32) -> Document {
    let mut d = Document::from_text(text);
    for b in d.body.iter_mut() {
        if let Block::Para(p) = std::sync::Arc::make_mut(b) {
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
            p.props.line_spacing = Some(LineSpacing::Multiple(1.0));
        }
    }
    d.last_section.doc_grid = Some(DocGrid { kind, line_pitch: 18.0, char_space });
    d
}

/// (first-page lines, every line height) of a layout.
fn lines(l: &DocLayout) -> (usize, Vec<f32>) {
    let mut first = 0;
    let mut hs = Vec::new();
    for (pi, p) in l.pages.iter().enumerate() {
        for it in &p.items {
            if let Placed::Lines { para, l0, l1, .. } = it {
                if pi == 0 {
                    first += l1 - l0;
                }
                hs.extend(para.lines[*l0..*l1].iter().map(|line| line.height));
            }
        }
    }
    (first, hs)
}

#[test]
fn line_grid_snaps_line_heights_and_fixes_lines_per_page() {
    crate::test_fonts();
    let text = vec!["Grid line"; 80].join("\n");
    let d = with_grid(&text, DocGridType::Lines, 0);
    let (first, hs) = lines(&lay(&d));
    for h in &hs {
        let cells = h / 18.0;
        assert!((cells - cells.round()).abs() < 1e-3 && cells >= 1.0, "line height {h} is not a multiple of the pitch");
    }
    // Text at the default size fits one pitch: 648 pt of text height holds 36 lines.
    let h = hs[0];
    assert_eq!(first, (648.0 / h + 1e-3).floor() as usize, "heights {h}");
    // Turning the paragraphs' snapToGrid off leaves their natural line heights.
    let mut off = d.clone();
    for b in off.body.iter_mut() {
        if let Block::Para(p) = std::sync::Arc::make_mut(b) {
            p.props.snap_to_grid = Some(false);
        }
    }
    let plain = with_grid(&text, DocGridType::Default, 0);
    assert_eq!(lines(&lay(&off)).1[0], lines(&lay(&plain)).1[0]);
}

/// A grid whose pitch is a little under the default size, as a 28-characters-a-line Chinese
/// official document has (16 pt text on a 15.79 pt pitch): (document, default size, pitch).
fn tight_grid(text: &str) -> (Document, f32, f32) {
    let lines = wordcraft_doc::SectionProps { doc_grid: Some(DocGrid { kind: DocGridType::Lines, ..Default::default() }), ..Default::default() };
    let size = para::Grid::of(&Document::from_text(""), &lines).font_size;
    let d = with_grid(text, DocGridType::LinesAndChars, DocGrid::char_space_for(size - 0.2, size));
    let pitch = d.last_section.grid_char_pitch(size).unwrap();
    (d, size, pitch)
}

fn first_para(l: &DocLayout) -> std::sync::Arc<para::ParaLayout> {
    l.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap()
}

#[test]
fn east_asian_text_of_any_size_keeps_its_size_plus_the_grid_adjustment() {
    // A title at 1.375 times the default size (22 pt over a 16 pt grid) advances its own size
    // plus the pitch's difference from the default size, not whole cells, and smaller text too:
    // WPS gives 22 pt text 21.8 pt and 12 pt text 11.8 pt on a 15.8 pt grid for 16 pt.
    for scale in [1.375, 0.75] {
        let (mut d, size, pitch) = tight_grid("关于通知");
        if let Some(Block::Para(p)) = d.body.first_mut().map(std::sync::Arc::make_mut) {
            p.runs[0].props.size = Some(size * scale);
        }
        let g = first_para(&lay(&d));
        for c in &g.clusters {
            let want = size * scale + pitch - size;
            assert!((c.adv - want).abs() < 0.01, "advance {} for {} pt on pitch {pitch}", c.adv, size * scale);
        }
    }
    // Text at the default size keeps one cell, even on a pitch a little under that size.
    let (d, _, pitch) = tight_grid("关于通知");
    assert!(first_para(&lay(&d)).clusters.iter().all(|c| (c.adv - pitch).abs() < 0.01));
}

#[test]
fn snap_to_chars_keeps_every_character_in_whole_cells() {
    // `snapToChars` exists to keep characters in whole cells: East Asian text takes as many cells
    // as its size fills, Latin text as many as its advance fills, so in a mixed line every
    // character starts on a cell boundary whatever its size. On this pitch (under the default
    // size) WPS gives even a default-size ideograph two cells.
    // On a pitch over the default size it is one cell up to the pitch, so 1.375 and 2 times the
    // default size both take two.
    let (_, size, _) = tight_grid("");
    for (wide, scale) in [false, true].into_iter().flat_map(|w| [1.0, 1.375, 0.75, 2.0].map(|s| (w, s))) {
        let (mut d, _, mut pitch) = tight_grid("关于abc通知");
        if wide {
            d = with_grid("关于abc通知", DocGridType::LinesAndChars, DocGrid::char_space_for(size + 2.0, size));
            pitch = d.last_section.grid_char_pitch(size).unwrap();
        }
        d.last_section.doc_grid.as_mut().unwrap().kind = DocGridType::SnapToChars;
        if let Some(Block::Para(p)) = d.body.first_mut().map(std::sync::Arc::make_mut) {
            p.runs[0].props.size = Some(size * scale);
        }
        let g = first_para(&lay(&d));
        let line = &g.lines[0];
        let text = "关于abc通知";
        for (k, c) in g.clusters.iter().enumerate() {
            let cells = c.adv / pitch;
            assert!((cells - cells.round()).abs() < 0.001 && cells >= 0.999, "cluster {k} at {} pt: {cells} cells", size * scale);
            if text[c.start..].starts_with(|ch: char| para::is_east_asian(ch)) {
                let want = (size * scale / pitch - 0.01).ceil();
                assert!((cells - want).abs() < 0.001, "ideograph at {} pt takes {cells} cells, not {want}", size * scale);
            }
            let x = (line.xs[k] - line.xs[0]) / pitch;
            assert!((x - x.round()).abs() < 0.001, "cluster {k} starts {x} cells in");
        }
    }
}

#[test]
fn character_indents_count_grid_cells() {
    // `w:firstLineChars="200"` on a character grid is two cells, not two font sizes: on a pitch
    // under the font size the first line must not lose a character to the indent.
    let text = "中".repeat(400);
    let (mut d, size, pitch) = tight_grid(&text);
    if let Some(Block::Para(p)) = d.body.first_mut().map(std::sync::Arc::make_mut) {
        p.props.indent_first_chars = Some(2.0);
    }
    let g = first_para(&lay(&d));
    let (first, second) = (&g.lines[0], &g.lines[1]);
    assert!(((first.xs[0] - second.xs[0]) - 2.0 * pitch).abs() < 0.01, "indent {} for pitch {pitch}", first.xs[0] - second.xs[0]);
    let count = |l: &para::Line| l.c1 - l.c0;
    assert_eq!(count(first) + 2, count(second), "first line {} cells, full line {}", count(first), count(second));
    // Off the grid (`snapToGrid` off) the font size stays the unit.
    let mut off = d.clone();
    if let Some(Block::Para(p)) = off.body.first_mut().map(std::sync::Arc::make_mut) {
        p.props.snap_to_grid = Some(false);
    }
    let g = first_para(&lay(&off));
    let indent = g.lines[0].xs[0] - g.lines[1].xs[0];
    assert!((indent - 2.0 * size).abs() < 0.01, "indent {indent} for size {size}");
}

#[test]
fn character_indents_ignore_the_paragraph_mark_size_on_a_grid() {
    // A large paragraph mark still indents two cells, not two of its own size; left and right
    // indents count cells too.
    let text = "中".repeat(400);
    let (d, size, pitch) = tight_grid(&text);
    let with = |f: &dyn Fn(&mut wordcraft_doc::Paragraph)| {
        let mut d = d.clone();
        if let Some(Block::Para(p)) = d.body.first_mut().map(std::sync::Arc::make_mut) {
            f(p);
        }
        first_para(&lay(&d))
    };
    let g = with(&|p| {
        p.props.indent_first_chars = Some(2.0);
        p.mark.size = Some(size * 1.375);
    });
    let indent = g.lines[0].xs[0] - g.lines[1].xs[0];
    assert!((indent - 2.0 * pitch).abs() < 0.01, "indent {indent} for pitch {pitch}");
    let base = with(&|_| {});
    let count = |l: &para::Line| l.c1 - l.c0;
    let left = with(&|p| p.props.indent_left_chars = Some(2.0));
    assert!((left.lines[0].left - (base.lines[0].left + 2.0 * pitch)).abs() < 0.01, "left {}", left.lines[0].left);
    assert_eq!(count(&left.lines[0]) + 2, count(&base.lines[0]));
    let right = with(&|p| p.props.indent_right_chars = Some(2.0));
    assert!((right.lines[0].right - (base.lines[0].right - 2.0 * pitch)).abs() < 0.01, "right {}", right.lines[0].right);
    assert_eq!(count(&right.lines[0]) + 2, count(&base.lines[0]));
}

#[test]
fn grid_advance_is_the_size_plus_the_adjustment() {
    let grid = |pitch: f32| para::Grid { line: None, chars: Some(pitch), font_size: 16.0, snap_all: false };
    let near = |a: Option<f32>, b: f32| a.is_some_and(|a| (a - b).abs() < 1e-4);
    assert!(near(grid(15.8).advance(16.0), 15.8));
    assert!(near(grid(15.8).advance(22.0), 21.8));
    assert!(near(grid(15.8).advance(54.5), 54.3));
    assert!(near(grid(15.8).advance(12.0), 11.8));
    assert!(near(grid(18.0).advance(16.0), 18.0), "a wider pitch adds space");
    assert!(near(grid(15.8).advance(f32::NAN), 15.8), "an unreadable size takes the pitch");
    assert!(near(grid(2.0).advance(4.0), 0.0), "never negative");
    assert_eq!(para::Grid { line: None, chars: None, font_size: 16.0, snap_all: false }.advance(16.0), None);
}

#[test]
fn east_asian_hint_sets_ambiguous_punctuation_in_the_east_asian_font() {
    // Bundled faces stand in for a Latin and an East Asian font, so every machine agrees: with
    // `w:hint="eastAsia"` the curly quotes, the dash, Greek, Cyrillic and the hinted Latin-1 signs
    // take the East Asian font, the Latin letter keeps the run's font; without it everything stays
    // in the run's font.
    let face_of = |hint: Option<bool>, ch: char| {
        let text = "“x—α¡ж½”";
        let mut d = Document::from_text(text);
        if let Some(Block::Para(p)) = d.body.first_mut().map(std::sync::Arc::make_mut) {
            p.runs[0].props.font = Some("Source Serif 4".into());
            p.runs[0].props.font_ea = Some("Source Sans 3".into());
            p.runs[0].props.hint_ea = hint;
        }
        let g = first_para(&lay(&d));
        let k = g.clusters.iter().position(|c| text.get(c.start..).and_then(|t| t.chars().next()) == Some(ch)).unwrap();
        g.styles[g.clusters[k].style as usize].face.id()
    };
    let latin = face_of(Some(true), 'x');
    assert_ne!(face_of(Some(true), '“'), latin, "hinted quote in the Latin font");
    assert_ne!(face_of(Some(true), '—'), latin, "hinted dash in the Latin font");
    for c in ['α', '¡', 'ж', '½'] {
        assert_ne!(face_of(Some(true), c), latin, "hinted {c} in the Latin font");
        assert_eq!(face_of(None, c), latin, "unhinted {c} left the run's font");
    }
    assert_eq!(face_of(Some(true), '“'), face_of(Some(true), '”'));
    assert_eq!(face_of(None, '“'), face_of(None, 'x'), "unhinted quote left the run's font");
    assert_eq!(face_of(Some(false), '—'), face_of(Some(false), 'x'));
}

#[test]
fn east_asian_hint_puts_ambiguous_punctuation_on_the_character_grid() {
    // WPS on a 15.8 pt grid for 16 pt: hinted “ ” — … · advance 15.8 pt like the ideographs
    // beside them (unhinted, in the Latin font, they keep their own widths), and under
    // `snapToChars` they take as many cells as the ideographs.
    let text = "汉“汉”—…·";
    let lay_with = |hint: Option<bool>, snap_all: bool| {
        let (mut d, _, pitch) = tight_grid(text);
        if snap_all {
            d.last_section.doc_grid.as_mut().unwrap().kind = DocGridType::SnapToChars;
        }
        if let Some(Block::Para(p)) = d.body.first_mut().map(std::sync::Arc::make_mut) {
            p.runs[0].props.font = Some("Source Serif 4".into());
            p.runs[0].props.font_ea = Some("Source Sans 3".into());
            p.runs[0].props.hint_ea = hint;
        }
        let g = first_para(&lay(&d));
        let advs: Vec<(char, f32)> = g.clusters.iter().filter_map(|c| Some((text.get(c.start..)?.chars().next()?, c.adv / pitch))).collect();
        advs
    };
    for snap_all in [false, true] {
        let advs = lay_with(Some(true), snap_all);
        let han = advs[0].1;
        for (ch, cells) in &advs {
            assert!((cells - han).abs() < 0.001, "hinted {ch} takes {cells} cells, 汉 {han} (snapToChars {snap_all})");
        }
    }
    let unhinted = lay_with(None, false);
    let (han, quote) = (unhinted[0].1, unhinted[1].1);
    assert!((quote - han).abs() > 0.05, "unhinted “ took the grid advance: {quote} cells");
}

#[test]
fn east_asian_hint_ignores_a_missing_named_font_with_no_installed_substitute() {
    // A Khmer-named East Asian font has named substitutes (Khmer faces); where none is installed
    // it resolves to the generic fallback, and the hinted quotes stay in the run's font. Machines
    // with a Khmer-capable face have nothing to check.
    let name = "Khmer Wc Missing";
    let fallback = wordcraft_fonts::word::resolve(wordcraft_fonts::FALLBACK_FAMILY, false, false).face;
    if wordcraft_fonts::word::resolve(name, false, false).face != fallback {
        return;
    }
    let text = "“x”";
    let mut d = Document::from_text(text);
    if let Some(Block::Para(p)) = d.body.first_mut().map(std::sync::Arc::make_mut) {
        p.runs[0].props.font = Some("Source Serif 4".into());
        p.runs[0].props.font_ea = Some(name.into());
        p.runs[0].props.hint_ea = Some(true);
    }
    let g = first_para(&lay(&d));
    let faces: Vec<_> = g.clusters.iter().map(|c| g.styles[c.style as usize].face.id()).collect();
    assert!(faces.iter().all(|f| *f == faces[1]), "{faces:?}");
}

#[test]
fn character_grid_places_east_asian_text_on_the_pitch() {
    crate::test_fonts();
    let text = "日本語の文書abc";
    // The default font size plus 2.5 pt: a pitch unlike any font's advance.
    let lines = wordcraft_doc::SectionProps { doc_grid: Some(DocGrid { kind: DocGridType::Lines, ..Default::default() }), ..Default::default() };
    let size = para::Grid::of(&Document::from_text(""), &lines).font_size;
    let cs = DocGrid::char_space_for(size + 2.5, size);
    let d = with_grid(text, DocGridType::LinesAndChars, cs);
    let pitch = d.last_section.grid_char_pitch(size).unwrap();
    assert!((pitch - (size + 2.5)).abs() < 0.01);
    let l = lay(&d);
    let plain = lay(&with_grid(text, DocGridType::Lines, cs));
    let first =
        |l: &DocLayout| l.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap();
    let (g, p) = (first(&l), first(&plain));
    let line = &g.lines[0];
    let latin = text.find('a').unwrap();
    let last_asian = text[..latin].char_indices().last().unwrap().0;
    for (k, c) in g.clusters.iter().enumerate() {
        let x = line.xs[k] - line.xs[0];
        if c.start < latin {
            // Ideographs and kana sit on the pitch, one cell each; the last one before the Latin
            // text keeps the automatic space after it, as on a line grid (#6584).
            assert!((x - pitch * k as f32).abs() < 0.01, "cluster {k} at {x}, pitch {pitch}");
            let auto_space = if c.start == last_asian { size / 4.0 } else { 0.0 };
            assert!((c.adv - pitch - auto_space).abs() < 0.01, "cluster {k} advances {}", c.adv);
        } else {
            // Latin text keeps its own advances.
            assert!((c.adv - p.clusters[k].adv).abs() < 0.01, "latin cluster {k}");
        }
    }
}

#[test]
fn grid_advance_follows_character_scaling_and_spacing() {
    // `w:w` scales the size the grid adjustment is added to, and `w:spacing` comes on top: a red
    // header title at 90% must not take its full size per character and lose its last one.
    for (scale, spacing) in [(50.0, 0.0), (90.0, 0.0), (200.0, 0.0), (100.0, 2.0), (90.0, 2.0)] {
        let (mut d, size, pitch) = tight_grid("关于通知");
        if let Some(Block::Para(p)) = d.body.first_mut().map(std::sync::Arc::make_mut) {
            p.runs[0].props.scale = Some(scale);
            p.runs[0].props.spacing = Some(spacing);
        }
        let want = size * scale / 100.0 + pitch - size + spacing;
        for c in &first_para(&lay(&d)).clusters {
            assert!((c.adv - want).abs() < 0.01, "advance {} at {scale}% with {spacing} pt spacing, want {want}", c.adv);
        }
    }
}

#[test]
fn an_exact_character_grid_line_fits_all_its_cells_with_kerning() {
    crate::test_fonts();
    let text = "AVAVAVAVAVAVAVAVAVAV";
    let mut grid = with_grid(text, DocGridType::SnapToChars, 0);
    let styles = std::sync::Arc::make_mut(&mut grid.styles);
    styles.default_chr.font = Some("Inter".into());
    styles.default_chr.kern = Some(1.0);

    let set_width = |doc: &mut Document, width: f32| {
        let indent = doc.last_section.text_width() - width;
        doc.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.indent_right = Some(indent)).unwrap();
    };

    // In proportional text the fifth letter still needs its unkerned width at a line break.
    let mut plain = grid.clone();
    plain.last_section.doc_grid = None;
    let wide = lay(&plain);
    let para = wide.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para) } else { None }).unwrap();
    let paired: f32 = para.clusters[..5].iter().map(|c| c.adv).sum();
    let kern = para.clusters[4].kern;
    assert!(kern < -0.02, "the test font must kern the pair across the break");
    set_width(&mut plain, paired - kern / 2.0);
    assert_eq!(super::body_lines(&lay(&plain), text)[0], "AVAV");

    let size = para::Grid::of(&grid, &grid.last_section).font_size;
    grid.last_section.doc_grid.as_mut().unwrap().char_space = DocGrid::char_space_for(20.0, size);
    let pitch = grid.last_section.grid_char_pitch(size).unwrap();
    set_width(&mut grid, 5.0 * pitch);
    for kern in [0.0, 1.0] {
        std::sync::Arc::make_mut(&mut grid.styles).default_chr.kern = Some(kern);
        let got = super::body_lines(&lay(&grid), text);
        assert_eq!(got[0], "AVAVA", "kerning threshold {kern}: {got:?}");
    }
}
