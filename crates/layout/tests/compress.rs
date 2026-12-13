//! Punctuation compression (`w:characterSpacingControl`) as WPS lays it out: a line that would
//! overflow squeezes its full-width marks, each the same share, from a pool: half an em in
//! compatibility mode 14 and older (k / (k + n/32) em for k marks on an n-em justified line in mode 15,
//! nothing on other mode-15 lines), plus an em (mode 15: half an em) for each mark in the line's
//! last unit; a closing mark ending a line needs no room for its blank half, which comes out of
//! the pool (not on unjustified mode-15 lines); a line that fits is left alone. Assertions compare
//! layouts with compression on and off and are relative to the font size, never font metrics.
//!
//! Its own test binary: the bundled fonts the layout tests are pinned to have no CJK face, so
//! this one adds [`cjk_test_font`], whose ideographs and full-width marks advance one em, the
//! fallback for the text's CJK characters.

use std::sync::Arc;
use wordcraft_doc::props::Align;
use wordcraft_doc::section::{DocGrid, DocGridType};
use wordcraft_doc::{Block, CharSpacing, Document};
use wordcraft_layout::para::ParaLayout;
use wordcraft_layout::{DocLayout, LayoutCache, LayoutOptions, Placed, layout};

const SIZE: f32 = 16.0;

fn lay(doc: &Document) -> DocLayout {
    static FONTS: std::sync::Once = std::sync::Once::new();
    FONTS.call_once(|| {
        assert!(wordcraft_fonts::FontDb::init_test_fonts(), "fonts were looked up before the test fonts were set");
        wordcraft_fonts::FontDb::global().add_font(cjk_test_font());
    });
    layout(doc, &mut LayoutCache::new(), &LayoutOptions::default())
}

/// A minimal TrueType font built here, so no font file joins the repository: family `Wc CJK
/// Test`, whose glyph for each of `CHARS` (ideographs and full-width marks) is blank and advances
/// one em. Layout reads only advances and metrics; the text's CJK characters fall back to it.
fn cjk_test_font() -> Vec<u8> {
    const CHARS: &str = "中国汉字书他你再好瑞甲见说关于通知文本日语一下作保减双工平序有理确稳行，。、；：！？）》」』】〕〉（《「『【〔〈";
    let be16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_be_bytes());
    let be32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_be_bytes());
    let mut head = Vec::new();
    for x in [0x0001_0000u32, 0x0001_0000, 0, 0x5F0F_3CF5] {
        be32(&mut head, x);
    }
    for x in [0x000Bu16, 1000] {
        be16(&mut head, x); // flags, unitsPerEm
    }
    head.extend_from_slice(&[0; 16]); // created, modified
    for x in [0u16, (-120i16) as u16, 1000, 880, 0, 8, 2, 0, 0] {
        be16(&mut head, x); // bbox, macStyle, lowestRecPPEM, direction, loca short, glyf format
    }
    let mut hhea = Vec::new();
    be32(&mut hhea, 0x0001_0000);
    for x in [880u16, (-120i16) as u16, 0, 1000, 0, 0, 1000, 1, 0, 0, 0, 0, 0, 0, 0, 2] {
        be16(&mut hhea, x); // ascender … caretOffset, reserved, metricDataFormat, numberOfHMetrics
    }
    let mut maxp = Vec::new();
    be32(&mut maxp, 0x0001_0000);
    be16(&mut maxp, 2);
    maxp.extend_from_slice(&[0; 26]);
    let mut hmtx = Vec::new();
    for x in [500u16, 0, 1000, 0] {
        be16(&mut hmtx, x);
    }
    let loca = vec![0u8; 6]; // both glyphs blank
    let mut chars: Vec<u32> = CHARS.chars().map(u32::from).collect();
    chars.sort_unstable();
    chars.dedup();
    let mut cmap = Vec::new();
    for x in [0u16, 1, 3, 10] {
        be16(&mut cmap, x); // version, one table: Windows, UCS-4
    }
    be32(&mut cmap, 12);
    let groups = u32::try_from(chars.len()).unwrap_or(0);
    for x in [12u32 << 16, 16 + 12 * groups, 0, groups] {
        be32(&mut cmap, x); // format 12, length, language, groups
    }
    for c in &chars {
        for x in [*c, *c, 1] {
            be32(&mut cmap, x);
        }
    }
    let names = [(1u16, "Wc CJK Test"), (2, "Regular"), (4, "Wc CJK Test Regular"), (6, "WcCJKTest-Regular")];
    let mut strings = Vec::new();
    let mut name = Vec::new();
    for x in [0u16, names.len() as u16, 6 + 12 * names.len() as u16] {
        be16(&mut name, x);
    }
    for (id, text) in names {
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for x in [3u16, 1, 0x409, id, utf16.len() as u16, strings.len() as u16] {
            be16(&mut name, x);
        }
        strings.extend(utf16);
    }
    name.extend(strings);
    let mut os2 = Vec::new();
    for x in [4u16, 1000, 400, 5, 0] {
        be16(&mut os2, x); // version, xAvgCharWidth, weight, width, fsType
    }
    os2.extend_from_slice(&[0; 20]); // sub/superscript, strikeout
    be16(&mut os2, 0); // sFamilyClass
    os2.extend_from_slice(&[0; 10 + 16 + 4]); // panose, unicode ranges, vendor
    for x in [0x40u16, 0x4E00, 0xFF1F, 880, (-120i16) as u16, 0, 880, 120] {
        be16(&mut os2, x); // fsSelection, first/last char, typo metrics, win metrics
    }
    be32(&mut os2, 1 << 18); // code page ranges: Chinese (PRC)
    be32(&mut os2, 0);
    for x in [500u16, 700, 0, 0x20, 0] {
        be16(&mut os2, x); // xHeight, capHeight, defaultChar, breakChar, maxContext
    }
    let mut post = Vec::new();
    be32(&mut post, 0x0003_0000);
    post.extend_from_slice(&[0; 28]);
    let tables: [(&[u8; 4], Vec<u8>); 10] = [
        (b"OS/2", os2),
        (b"cmap", cmap),
        (b"glyf", Vec::new()),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
        (b"name", name),
        (b"post", post),
    ];
    let mut out = Vec::new();
    be32(&mut out, 0x0001_0000);
    for x in [tables.len() as u16, 128, 3, 32] {
        be16(&mut out, x); // numTables, searchRange, entrySelector, rangeShift
    }
    let mut offset = 12 + 16 * tables.len();
    let mut body = Vec::new();
    for (tag, data) in &tables {
        out.extend_from_slice(*tag);
        be32(&mut out, 0); // checksum: not checked
        be32(&mut out, offset as u32);
        be32(&mut out, data.len() as u32);
        body.extend_from_slice(data);
        let pad = (4 - data.len() % 4) % 4;
        body.extend(std::iter::repeat_n(0, pad));
        offset += data.len() + pad;
    }
    out.extend(body);
    out
}

fn first_para(l: &DocLayout) -> Arc<ParaLayout> {
    l.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap()
}

/// `text` at 16 pt on a line `width_em` ems wide (by a right indent), with `mode`.
fn doc(text: &str, mode: CharSpacing, width_em: Option<f32>) -> Document {
    let mut d = Document::from_text(text);
    d.settings.char_spacing = mode;
    d.settings.compat_mode = Some(14);
    let probe = first_para(&lay(&Document::from_text("x")));
    let full = probe.lines[0].right - probe.lines[0].left;
    if let Some(Block::Para(p)) = d.body.first_mut().map(Arc::make_mut) {
        p.props.align = Some(Align::Left);
        p.props.indent_left = Some(0.0);
        if let Some(w) = width_em {
            p.props.indent_right = Some(full - w * SIZE);
        }
        for r in &mut p.runs {
            r.props.size = Some(SIZE);
        }
    }
    d
}

/// The test font draws `，` full-width, so compression has something to work on.
#[test]
fn marks_are_full_width() {
    let g = first_para(&lay(&doc("中，中", CharSpacing::DoNotCompress, None)));
    assert!(g.clusters.iter().all(|c| (c.adv - SIZE).abs() < 0.01), "{:?}", g.clusters.iter().map(|c| c.adv).collect::<Vec<_>>());
}

fn first_line_chars(text: &str, mode: CharSpacing, width_em: f32) -> (usize, Arc<ParaLayout>) {
    let g = first_para(&lay(&doc(text, mode, Some(width_em))));
    (g.lines[0].c1 - g.lines[0].c0, g)
}

#[test]
fn a_line_that_fits_is_left_alone() {
    // Adjacent marks (。” ”（ ）、 、《 《“) keep their advances: WPS never closes up pairs.
    let text = "他说：“你好。”（再见）、《“书”》";
    let xs = |mode| first_para(&lay(&doc(text, mode, None))).lines[0].xs.clone();
    assert_eq!(xs(CharSpacing::CompressPunctuation), xs(CharSpacing::DoNotCompress));
    assert_eq!(xs(CharSpacing::CompressPunctuationAndJapaneseKana), xs(CharSpacing::DoNotCompress));
}

#[test]
fn an_overflowing_line_squeezes_its_marks_by_half_an_em_in_all() {
    // Ten 中， pairs are 20 em. At 19 em the last ，'s blank half is free (19.5 em) and the other
    // nine marks give up the other half em; without compression the line holds nine pairs.
    let text = "中，".repeat(14);
    let (on, g) = first_line_chars(&text, CharSpacing::CompressPunctuation, 19.0);
    let (off, _) = first_line_chars(&text, CharSpacing::DoNotCompress, 19.0);
    assert_eq!((on, off), (20, 18));
    let line = &g.lines[0];
    // The squeezed line ends at the margin (its last mark's blank half hanging past it).
    let end = line.xs.last().copied().unwrap_or_default();
    assert!((end - SIZE / 2.0 - line.right).abs() < 0.05, "line ends at {end}, right {}", line.right);
    // Each of the nine gave up the same.
    for k in (1..18).step_by(2) {
        let adv = line.xs[k + 1] - line.xs[k];
        assert!((adv - (SIZE - SIZE / 18.0)).abs() < 0.05, "mark {k} advances {adv}");
    }
}

#[test]
fn a_line_gives_up_half_an_em_however_many_marks_it_has() {
    // Ten pairs ending in a ，: its blank half is free and, as the line ends in a closing mark, the
    // other nine may give up a whole em (WPS: 18.5 em fits, 18.45 em doesn't).
    let (on, _) = first_line_chars(&"中，".repeat(14), CharSpacing::CompressPunctuation, 18.5);
    assert_eq!(on, 20);
    let (on, _) = first_line_chars(&"中，".repeat(14), CharSpacing::CompressPunctuation, 18.4);
    assert_eq!(on, 18);
    // Twenty units ending in an ideograph, with one or five commas: 19.5 em fits, 19.4 doesn't
    // (one comma gives up its whole blank half, five a tenth of an em each).
    for k in [1usize, 5] {
        let mut units = vec!['中'; 20];
        for j in 0..k {
            units[1 + j * (18 / k)] = '，';
        }
        let text: String = units.into_iter().chain("国国国国".chars()).collect();
        assert_eq!(first_line_chars(&text, CharSpacing::CompressPunctuation, 19.5).0, 20, "{k} commas at 19.5 em");
        assert_eq!(first_line_chars(&text, CharSpacing::CompressPunctuation, 19.4).0, 19, "{k} commas at 19.4 em");
    }
}

#[test]
fn closing_marks_meeting_opening_marks_squeeze_more() {
    // Four places where a closing mark meets an opening one: 1.5 em in all (WPS: 18.5 em fits);
    // one such place: the usual half em. (「」, not “”, which a test document sets in its Latin font.)
    let four = "甲中：「中中中」（中中中、《中中中》「中国国国";
    assert_eq!(first_line_chars(four, CharSpacing::CompressPunctuation, 18.5).0, 20);
    // (At 18.4 em the line breaks before 「中: an opening mark never ends a line.)
    assert_eq!(first_line_chars(four, CharSpacing::CompressPunctuation, 18.4).0, 18);
    let one = "甲中中中中中中中」（中中中中中中中中中中国国国";
    assert_eq!(first_line_chars(one, CharSpacing::CompressPunctuation, 19.5).0, 20);
    assert_eq!(first_line_chars(one, CharSpacing::CompressPunctuation, 19.4).0, 19);
}

#[test]
fn compatibility_mode_15_squeezes_justified_lines_only() {
    let twenty = |k: usize| {
        let mut units = vec!['中'; 20];
        for j in 0..k {
            units[1 + j * (18 / k)] = '，';
        }
        units.into_iter().chain("国国国国".chars()).collect::<String>()
    };
    let chars = |text: &str, align: Align, width: f32| {
        let mut d = doc(text, CharSpacing::CompressPunctuation, Some(width));
        d.settings.compat_mode = Some(15);
        if let Some(Block::Para(p)) = d.body.first_mut().map(Arc::make_mut) {
            p.props.align = Some(align);
        }
        let g = first_para(&lay(&d));
        g.lines[0].c1 - g.lines[0].c0
    };
    // Left-aligned: no squeeze and no free blank half at the line end.
    assert_eq!(chars(&twenty(1), Align::Left, 19.9), 19);
    assert_eq!(chars(&format!("{}，国国国", "中".repeat(19)), Align::Left, 19.6), 18);
    // Justified, 20 units: about 1 − 1/(2k) em in all (WPS: 19.50 em for one comma, 19.25 for two, 19.15 for five).
    for (k, fits, breaks) in [(1, 19.5, 19.45), (2, 19.25, 19.2), (5, 19.15, 19.05)] {
        assert_eq!(chars(&twenty(k), Align::Justify, fits), 20, "{k} commas at {fits} em");
        assert_eq!(chars(&twenty(k), Align::Justify, breaks), 19, "{k} commas at {breaks} em");
    }
    assert_eq!(chars(&format!("{}，国国国", "中".repeat(19)), Align::Justify, 19.6), 20);
    // A longer line squeezes less: k / (k + n/32) em for a line n em long before its last unit
    // (WPS, 12 pt: two commas on 26 units give up 0.725 em, on 46 units 0.5875).
    let twenty_six = {
        let mut units = vec!['中'; 26];
        units[1] = '，';
        units[13] = '，';
        units.into_iter().chain("国国国国".chars()).collect::<String>()
    };
    assert_eq!(chars(&twenty_six, Align::Justify, 25.3), 26);
    assert_eq!(chars(&twenty_six, Align::Justify, 25.27), 25, "0.73 em is more than a 26-unit line squeezes");
}

#[test]
fn a_closing_mark_ending_a_line_needs_no_room_for_its_blank_half() {
    // Nineteen ideographs and a mark are 20 em; at 19.6 em the mark fits when its blank half is
    // free. Not for a closing quote (WPS), and not without compression: kinsoku then takes the
    // last ideograph down with the mark.
    let text = |m: char| format!("{}{m}中中中中", "中".repeat(19));
    for m in ['。', '，', '）', '」', '！'] {
        assert_eq!(first_line_chars(&text(m), CharSpacing::CompressPunctuation, 19.6).0, 20, "{m}");
        assert_eq!(first_line_chars(&text(m), CharSpacing::DoNotCompress, 19.6).0, 18, "{m}");
    }
    // A full-width closing quote ending the line: no free blank half and no squeeze, so it goes
    // down with the ideograph before it.
    let d = doc(&text('”'), CharSpacing::CompressPunctuation, Some(19.6));
    let g = first_para(&lay(&d));
    // (Only where the quote is drawn full-width, as with `w:hint="eastAsia"` (#5005); else it is
    // a narrow Latin quote that fits.)
    if g.clusters.get(19).is_some_and(|c| c.adv >= 0.9 * SIZE) {
        assert_eq!(g.lines[0].c1 - g.lines[0].c0, 18);
    }
}

#[test]
fn proportional_marks_and_other_characters_are_not_compressible() {
    // A Latin “ (proportional, in the run's Latin font), ideographs, ？ and ——.
    let text = "A“书”？——中";
    let g = first_para(&lay(&doc(text, CharSpacing::CompressPunctuation, None)));
    for s in &g.squeeze {
        let ch = g.clusters.get(s.k).and_then(|c| text.get(c.start..)).and_then(|t| t.chars().next());
        assert!(matches!(ch, Some('“' | '”')), "{ch:?} is compressible");
        assert!(g.clusters.get(s.k).is_some_and(|c| c.adv >= 0.9 * SIZE), "a proportional mark is compressible");
    }
    let off = first_para(&lay(&doc("他说：“你好。”", CharSpacing::DoNotCompress, None)));
    assert!(off.squeeze.is_empty());
}

#[test]
fn changing_the_setting_relays_out_cached_paragraphs() {
    let mut d = doc(&"中，".repeat(14), CharSpacing::DoNotCompress, Some(19.0));
    let mut cache = LayoutCache::new();
    let opts = LayoutOptions::default();
    let lines = |l: &DocLayout| first_para(l).lines.iter().map(|l| (l.c0, l.c1)).collect::<Vec<_>>();
    let before = lines(&layout(&d, &mut cache, &opts));
    d.settings.char_spacing = CharSpacing::CompressPunctuation;
    assert_eq!(lines(&layout(&d, &mut cache, &opts)), lines(&lay(&d)), "a reused cache lays out like a fresh one");
    d.settings.char_spacing = CharSpacing::DoNotCompress;
    assert_eq!(lines(&layout(&d, &mut cache, &opts)), before);
}

#[test]
fn compression_applies_on_a_character_grid() {
    // At the default size a mark fills its cell, so it stays full-width and compressible.
    let text = "“你好。”（再见）";
    let mut d = Document::from_text(text);
    d.settings.char_spacing = CharSpacing::CompressPunctuation;
    d.settings.compat_mode = Some(14);
    d.last_section.doc_grid = Some(DocGrid { kind: DocGridType::LinesAndChars, line_pitch: 15.6, char_space: 0 });
    let g = first_para(&lay(&d));
    let size = g.clusters.get(3).and_then(|c| g.styles.get(c.style as usize)).map_or(0.0, |s| s.size);
    if g.clusters.get(3).is_some_and(|c| c.adv >= 0.9 * size) {
        assert!(g.squeeze.iter().any(|s| s.k == 3), "。 on a grid is compressible: {:?}", g.squeeze);
    }
}

#[test]
fn marks_in_the_last_unit_enlarge_the_lines_squeeze() {
    // WPS: three commas and a last unit 《瑞 (an opening mark can't end a line) squeeze 1.5 em in
    // all, 18.5 em for 20 units; the same marks with 《 in mid-line only half an em; 《瑞 alone,
    // just the 《's own blank half.
    let end = "甲中，中中中，中中中中，中中中中中中《瑞国国国";
    assert_eq!(first_line_chars(end, CharSpacing::CompressPunctuation, 18.5).0, 20);
    assert_eq!(first_line_chars(end, CharSpacing::CompressPunctuation, 18.4).0, 18);
    let mid = "甲中，中中中，中中中中《中中中中，中中中瑞国国国";
    assert_eq!(first_line_chars(mid, CharSpacing::CompressPunctuation, 20.5).0, 21);
    assert_eq!(first_line_chars(mid, CharSpacing::CompressPunctuation, 20.4).0, 20);
    let alone = format!("{}《瑞国国国", "中".repeat(18));
    assert_eq!(first_line_chars(&alone, CharSpacing::CompressPunctuation, 19.5).0, 20);
    assert_eq!(first_line_chars(&alone, CharSpacing::CompressPunctuation, 19.4).0, 18);
}

#[test]
fn automatic_spaces_beside_digits_share_the_pool_giving_up_half_themselves() {
    // WPS (mode 14): the quarter-em automatic space on each side of a digit run gives up at most
    // half itself on an overflowing line, in the line's pool with the marks: one run (two spaces)
    // squeezes a quarter em, two runs (four) the pool's half em.
    for (text, squeeze) in [("甲中中中中12中中中中中中中中中中中中中瑞国国国", 0.25), ("甲中中中12中中中中中中34中中中中中中中瑞国国国", 0.5)]
    {
        let n = text.chars().count() - 3;
        let g = first_para(&lay(&doc(text, CharSpacing::CompressPunctuation, None)));
        if g.auto_space.is_empty() {
            return;
        }
        // Where the first 国 starts with no squeeze: the case's natural width.
        let natural = (g.lines[0].xs[n] - g.lines[0].xs[0]) / SIZE;
        assert_eq!(first_line_chars(text, CharSpacing::CompressPunctuation, natural - squeeze + 0.01).0, n, "{text}");
        assert!(first_line_chars(text, CharSpacing::CompressPunctuation, natural - squeeze - 0.05).0 < n, "{text}");
        assert!(first_line_chars(text, CharSpacing::DoNotCompress, natural - 0.05).0 < n, "{text}");
    }
}

#[test]
fn a_last_unit_wider_than_an_em_enlarges_the_pool() {
    // WPS (mode 14): two commas and a line ending in the digits 120 (in 仿宋 a last unit 1.5 em
    // wide) squeeze a whole em: half an em plus what the unit is wider than an em; with the digits
    // mid-line and an ideograph ending the line, half an em. Measured here from the digits' own
    // width, which depends on the machine's fonts.
    let end = "甲中中中，中中中中中中中中，中中中中中中中120国国国";
    let mid = "甲中中中，中中中中120中中中中，中中中中中中瑞国国国";
    for text in [end, mid] {
        let n = text.chars().count() - 3;
        let g = first_para(&lay(&doc(text, CharSpacing::CompressPunctuation, None)));
        let space = |k: usize| g.auto_space.iter().find(|a| a.0 == k).map_or(0.0, |a| a.1);
        // The case's natural width: where the first 国 starts, less the automatic space before it.
        let natural = (g.lines[0].xs[n] - g.lines[0].xs[0] - space(n - 1)) / SIZE;
        // The room: the two commas' blank halves and half the automatic space before the digits.
        let room = 1.0 + space(text.chars().position(|c| c == '1').unwrap() - 1) / 2.0 / SIZE;
        let squeeze = if text == end {
            let digits: f32 = g.clusters[n - 3..n].iter().map(|c| c.adv).sum::<f32>() - space(n - 1);
            (0.5 + (digits / SIZE - 1.0).max(0.0)).min(room)
        } else {
            0.5
        };
        assert_eq!(first_line_chars(text, CharSpacing::CompressPunctuation, natural - squeeze + 0.01).0, n, "{text}: {squeeze}");
        assert!(first_line_chars(text, CharSpacing::CompressPunctuation, natural - squeeze - 0.05).0 < n, "{text}: {squeeze}");
        if text == end {
            assert!(squeeze > 0.9, "the end case squeezes about an em: {squeeze}");
        }
    }
}

#[test]
fn a_line_with_a_tab_squeezes_the_marks_after_it() {
    // WPS breaks a line led by a tab where it breaks the same text after a first-line indent to
    // the tab's place (modes 14 and 15, overflow swept 0-12 pt), so the marks after the tab give
    // up room and the line ends at the margin.
    let after = "中，".repeat(14);
    let probe = first_para(&lay(&doc(&format!("\t{after}"), CharSpacing::CompressPunctuation, None)));
    let tab_w = probe.lines[0].xs[1] - probe.lines[0].xs[0];
    let width = 19.0 + tab_w / SIZE;
    let (tabbed, g) = first_line_chars(&format!("\t{after}"), CharSpacing::CompressPunctuation, width);
    let mut d = doc(&after, CharSpacing::CompressPunctuation, Some(width));
    if let Some(Block::Para(p)) = d.body.first_mut().map(Arc::make_mut) {
        p.props.indent_first = Some(tab_w);
    }
    let indented = first_para(&lay(&d));
    assert_eq!((tabbed, indented.lines[0].c1 - indented.lines[0].c0), (21, 20));
    let line = &g.lines[0];
    let end = line.xs.last().copied().unwrap_or_default();
    assert!((end - SIZE / 2.0 - line.right).abs() < 0.05, "line ends at {end}, right {}", line.right);
    // Marks before the tab can't make room: it reaches its stop all the same. Twenty ideographs
    // after it don't fit 19.7 em, however many commas come before.
    let text = format!("，，，，\t{}", "中".repeat(24));
    let probe = first_para(&lay(&doc(&text, CharSpacing::CompressPunctuation, None)));
    let start = probe.lines[0].xs[5] - probe.lines[0].left;
    let (n, _) = first_line_chars(&text, CharSpacing::CompressPunctuation, start / SIZE + 19.7);
    assert_eq!(n, 5 + 19);
}
