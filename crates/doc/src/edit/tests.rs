use super::*;
use crate::{StoryRef, Table};

fn doc(lines: &[&str]) -> Document {
    Document::from_text(&lines.join("\n"))
}

/// #12082: the initial caret and the end of a story only need its outermost
/// paragraphs, even when those are inside tables with empty cells.
#[test]
fn story_edges_skip_the_middle_of_a_long_document() {
    let story = StoryRef::Body;
    let mut d = doc(&["middle"]);
    let mut table = Table::new(1, 3, 300.0);
    table.rows[0].cells[0].blocks.clear();
    table.rows[0].cells[2].blocks.clear();
    let mut inner = Table::new(1, 2, 100.0);
    inner.rows[0].cells[1].blocks = vec![crate::para_block(crate::Paragraph::with_text("Last", Default::default()))];
    table.rows[0].cells[1].blocks = vec![Arc::new(Block::Table(inner))];
    let edge = Arc::new(Block::Table(table));
    d.body.insert(0, edge.clone());
    d.body.push(edge);
    let measure = |d: &Document| {
        let paths = d.para_paths(story);
        let last = paths.last().unwrap();
        let len = d.para(story, last).unwrap().len();
        crate::work::count(|| {
            assert_eq!(d.start_of(story), Pos::new(story, paths[0].clone(), 0));
            assert_eq!(d.end_of(story), Pos::new(story, last.clone(), len));
        })
    };
    let small = measure(&d);
    let middle = d.body[1].clone();
    d.body.splice(1..2, vec![middle; 4096]);
    let large = measure(&d);
    assert_eq!(large, small, "unrelated paragraphs should add no work");

    d.body.clear();
    assert_eq!(d.start_of(story), Pos::body(0, 0));
    assert_eq!(d.end_of(story), d.start_of(story));
}

/// Paths between two positions are those of all the story's paragraphs between them.
#[test]
fn paths_between_matches_every_path_filtered() {
    let mut d = doc(&["a", "b", "c", "d", "e"]);
    let mut inner = Table::new(2, 2, 100.0);
    inner.rows[1].cells[0].blocks.push(crate::para_block(crate::Paragraph::new()));
    let mut t = Table::new(3, 2, 200.0);
    t.rows[1].cells[1].blocks.insert(0, Arc::new(Block::Table(inner)));
    d.insert_block(StoryRef::Body, &Path::top(2), Block::Table(t)).unwrap();
    d.insert_block(StoryRef::Body, &Path::top(4), Block::Table(Table::new(1, 3, 200.0))).unwrap();
    let all = d.para_paths(StoryRef::Body);
    for a in &all {
        for b in &all {
            let (pa, pb) = (Pos { story: StoryRef::Body, path: a.clone(), off: 0 }, Pos { story: StoryRef::Body, path: b.clone(), off: 0 });
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let want: Vec<Path> = all.iter().filter(|p| *p >= lo && *p <= hi).cloned().collect();
            assert_eq!(d.paths_between(&pa, &pb), want, "{a:?} {b:?}");
        }
    }
}

#[test]
fn split_and_join() {
    let mut d = doc(&["Hello world"]);
    let p = d.split_paragraph(&Pos::body(0, 5)).unwrap();
    assert_eq!(p, Pos::body(1, 0));
    assert_eq!(d.plain_text(StoryRef::Body), "Hello\n world");
    let at = d.delete_range(&Pos::body(0, 5), &Pos::body(1, 0)).unwrap();
    assert_eq!(at, Pos::body(0, 5));
    assert_eq!(d.plain_text(StoryRef::Body), "Hello world");
}

/// Pictures inside groups nested past the box depth limit are copied and remapped like any other:
/// pasted into a document that uses their key for other bytes, or for none, each shows its own.
#[test]
fn copy_paste_keeps_pictures_in_deeply_nested_groups() {
    let image = serde_json::json!({"type": "image", "media": "image1.png", "w": 10.0, "h": 10.0});
    let mut obj: InlineObject = serde_json::from_value(image).unwrap();
    for _ in 0..MAX_BOX_DEPTH + 4 {
        let children = vec![crate::para::GroupChild { x: 0.0, y: 0.0, obj }];
        obj = InlineObject::Group { w: 10.0, h: 10.0, ch_w: 10.0, ch_h: 10.0, float: Default::default(), children, canvas: None };
    }
    let mut src = doc(&[""]);
    src.media.insert("image1.png".into(), Arc::new(vec![2; 3]));
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().insert_object(0, obj, &CharProps::default()).unwrap();
    let frag = src.copy_range(&Pos::body(0, 0), &Pos::body(0, src.para(StoryRef::Body, &Path::top(0)).unwrap().len()));
    for taken in [true, false] {
        let mut d = doc(&[""]);
        if taken {
            d.media.insert("image1.png".into(), Arc::new(vec![1; 3]));
        }
        d.insert_fragment(&Pos::body(0, 0), &frag).unwrap();
        let mut o = &d.para(StoryRef::Body, &Path::top(0)).unwrap().objects[0];
        while let InlineObject::Group { children, .. } = o {
            o = &children[0].obj;
        }
        let InlineObject::Image { media, .. } = o else { panic!("the picture came through") };
        assert_eq!(d.media.get(media), src.media.get("image1.png"), "destination key taken: {taken}");
    }
}

#[test]
fn delete_range_with_bad_end_leaves_document_unchanged() {
    let mut d = doc(&["one", "two", "three"]);
    let before = d.plain_text(StoryRef::Body);
    // Missing paragraph as the second end.
    assert!(d.delete_range(&Pos::body(0, 1), &Pos::body(9, 0)).is_err());
    assert_eq!(d.plain_text(StoryRef::Body), before);
    // Offset past the end of the second paragraph.
    assert!(d.delete_range(&Pos::body(0, 1), &Pos::body(1, 99)).is_err());
    assert_eq!(d.plain_text(StoryRef::Body), before);
    // Offset inside a multi-byte character.
    let mut d = doc(&["abc", "\u{e9}x"]);
    assert!(d.delete_range(&Pos::body(0, 1), &Pos::body(1, 1)).is_err());
    assert_eq!(d.plain_text(StoryRef::Body), "abc\n\u{e9}x");
    // Range entering a table with a bad offset at its start: the cell text stays.
    let mut d = doc(&["before", "after"]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(2, 1, 200.0))).unwrap();
    d.insert_text(&Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 }, "x", &CharProps::default()).unwrap();
    let before = d.plain_text(StoryRef::Body);
    let cell = Pos { story: StoryRef::Body, path: Path(vec![1, 1, 0, 0]), off: 0 };
    assert!(d.delete_range(&Pos::body(0, 99), &cell).is_err());
    assert_eq!(d.plain_text(StoryRef::Body), before);
}

#[test]
fn delete_multi() {
    let mut d = doc(&["one", "two", "three"]);
    d.delete_range(&Pos::body(2, 2), &Pos::body(0, 1)).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "oree");
    assert_eq!(d.body.len(), 1);
}

/// #2127: a range over two section breaks joins three sections into the last; the headers
/// and footers it showed by linking to earlier ones stay, each from the nearest section that
/// named it, as they resolved before the delete.
#[test]
fn delete_over_two_section_breaks_keeps_the_linked_headers() {
    let mut d = doc(&["A", "B", "C"]);
    let set = |default| crate::section::HeaderSet { default: Some(default), ..Default::default() };
    let s1 = crate::section::SectionProps { headers: set(1), footers: set(5), ..Default::default() };
    let s2 = crate::section::SectionProps { headers: set(2), ..Default::default() };
    let s3 = crate::section::SectionProps { margin_left: 99.0, ..Default::default() };
    for (i, s) in [(0, s1), (1, s2), (2, s3.clone())] {
        if let Some(Block::Para(p)) = d.body.get_mut(i).map(Arc::make_mut) {
            p.section = Some(Box::new(s));
        }
    }
    assert_eq!(d.sections().len(), 4);
    d.delete_range(&Pos::body(0, 1), &Pos::body(2, 0)).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "AC");
    let sections = d.sections();
    assert_eq!(sections.len(), 2);
    assert_eq!(*sections[0].1, crate::section::SectionProps { headers: set(2), footers: set(5), ..s3 });
}

/// A document with one section per line, the last one being `last_section`.
fn sectioned(lines: &[&str]) -> Document {
    let mut d = doc(lines);
    for i in 0..lines.len() - 1 {
        if let Some(Block::Para(p)) = d.body.get_mut(i).map(Arc::make_mut) {
            p.section = Some(Box::default());
        }
    }
    d
}

/// Turns on section `block`'s `title_page` as Compare does, keeping the value it had.
fn compare_turns_title_page_on(d: &mut Document, block: usize) {
    let sec = d.section_mut(block);
    sec.compare_title_page.0 = Some(sec.title_page);
    sec.title_page = true;
}

/// #5837: the values from before Compare come back, once.
#[test]
fn restore_compare_hf_puts_the_flags_back_and_consumes_the_record() {
    let mut d = sectioned(&["A", "B"]);
    compare_turns_title_page_on(&mut d, 0);
    compare_turns_title_page_on(&mut d, 1);
    d.settings.even_odd_headers = true;
    d.compare_hf = Some(crate::CompareHfFlags { even_odd: Some(false), ..Default::default() });
    d.restore_compare_hf();
    assert!(d.sections().iter().all(|(_, s)| !s.title_page));
    assert!(!d.settings.even_odd_headers);
    assert!(d.compare_hf.is_none() && !d.has_live_compare_title_page());
}

/// #5837: however a section break goes, the record follows the section that owns the value.
#[test]
fn removing_section_breaks_keeps_the_compare_record_on_its_section() {
    let removals: [fn(&mut Document, usize); 3] = [
        |d, i| assert!(d.remove_section_break(i)),
        |d, i| drop(d.remove_block(StoryRef::Body, &Path::top(i)).unwrap()),
        |d, i| drop(d.delete_range(&Pos::body(i, 0), &Pos::body(i + 1, 0)).unwrap()),
    ];
    for remove in removals {
        let mut d = sectioned(&["A", "B", "C"]);
        compare_turns_title_page_on(&mut d, 1);
        d.compare_hf = Some(crate::CompareHfFlags { title_page: vec![(Some(1), false)], even_odd: Some(false) });
        remove(&mut d, 0);
        assert_eq!(d.compare_hf.as_ref().unwrap().title_page, [(Some(0), false)]);
        let mut rejected = d.clone();
        rejected.restore_compare_hf();
        assert!(!rejected.sections()[0].1.title_page);
        let own_break = d.sections()[0].0;
        remove(&mut d, own_break);
        assert!(d.compare_hf.unwrap().title_page.is_empty());
    }
}

#[test]
fn format_across() {
    let mut d = doc(&["abc", "def"]);
    d.format_range(&Pos::body(0, 1), &Pos::body(1, 2), &|c| c.bold = Some(true)).unwrap();
    let p0 = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p0.props_of_char(0).bold, None);
    assert_eq!(p0.props_of_char(1).bold, Some(true));
    let p1 = d.para(StoryRef::Body, &Path::top(1)).unwrap();
    assert_eq!(p1.props_of_char(1).bold, Some(true));
    assert_eq!(p1.props_of_char(2).bold, None);
}

#[test]
fn copy_paste_round_trip() {
    let mut d = doc(&["alpha", "beta", "gamma"]);
    let f = d.copy_range(&Pos::body(0, 2), &Pos::body(2, 3));
    assert_eq!(f.plain_text(), "pha\nbeta\ngam");
    let end = d.insert_fragment(&Pos::body(2, 5), &f).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "alpha\nbeta\ngammapha\nbeta\ngam");
    assert_eq!(end, Pos::body(4, 3));
    let one = Fragment::from_text("XY");
    let e = d.insert_fragment(&Pos::body(0, 0), &one).unwrap();
    assert_eq!(e, Pos::body(0, 2));
    assert!(d.plain_text(StoryRef::Body).starts_with("XYalpha"));
}

/// Shading a pasted paragraph gets from its style is kept as direct shading on an empty unshaded destination (#6157).
#[test]
fn paste_keeps_source_style_shading() {
    let mut d = doc(&[""]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut src = Paragraph::with_text("X", CharProps::default());
    src.props.style = Some("SourceShaded".into());
    let one = Fragment { blocks: vec![Block::Para(src)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 0), &one).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, Some(crate::Rgb(0x33, 0x33, 0x33)), "source style shading is kept on empty destination");
}

/// A one-line paste without a paragraph mark into a non-empty paragraph leaves destination shading unshaded (#6157).
#[test]
fn single_block_paste_into_non_empty_paragraph_leaves_destination_unshaded() {
    let mut d = doc(&["plain"]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut src = Paragraph::with_text("X", CharProps::default());
    src.props.style = Some("SourceShaded".into());
    let one = Fragment { blocks: vec![Block::Para(src)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 5), &one).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, None, "one-line paste without a paragraph mark must not shade destination paragraph");
}

/// An empty destination with direct properties keeps the first pasted paragraph's style shading (#6157).
#[test]
fn multi_block_paste_keeps_source_style_shading() {
    let mut d = doc(&[""]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.style = Some("SourceShaded".into());
    let b = Paragraph::with_text("B", CharProps::default());
    let frag = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.align = Some(crate::props::Align::Center);
    d.insert_fragment(&Pos::body(0, 0), &frag).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, Some(crate::Rgb(0x33, 0x33, 0x33)), "first pasted paragraph keeps its style shading");
}

/// The destination's resolved (default) shading is not replaced by the source's direct shading (#6157).
#[test]
fn multi_block_paste_keeps_destination_default_shading() {
    let mut d = doc(&["plain"]);
    Arc::make_mut(&mut d.styles).default_para.shading = Some(crate::Rgb(0x22, 0x22, 0x22));
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.shading = Some(crate::Rgb(0x11, 0x11, 0x11));
    let b = Paragraph::with_text("B", CharProps::default());
    let frag = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 5), &frag).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, None, "source direct shading must not override the destination default");
    assert_eq!(d.styles.resolve_para(&p.props).shading, Some(crate::Rgb(0x22, 0x22, 0x22)));
}

/// An empty destination with inherited shading keeps its shading when pasting a differently shaded source style (#6157).
#[test]
fn multi_block_paste_keeps_destination_inherited_shading_over_source_style() {
    let mut d = doc(&["plain"]);
    Arc::make_mut(&mut d.styles).default_para.shading = Some(crate::Rgb(0x22, 0x22, 0x22));
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.style = Some("SourceShaded".into());
    let b = Paragraph::with_text("B", CharProps::default());
    let frag = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 5), &frag).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, Some(crate::Rgb(0x22, 0x22, 0x22)), "destination inherited shading is preserved as a direct override");
    assert_eq!(
        d.styles.resolve_para(&p.props).shading,
        Some(crate::Rgb(0x22, 0x22, 0x22)),
        "resolved shading must match the destination background, not the source style"
    );
}

/// Multi-block paste into an empty unshaded destination keeps a shaded source style without
/// duplicating its color into direct paragraph shading (#6157).
#[test]
fn multi_block_paste_into_empty_destination_keeps_source_style_without_direct_shading() {
    let mut d = doc(&[""]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.style = Some("SourceShaded".into());
    let mut b = Paragraph::with_text("B", CharProps::default());
    b.props.style = Some("SourceShaded".into());
    let frag = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 0), &frag).unwrap();
    for idx in [0, 1] {
        let p = d.para(StoryRef::Body, &Path::top(idx)).unwrap();
        assert_eq!(p.props.style.as_deref(), Some("SourceShaded"));
        assert_eq!(p.props.shading, None, "paragraph {idx} inherits from its style without redundant direct shading");
        assert_eq!(d.styles.resolve_para(&p.props).shading, Some(crate::Rgb(0x33, 0x33, 0x33)));
    }
}

/// Paragraph shading inherited from an enclosing table's style is preserved as destination shading (#6157).
#[test]
fn paste_keeps_destination_table_style_shading() {
    let mut d = doc(&["outside"]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "ShadedGrid".into(),
        name: "Shaded Grid".into(),
        kind: crate::StyleKind::Table,
        para: ParaProps { shading: Some(crate::Rgb(0x22, 0x22, 0x22)), ..Default::default() },
        ..Default::default()
    });
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x44, 0x44, 0x44)), ..Default::default() },
        ..Default::default()
    });
    let mut t = Table::new(1, 2, 200.0);
    t.props.style = Some("ShadedGrid".into());
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();

    // Single-block paste into cell (0, 0): table-style paragraph shading is not overridden.
    let mut src = Paragraph::with_text("cell1", CharProps::default());
    src.props.shading = Some(crate::Rgb(0x1e, 0x1e, 0x1e));
    let one = Fragment { blocks: vec![Block::Para(src)], ..Default::default() };
    let cell0 = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 };
    d.insert_fragment(&cell0, &one).unwrap();
    let p0 = d.para(StoryRef::Body, &cell0.path).unwrap();
    assert_eq!(p0.props.shading, None);
    let tp = &d.styles.table_style("ShadedGrid").unwrap().para;
    assert_eq!(d.styles.resolve_para_in(&p0.props, Some(tp)).shading, Some(crate::Rgb(0x22, 0x22, 0x22)));

    // Multi-block paste with a differently shaded source style into empty cell (0, 1).
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.style = Some("SourceShaded".into());
    let b = Paragraph::with_text("B", CharProps::default());
    let multi = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    let cell1 = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 1, 0]), off: 0 };
    d.insert_fragment(&cell1, &multi).unwrap();
    let p1 = d.para(StoryRef::Body, &cell1.path).unwrap();
    assert_eq!(d.styles.resolve_para_in(&p1.props, Some(tp)).shading, Some(crate::Rgb(0x22, 0x22, 0x22)));
}

/// The first paragraph of the deepest cell, following the first table at each level.
fn deepest(d: &Document) -> Path {
    let (mut path, mut blocks) = (Vec::new(), &d.body);
    while let Some((i, t)) = blocks.iter().enumerate().find_map(|(i, b)| if let Block::Table(t) = &**b { Some((i, t)) } else { None }) {
        path.extend([i as u32, 0, 0]);
        blocks = &t.rows[0].cells[0].blocks;
    }
    path.push(0);
    Path(path)
}

fn body_height(d: &Document) -> usize {
    d.body.iter().filter_map(|b| if let Block::Table(t) = &**b { Some(table_height(t)) } else { None }).max().unwrap_or(0)
}

/// How many times `c` is in `blocks`, the deepest cells too.
fn count(blocks: &[Arc<Block>], c: char) -> usize {
    blocks
        .iter()
        .map(|b| match &**b {
            Block::Para(p) => p.text.matches(c).count(),
            Block::Table(t) => t.rows.iter().flat_map(|r| &r.cells).map(|cell| count(&cell.blocks, c)).sum(),
        })
        .sum()
}

#[test]
fn tables_nest_at_most_max_table_depth() {
    let mut d = doc(&["x", ""]);
    for _ in 0..MAX_TABLE_DEPTH {
        let at = deepest(&d);
        d.insert_block(StoryRef::Body, &at, Block::Table(Table::new(1, 1, 100.0))).unwrap();
    }
    assert_eq!(body_height(&d), MAX_TABLE_DEPTH);
    // One more in the deepest cell is refused and changes nothing; a paragraph is fine.
    let (at, before) = (deepest(&d), d.clone());
    assert_eq!(at.depth(), MAX_TABLE_DEPTH);
    assert!(d.insert_block(StoryRef::Body, &at, Block::Table(Table::new(1, 1, 100.0))).is_err());
    assert_eq!(d, before);
    d.insert_block(StoryRef::Body, &at, Block::Para(Paragraph::new())).unwrap();
    // One level up, a table fits but a table holding a table doesn't.
    let up = Path(at.0[..at.0.len() - 3].to_vec());
    let mut two = Table::new(1, 1, 100.0);
    two.rows[0].cells[0].blocks.insert(0, Arc::new(Block::Table(Table::new(1, 1, 100.0))));
    assert!(d.insert_block(StoryRef::Body, &up, Block::Table(two)).is_err());
    d.insert_block(StoryRef::Body, &up, Block::Table(Table::new(1, 1, 100.0))).unwrap();
    assert_eq!(body_height(&d), MAX_TABLE_DEPTH);
}

#[test]
fn pasting_a_table_into_its_own_cell_stops_at_max_table_depth() {
    // #1596: copy everything and paste it into the deepest cell, again and again: each round
    // doubled the nesting, until saving, copying or closing the document overflowed the stack.
    let mut d = doc(&["x", ""]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(1, 1, 100.0))).unwrap();
    d.insert_text(&Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 }, "a", &CharProps::default()).unwrap();
    for _ in 0..8 {
        let all = d.copy_range(&Pos::body(0, 0), &Pos::body(d.body.len() - 1, 0));
        let at = deepest(&d);
        let off = d.para(StoryRef::Body, &at).map_or(0, Paragraph::len);
        d.insert_fragment(&Pos { story: StoryRef::Body, path: at, off }, &all).unwrap();
    }
    assert_eq!(body_height(&d), MAX_TABLE_DEPTH);
    // Nothing is lost: every copy's text is there, below the limit as paragraphs.
    assert_eq!((count(&d.body, 'x'), count(&d.body, 'a')), (256, 256));
}

fn text_box(d: &mut Document, pos: &Pos, text: &str) -> u32 {
    let id = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text(text, CharProps::default()))]);
    d.insert_object(pos, box_shape(Some(id)), &CharProps::default()).unwrap();
    id
}

fn box_shape(story: Option<u32>) -> InlineObject {
    InlineObject::Shape {
        kind: crate::para::ShapeKind::TextBox,
        w: 144.0,
        h: 72.0,
        fill: None,
        stroke: None,
        stroke_width: 0.75,
        float: Default::default(),
        story,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    }
}

/// Story ids of the boxes in a body paragraph, in order.
fn boxes_in(d: &Document, path: &Path) -> Vec<Option<u32>> {
    let p = d.para(StoryRef::Body, path).unwrap();
    p.objects.iter().filter_map(|o| if let InlineObject::Shape { story, .. } = o { Some(*story) } else { None }).collect()
}

#[test]
fn pasted_text_box_gets_its_own_story() {
    let mut d = doc(&["ab", "cd"]);
    let id = text_box(&mut d, &Pos::body(0, 1), "Inside");
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(0, 5));
    assert_eq!(f.parts.keys().copied().collect::<Vec<_>>(), vec![id]);
    // Edit the original after copying: the paste keeps the copied text.
    d.insert_text(&Pos { story: StoryRef::Part(id), path: Path::top(0), off: 6 }, " later", &CharProps::default()).unwrap();
    d.insert_fragment(&Pos::body(1, 2), &f).unwrap();
    let pasted = boxes_in(&d, &Path::top(1));
    let [Some(new)] = pasted[..] else { panic!("{pasted:?}") };
    assert_ne!(new, id);
    assert_eq!(d.parts.get(&new).map(|p| p.kind), Some(PartKind::TextBox));
    assert_eq!(d.plain_text(StoryRef::Part(new)), "Inside");
    assert_eq!(d.plain_text(StoryRef::Part(id)), "Inside later");
    // Editing the copy leaves the original alone; a second paste is a third story.
    d.insert_text(&Pos { story: StoryRef::Part(new), path: Path::top(0), off: 0 }, "Copy: ", &CharProps::default()).unwrap();
    assert_eq!(d.plain_text(StoryRef::Part(id)), "Inside later");
    d.insert_fragment(&Pos::body(1, 0), &f).unwrap();
    let again = boxes_in(&d, &Path::top(1));
    assert_eq!(again.len(), 2);
    assert!(again.iter().all(|s| s.is_some_and(|s| s != id)) && again[0] != again[1], "{again:?}");
    // Multi-paragraph pastes too.
    let f2 = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 1));
    let before = d.parts.len();
    d.insert_fragment(&Pos::body(1, 0), &f2).unwrap();
    assert_eq!(d.parts.len(), before + 1);
}

#[test]
fn text_box_pasted_into_another_document_brings_its_text() {
    let mut src = doc(&["x"]);
    let id = text_box(&mut src, &Pos::body(0, 1), "From the source");
    let f = src.copy_range(&Pos::body(0, 0), &Pos::body(0, 1 + 3));
    // The target already has a header with the same part id.
    let mut dst = doc(&["target"]);
    let hdr = dst.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Header text", CharProps::default()))]);
    assert_eq!(hdr, id);
    dst.insert_fragment(&Pos::body(0, 6), &f).unwrap();
    let [Some(new)] = boxes_in(&dst, &Path::top(0))[..] else { panic!() };
    assert_ne!(new, hdr);
    assert_eq!(dst.plain_text(StoryRef::Part(new)), "From the source");
    assert_eq!(dst.plain_text(StoryRef::Part(hdr)), "Header text");
    // The whole body of a document, as Insert › Text from File uses it.
    let mut dst2 = doc(&["t"]);
    dst2.insert_fragment(&Pos::body(0, 1), &src.body_fragment()).unwrap();
    let [Some(n2)] = boxes_in(&dst2, &Path::top(0))[..] else { panic!() };
    assert_eq!(dst2.plain_text(StoryRef::Part(n2)), "From the source");
}

#[test]
fn text_box_in_a_copied_table_gets_its_own_story() {
    let mut d = doc(&["before", "after"]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(1, 1, 200.0))).unwrap();
    let cell = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 };
    let id = text_box(&mut d, &cell, "In a cell");
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(2, 5));
    assert!(f.parts.contains_key(&id));
    d.insert_fragment(&Pos::body(2, 5), &f).unwrap();
    let ids: Vec<u32> = d
        .para_paths(StoryRef::Body)
        .iter()
        .filter_map(|p| d.para(StoryRef::Body, p))
        .flat_map(|p| p.objects.iter())
        .filter_map(|o| if let InlineObject::Shape { story, .. } = o { *story } else { None })
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert_ne!(ids[0], ids[1]);
    assert!(ids.iter().all(|i| d.plain_text(StoryRef::Part(*i)) == "In a cell"));
}

#[test]
fn fragment_without_parts_never_shows_an_unrelated_story() {
    let mut d = doc(&["x"]);
    let hdr = d.add_part(PartKind::Header, Vec::new());
    let own = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("Mine", CharProps::default()))]);
    let mut p = Paragraph::new();
    p.insert_object(0, box_shape(Some(hdr)), &CharProps::default()).unwrap();
    p.insert_object(0, box_shape(Some(own)), &CharProps::default()).unwrap();
    p.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let f = Fragment { blocks: vec![Block::Para(p)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 1), &f).unwrap();
    let got = boxes_in(&d, &Path::top(0));
    assert_eq!(got.len(), 3);
    assert_eq!(got[0], None, "missing story");
    let Some(copy) = got[1] else { panic!("{got:?}") };
    assert_ne!(copy, own);
    assert_eq!(d.plain_text(StoryRef::Part(copy)), "Mine");
    assert_eq!(got[2], None, "a header isn't a text box");
}

#[test]
fn fragment_extracts_text_box_stories_in_object_order() {
    let mut p = Paragraph::new();
    p.insert_object(0, box_shape(Some(20)), &CharProps::default()).unwrap();
    p.insert_object(p.text.len(), box_shape(Some(10)), &CharProps::default()).unwrap();
    let mut parts = BTreeMap::new();
    parts.insert(
        10,
        crate::Part {
            kind: PartKind::TextBox,
            blocks: vec![para_block(Paragraph::with_text("Second", CharProps::default()))],
            body: Default::default(),
        },
    );
    parts.insert(
        20,
        crate::Part {
            kind: PartKind::TextBox,
            blocks: vec![para_block(Paragraph::with_text("First", CharProps::default()))],
            body: Default::default(),
        },
    );
    let f = Fragment { blocks: vec![Block::Para(p)], parts, ..Default::default() };
    assert_eq!(f.plain_text(), "First\nSecond");
    assert_eq!(f.clipboard_text(), "First\nSecond");
}

#[test]
fn self_nested_text_box_paste_is_bounded() {
    let mut d = doc(&["x"]);
    let id = text_box(&mut d, &Pos::body(0, 1), "loop");
    // The box contains a box showing itself.
    d.insert_object(&Pos { story: StoryRef::Part(id), path: Path::top(0), off: 0 }, box_shape(Some(id)), &CharProps::default()).unwrap();
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(0, 1 + 3));
    let before = d.parts.len();
    d.insert_fragment(&Pos::body(0, 0), &f).unwrap();
    let added = d.parts.len() - before;
    // The copy's inner box would show the story being copied: a cycle, so it gets none.
    assert_eq!(added, 1);
}

/// #10051: a linked box's anchor cut and pasted, or moved in one step (taken away, then put back
/// elsewhere before anything prunes the old story, as a drag move does), keeps its link when the
/// caller says the fragment is this document's; a copy stands alone, and so does a paste the
/// document can't tell is its own.
#[test]
fn moved_text_box_keeps_its_link() {
    let mut d = doc(&["one", "two", "end"]);
    let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
    let b = text_box(&mut d, &Pos::body(1, 3), "");
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    assert_eq!(d.text_box_chains(), vec![vec![a, b]]);
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    let links_to_b = |d: &Document| d.parts.values().filter(|p| p.body.next == Some(b)).count();
    // The box the paste made, linked on to B.
    let linked = |d: &Document| {
        let moved: Vec<u32> = d.shown_text_boxes().into_iter().filter(|id| *id != b).collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(d.plain_text(StoryRef::Part(moved[0])), "Flows on");
        assert_eq!(d.text_box_chains(), vec![vec![moved[0], b]]);
        moved[0]
    };

    // A copy while the original is still shown stands alone.
    let mut copied = d.clone();
    copied.insert_fragment_linked(&Pos::body(2, 3), &f).unwrap();
    copied.prune_text_boxes();
    assert_eq!(copied.text_box_chains(), vec![vec![a, b]]);
    assert_eq!(links_to_b(&copied), 1, "the copy stands alone");

    // Moved in one step, the old story still here: linked.
    let mut dragged = d.clone();
    dragged.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    dragged.insert_fragment_linked(&Pos::body(1, 3), &f).unwrap();
    dragged.prune_text_boxes();
    linked(&dragged);

    // Cut, the old story dropped, then pasted: only a paste that knows the fragment is this
    // document's keeps the link.
    d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    d.prune_text_boxes();
    let mut plain = d.clone();
    plain.insert_fragment(&Pos::body(1, 3), &f).unwrap();
    assert!(plain.text_box_chains().is_empty());
    d.insert_fragment_linked(&Pos::body(1, 3), &f).unwrap();
    let moved = linked(&d);
    // A second paste of the same text stands alone: B is taken.
    d.insert_fragment_linked(&Pos::body(0, 0), &f).unwrap();
    assert_eq!(links_to_b(&d), 1);
    assert_eq!(d.text_box_chains(), vec![vec![moved, b]]);
}

/// #10051 review: part ids are no proof a fragment is this document's. Another document with
/// the same boxes and ids, its box pasted plainly over this one's (whose story, linked the same
/// way, is still here until the prune), stands alone.
#[test]
fn same_ids_from_another_document_stay_unlinked() {
    let build = || {
        let mut d = doc(&["one", "two", "end"]);
        let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
        let b = text_box(&mut d, &Pos::body(1, 3), "");
        d.parts.get_mut(&a).unwrap().body.next = Some(b);
        d
    };
    let foreign = build().copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    let mut d = build();
    d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    d.insert_fragment(&Pos::body(0, 0), &foreign).unwrap();
    d.prune_text_boxes();
    assert!(d.text_box_chains().is_empty());
}

/// #10051 review: a box that gained text of its own after the box linking to it was cut isn't
/// linked to again, which would hide that text; one still empty is.
#[test]
fn cut_box_does_not_relink_to_a_box_with_text() {
    let mut d = doc(&["one", "two", "end"]);
    let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
    let b = text_box(&mut d, &Pos::body(1, 3), "");
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    d.prune_text_boxes();
    let mut empty = d.clone();
    empty.insert_fragment_linked(&Pos::body(1, 3), &f).unwrap();
    assert_eq!(empty.text_box_chains().len(), 1, "an empty box is linked again");
    d.insert_text(&d.start_of(StoryRef::Part(b)), "Typed in B", &CharProps::default()).unwrap();
    d.insert_fragment_linked(&Pos::body(1, 3), &f).unwrap();
    assert!(d.text_box_chains().is_empty());
    assert_eq!(d.plain_text(StoryRef::Part(b)), "Typed in B");
}

/// #10051 review: a picture put into B after the cut has no text, but B is no longer empty, so
/// the pasted box stands alone and the picture stays shown.
#[test]
fn cut_box_does_not_relink_to_a_box_with_a_picture() {
    let mut d = doc(&["one", "two", "end"]);
    let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
    let b = text_box(&mut d, &Pos::body(1, 3), "");
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    d.prune_text_boxes();
    let pic = InlineObject::Image {
        media: "image1.png".into(),
        w: 10.0,
        h: 10.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    d.insert_object(&d.start_of(StoryRef::Part(b)), pic, &CharProps::default()).unwrap();
    d.insert_fragment_linked(&Pos::body(1, 3), &f).unwrap();
    assert!(d.text_box_chains().is_empty());
    assert!(d.story(StoryRef::Part(b)).unwrap().iter().any(|bl| bl.as_para().is_some_and(|p| !p.objects.is_empty())));
}

/// #10995: a manual line or page break put into B after the cut has no visible characters, but B
/// is no longer empty, so the pasted box stands alone and B's break stays shown.
#[test]
fn cut_box_does_not_relink_to_a_box_with_a_manual_break() {
    for br in [crate::para::LINE_BREAK, crate::para::PAGE_BREAK, crate::para::COLUMN_BREAK] {
        let mut d = doc(&["one", "two", "end"]);
        let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
        let b = text_box(&mut d, &Pos::body(1, 3), "");
        d.parts.get_mut(&a).unwrap().body.next = Some(b);
        let f = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
        d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
        d.prune_text_boxes();
        let br_str = br.to_string();
        d.insert_text(&d.start_of(StoryRef::Part(b)), &br_str, &CharProps::default()).unwrap();
        d.insert_fragment_linked(&Pos::body(1, 3), &f).unwrap();
        assert!(d.text_box_chains().is_empty(), "break {br:?} should prevent relink");
        assert_eq!(d.plain_text(StoryRef::Part(b)), br_str);
    }
}

/// #10051 review: after the cut, B is deleted and a new empty box takes B's freed id. The pasted
/// box doesn't link to that other box; with B itself back (as undo brings it), it links to B.
#[test]
fn cut_box_does_not_relink_to_a_new_box_with_its_targets_id() {
    let mut d = doc(&["one", "two", "end"]);
    let b = text_box(&mut d, &Pos::body(1, 3), "");
    let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    d.prune_text_boxes();
    let with_b = d.clone();
    // Delete B, then draw a new empty box.
    d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    d.prune_text_boxes();
    let c = text_box(&mut d, &Pos::body(0, 3), "");
    assert_eq!(c, b, "the new box has B's old id");
    d.insert_fragment_linked(&Pos::body(0, 0), &f).unwrap();
    assert!(d.text_box_chains().is_empty(), "{:?}", d.text_box_chains());
    let mut back = with_b;
    back.insert_fragment_linked(&Pos::body(0, 0), &f).unwrap();
    assert_eq!(back.text_box_chains().len(), 1);
    assert_eq!(back.text_box_chains()[0].last(), Some(&b));
}

/// #10051 review: the cut box pasted into B's own story would show its anchor in B's text,
/// which its chain hides, so it stands alone; pasted in the body it links to B.
#[test]
fn cut_box_pasted_into_its_target_stands_alone() {
    let mut d = doc(&["one", "two", "end"]);
    let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
    let b = text_box(&mut d, &Pos::body(1, 3), "");
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    d.prune_text_boxes();
    let mut body = d.clone();
    body.insert_fragment_linked(&Pos::body(1, 3), &f).unwrap();
    assert_eq!(body.text_box_chains().len(), 1, "a body paste links to B");
    d.insert_fragment_linked(&d.start_of(StoryRef::Part(b)), &f).unwrap();
    assert!(d.text_box_chains().is_empty(), "{:?}", d.text_box_chains());
}

/// #10051 review: a fragment without its parts, showing this document's own stories, keeps a
/// moved box's link too.
#[test]
fn moved_box_without_its_parts_keeps_its_link() {
    let mut d = doc(&["one", "two", "end"]);
    let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
    let b = text_box(&mut d, &Pos::body(1, 3), "");
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    let bare = Fragment::new(f.blocks.clone(), BTreeMap::new(), BTreeMap::new());
    d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    d.insert_fragment_linked(&Pos::body(1, 3), &bare).unwrap();
    d.prune_text_boxes();
    let chains = d.text_box_chains();
    assert_eq!(chains.len(), 1);
    assert_eq!(chains[0].last(), Some(&b));
    assert_eq!(d.plain_text(StoryRef::Part(chains[0][0])), "Flows on");
}

/// #10051 review: a one-step move through the plain insert (the old story still here, unshown)
/// keeps the link without the caller saying the fragment is this document's; a box of another
/// document with the same ids doesn't, and neither does a paste after the prune.
#[test]
fn plain_insert_keeps_a_moved_boxs_link_while_its_story_is_here() {
    let mut d = doc(&["one", "two", "end"]);
    let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
    let b = text_box(&mut d, &Pos::body(1, 3), "");
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    assert_eq!(f.source, None);
    let mut moved = d.clone();
    moved.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    moved.insert_fragment(&Pos::body(1, 3), &f).unwrap();
    moved.prune_text_boxes();
    let chains = moved.text_box_chains();
    assert_eq!(chains.len(), 1);
    assert_eq!(chains[0].last(), Some(&b));
    assert_eq!(moved.plain_text(StoryRef::Part(chains[0][0])), "Flows on");
    // A copy, the original still shown, stands alone.
    d.insert_fragment(&Pos::body(2, 3), &f).unwrap();
    assert_eq!(d.parts.values().filter(|p| p.body.next == Some(b)).count(), 1);
}

/// #10051 review: cutting the paragraphs of both linked boxes keeps the chain between the new
/// boxes; cutting only the linked-to box links the box still shown to its new box.
#[test]
fn cut_boxes_keep_their_links_to_each_other_and_to_the_boxes_left() {
    let build = || {
        let mut d = doc(&["one", "two", "end"]);
        let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
        let b = text_box(&mut d, &Pos::body(1, 3), "");
        d.parts.get_mut(&a).unwrap().body.next = Some(b);
        (d, a, b)
    };
    // Both boxes cut, then pasted: a chain of two new boxes.
    let (mut d, a, b) = build();
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(2, 0));
    for pruned in [false, true] {
        let mut d = d.clone();
        d.delete_range(&Pos::body(0, 0), &Pos::body(2, 0)).unwrap();
        if pruned {
            d.prune_text_boxes();
        }
        d.insert_fragment_linked(&Pos::body(0, 3), &f).unwrap();
        d.prune_text_boxes();
        let chains = d.text_box_chains();
        let [chain] = &chains[..] else { panic!("one chain: {chains:?}") };
        assert_eq!(chain.len(), 2);
        assert_eq!(d.plain_text(StoryRef::Part(chain[0])), "Flows on");
    }
    // Both copied: two boxes standing alone beside the linked pair.
    let n = d.parts.len();
    d.insert_fragment_linked(&Pos::body(2, 3), &f).unwrap();
    assert_eq!(d.parts.len(), n + 2);
    assert_eq!(d.text_box_chains(), vec![vec![a, b]]);

    // Only the linked-to box cut and pasted: the box left shows its overflow in the new box.
    for (linked, pruned) in [(true, false), (true, true), (false, false), (false, true)] {
        let (mut d, a, b) = build();
        let f = d.copy_range(&Pos::body(1, 0), &Pos::body(2, 0));
        d.delete_range(&Pos::body(1, 0), &Pos::body(2, 0)).unwrap();
        if pruned {
            d.prune_text_boxes();
        }
        // The plain insert only does it while the old story is still here: the link from the box
        // left keeps that story through the prune.
        if !linked && pruned {
            assert!(d.parts.contains_key(&b));
            assert_eq!(d.parts[&a].body.next, Some(b));
        }
        if linked {
            d.insert_fragment_linked(&Pos::body(0, 0), &f).unwrap();
        } else {
            d.insert_fragment(&Pos::body(0, 0), &f).unwrap();
        }
        d.prune_text_boxes();
        let chains = d.text_box_chains();
        let [chain] = &chains[..] else { panic!("one chain: {chains:?}") };
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0], a);
        // Pasted a second time, the box left isn't linked again.
        let before = d.parts.values().filter(|p| p.body.next.is_some()).count();
        d.insert_fragment_linked(&Pos::body(0, 0), &f).unwrap();
        assert_eq!(d.parts.values().filter(|p| p.body.next.is_some()).count(), before);
    }
    // A box left that changed since (its text edited) isn't linked to the pasted box: it keeps
    // its link to the old story, which the prune kept.
    let (mut d, a, b) = build();
    let f = d.copy_range(&Pos::body(1, 0), &Pos::body(2, 0));
    d.delete_range(&Pos::body(1, 0), &Pos::body(2, 0)).unwrap();
    d.prune_text_boxes();
    d.insert_text(&d.start_of(StoryRef::Part(a)), "More ", &CharProps::default()).unwrap();
    d.insert_fragment_linked(&Pos::body(0, 0), &f).unwrap();
    assert_eq!(d.text_box_chains(), vec![vec![a, b]]);
    assert!(!d.shown_text_boxes().contains(&b));
}

/// #10051 review: a new box that took the cut box's freed id before the paste doesn't make the
/// pasted box a copy of it.
#[test]
fn cut_box_relinks_when_a_new_box_took_its_id() {
    let mut d = doc(&["one", "two", "end"]);
    let b = text_box(&mut d, &Pos::body(1, 3), "");
    let a = text_box(&mut d, &Pos::body(0, 3), "Flows on");
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    d.delete_range(&Pos::body(0, 0), &Pos::body(1, 0)).unwrap();
    d.prune_text_boxes();
    let c = text_box(&mut d, &Pos::body(0, 3), "Unrelated");
    assert_eq!(c, a, "the new box has A's old id");
    d.insert_fragment_linked(&Pos::body(1, 3), &f).unwrap();
    let chains = d.text_box_chains();
    let [chain] = &chains[..] else { panic!("one chain: {chains:?}") };
    assert_eq!(chain.last(), Some(&b));
    assert_eq!(d.plain_text(StoryRef::Part(chain[0])), "Flows on");
    assert_ne!(chain[0], c);
    // The other box stands alone, and a copy while the original is shown still does too.
    let n = d.parts.values().filter(|p| p.body.next.is_some()).count();
    assert_eq!(n, 1);
    let mut copy = d.clone();
    let g = copy.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    copy.insert_fragment_linked(&Pos::body(1, 3), &g).unwrap();
    assert_eq!(copy.parts.values().filter(|p| p.body.next.is_some()).count(), 1);
}

/// A fragment whose body is one paragraph of `refs` text boxes all showing story 1.
fn fan_out(story: Vec<Arc<Block>>, refs: usize) -> Fragment {
    let mut p = Paragraph::new();
    for _ in 0..refs {
        p.insert_object(0, box_shape(Some(1)), &CharProps::default()).unwrap();
    }
    let mut parts = BTreeMap::new();
    parts.insert(1, crate::Part { kind: PartKind::TextBox, blocks: story, body: Default::default() });
    Fragment { blocks: vec![Block::Para(p)], parts, ..Default::default() }
}

#[test]
fn pasted_boxes_share_the_blocks_they_need_not_copy() {
    let big = para_block(Paragraph::with_text(&"x".repeat(100_000), CharProps::default()));
    let f = fan_out(vec![big.clone()], 3);
    let mut d = doc(&["x"]);
    d.insert_fragment(&Pos::body(0, 1), &f).unwrap();
    let got = boxes_in(&d, &Path::top(0));
    assert_eq!(got.len(), 3);
    let ids: Vec<u32> = got.into_iter().flatten().collect();
    assert_eq!(ids.len(), 3, "each box has a story");
    assert!(ids.windows(2).all(|w| w[0] != w[1]), "stories of their own: {ids:?}");
    for id in ids {
        let b = d.parts[&id].blocks.first().unwrap();
        assert!(Arc::ptr_eq(b, &big), "no text box inside: shared, not copied");
    }
}

#[test]
fn a_box_over_the_budget_leaves_later_smaller_boxes_their_stories() {
    // Review of #3874: once one story didn't fit, every later box in the paste was left
    // empty, however small its story. Only the box that doesn't fit is.
    // (Story 1 holds a text box, so each box showing it needs a real copy.)
    let mut bp = Paragraph::with_text(&"x".repeat(100_000), CharProps::default());
    bp.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let big = para_block(bp);
    let small = para_block(Paragraph::with_text("small", CharProps::default()));
    let mut p = Paragraph::new();
    for story in [2, 1, 2, 1] {
        p.insert_object(0, box_shape(Some(story)), &CharProps::default()).unwrap();
    }
    let mut parts = BTreeMap::new();
    parts.insert(1, crate::Part { kind: PartKind::TextBox, blocks: vec![big], body: Default::default() });
    parts.insert(2, crate::Part { kind: PartKind::TextBox, blocks: vec![small], body: Default::default() });
    let mut blocks = vec![Block::Para(p)];
    let mut d = doc(&["x"]);
    let mut budget = BoxBudget { bytes: 50_000, ..BoxBudget::new() };
    d.adopt_text_boxes(&mut blocks, &parts, 0, &mut budget);
    let Some(Block::Para(p)) = blocks.first() else { panic!() };
    let got: Vec<Option<u32>> = p.objects.iter().map(|o| if let InlineObject::Shape { story, .. } = o { *story } else { None }).collect();
    assert_eq!(got.iter().map(Option::is_some).collect::<Vec<_>>(), [false, true, false, true], "{got:?}");
    assert_eq!(budget.skipped, 2);
    assert_eq!(budget.costs.len(), 2, "each story costed once");
}

#[test]
fn part_allocation_failure_warns_once_per_paste_with_adopt_text_box_label() {
    let small = para_block(Paragraph::with_text("small", CharProps::default()));
    let mut p = Paragraph::new();
    for _ in 0..3 {
        p.insert_object(0, box_shape(Some(1)), &CharProps::default()).unwrap();
    }
    let mut parts = BTreeMap::new();
    parts.insert(1, crate::Part { kind: PartKind::TextBox, blocks: vec![small], body: Default::default() });
    let mut blocks = vec![Block::Para(p)];
    let mut d = doc(&["x"]);
    let mut budget = BoxBudget::new();
    let mut remaining = 1usize;
    let (_, during) = crate::test_log::warnings(|| {
        d.adopt_text_boxes_with(&mut blocks, &parts, 0, &mut budget, &mut |doc, bl| {
            if remaining > 0 {
                remaining -= 1;
                doc.try_add_part(PartKind::TextBox, bl)
            } else {
                Err(DocError::Invalid("no free part id".into()))
            }
        });
    });
    assert!(during.is_empty(), "must not log once per failing box: {during:?}");
    let Some(Block::Para(p)) = blocks.first() else { panic!() };
    let got: Vec<bool> = p.objects.iter().map(|o| matches!(o, InlineObject::Shape { story: Some(_), .. })).collect();
    assert_eq!(got, [true, false, false], "first box allocates, remaining two stay empty");
    assert_eq!(budget.alloc.failed, 2);

    let (_, summary) = crate::test_log::warnings(|| budget.alloc.warn());
    assert_eq!(summary.len(), 1, "must log one summary warning: {summary:?}");
    assert!(summary[0].starts_with("adopt_text_box:"), "{summary:?}");
    assert!(summary[0].contains("2 text boxes are left empty"), "{summary:?}");
    assert!(summary[0].contains("no free part id"), "{summary:?}");
}

#[test]
fn cross_document_paste_combines_note_and_body_alloc_warnings_into_one() {
    let make_src = || {
        let mut src = Document::new();
        let tb1 = src.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("note box", CharProps::default()))]);
        let tb2 = src.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("body box 1", CharProps::default()))]);
        let tb3 = src.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("body box 2", CharProps::default()))]);
        let mut note_para = Paragraph::with_text("fn", CharProps::default());
        note_para.insert_object(2, box_shape(Some(tb1)), &CharProps::default()).unwrap();
        let fn_id = src.add_part(PartKind::Footnote, vec![para_block(note_para)]);
        let mut body_para = Paragraph::with_text("hi", CharProps::default());
        body_para
            .insert_object(
                2,
                InlineObject::NoteRef { kind: crate::para::NoteKind::Footnote, id: fn_id, custom: String::new() },
                &CharProps::default(),
            )
            .unwrap();
        body_para.insert_object(0, box_shape(Some(tb2)), &CharProps::default()).unwrap();
        body_para.insert_object(0, box_shape(Some(tb3)), &CharProps::default()).unwrap();
        src.body = vec![para_block(body_para)];
        src
    };

    // adopt_blocks: note + body failures combine into one summary warning.
    let mut d = doc(&["x"]);
    let mut perms = 1;
    let (_, warned) = crate::test_log::warnings(|| {
        d.adopt_blocks_with(make_src(), false, &mut perms, &mut |_, _| Err(DocError::Invalid("no free part id".into())))
    });
    assert_eq!(warned.len(), 1, "adopt_blocks must log once across notes and body: {warned:?}");
    assert!(warned[0].starts_with("adopt_text_box: 3 text boxes are left empty"), "{warned:?}");

    // adopt_with + insert_fragment: zero warnings during adopt_with, one combined warning on insert_fragment.
    let mut d = doc(&["x"]);
    let (frag, during_adopt) =
        crate::test_log::warnings(|| d.adopt_with_allocator(make_src(), false, &mut |_, _| Err(DocError::Invalid("no free part id".into()))));
    assert!(during_adopt.is_empty(), "adopt_with must defer note alloc warnings to paste: {during_adopt:?}");
    let (_, during_insert) = crate::test_log::warnings(|| {
        d.insert_fragment_with(&Pos::body(0, 1), &frag, &mut |_, _| Err(DocError::Invalid("no free part id".into()))).unwrap()
    });
    assert_eq!(during_insert.len(), 1, "insert_fragment must log one combined warning: {during_insert:?}");
    assert!(during_insert[0].starts_with("adopt_text_box: 3 text boxes are left empty"), "{during_insert:?}");

    // adopt_with + adopt_fragment: one combined warning, and pending count is drained.
    let mut d = doc(&["x"]);
    let (frag, during_adopt) =
        crate::test_log::warnings(|| d.adopt_with_allocator(make_src(), false, &mut |_, _| Err(DocError::Invalid("no free part id".into()))));
    assert!(during_adopt.is_empty(), "{during_adopt:?}");
    let (_, during_frag) = crate::test_log::warnings(|| d.adopt_fragment_with(&frag, &mut |_, _| Err(DocError::Invalid("no free part id".into()))));
    assert_eq!(during_frag.len(), 1, "adopt_fragment must log one combined warning: {during_frag:?}");
    assert!(during_frag[0].starts_with("adopt_text_box: 3 text boxes are left empty"), "{during_frag:?}");
    // A subsequent paste with no failures must not re-log the drained note failures.
    let (_, after) = crate::test_log::warnings(|| d.adopt_fragment(&Fragment::from_text("ok")));
    assert!(after.is_empty(), "{after:?}");
}

fn source_with_boxed_note(note_boxes: usize, body_boxes: usize) -> Document {
    let mut source = Document::new();
    let textbox = source.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("box", CharProps::default()))]);
    let mut note = Paragraph::with_text("note", CharProps::default());
    for _ in 0..note_boxes {
        note.insert_object(note.len(), box_shape(Some(textbox)), &CharProps::default()).unwrap();
    }
    let note_id = source.add_part(PartKind::Footnote, vec![para_block(note)]);
    let mut body = Paragraph::with_text("body", CharProps::default());
    body.insert_object(
        body.len(),
        InlineObject::NoteRef { kind: crate::para::NoteKind::Footnote, id: note_id, custom: String::new() },
        &CharProps::default(),
    )
    .unwrap();
    for _ in 0..body_boxes {
        body.insert_object(body.len(), box_shape(Some(textbox)), &CharProps::default()).unwrap();
    }
    source.body = vec![para_block(body)];
    source
}

fn box_has_story(blocks: &[Block]) -> Vec<bool> {
    let mut out = Vec::new();
    for b in blocks {
        each_para(b, 0, &mut |p| {
            out.extend(p.objects.iter().filter_map(|o| match o {
                InlineObject::Shape { story, .. } => Some(story.is_some()),
                _ => None,
            }))
        });
    }
    out
}

#[test]
fn notes_that_use_up_the_copy_limit_leave_body_text_boxes_their_stories() {
    // Notes and body each get their own copy limit, on both adoption paths (#9937).
    let mut d = doc(&["x"]);
    let mut perms = 1;
    let direct = box_has_story(&d.adopt_blocks(source_with_boxed_note(MAX_PASTED_BOXES, 1), false, &mut perms));

    let mut d = doc(&["x"]);
    let frag = d.adopt_with(source_with_boxed_note(MAX_PASTED_BOXES, 1), false);
    let pasted = box_has_story(&d.adopt_fragment(&frag));

    assert_eq!(direct, pasted, "both entry points copy the same body text boxes");
    assert!(!direct.is_empty() && direct.iter().all(|s| *s), "{direct:?}");
}

#[test]
fn deferred_adoptions_warn_only_for_the_fragment_inserted() {
    let mut d = doc(&["destination"]);
    let ((first, second), during_adopt) = crate::test_log::warnings(|| {
        let first = d.adopt_with_allocator(source_with_boxed_note(1, 1), false, &mut |_, _| Err(DocError::Invalid("first note".into())));
        let second = d.adopt_with_allocator(source_with_boxed_note(2, 1), false, &mut |_, _| Err(DocError::Invalid("second note".into())));
        (first, second)
    });
    assert!(during_adopt.is_empty(), "{during_adopt:?}");

    let (_, first_paste) =
        crate::test_log::warnings(|| d.insert_fragment_with(&Pos::body(0, 0), &first, &mut |_, _| Err(DocError::Invalid("body".into()))).unwrap());
    assert_eq!(first_paste.len(), 1, "{first_paste:?}");
    assert!(first_paste[0].starts_with("adopt_text_box: 2 text boxes are left empty"), "{first_paste:?}");
    assert!(first_paste[0].contains("first note"), "{first_paste:?}");

    let (_, second_paste) = crate::test_log::warnings(|| d.adopt_fragment_with(&second.clone(), &mut |_, _| Err(DocError::Invalid("body".into()))));
    assert_eq!(second_paste.len(), 1, "{second_paste:?}");
    assert!(second_paste[0].starts_with("adopt_text_box: 3 text boxes are left empty"), "{second_paste:?}");
    assert!(second_paste[0].contains("second note"), "{second_paste:?}");

    let (_, discarded) = crate::test_log::warnings(|| drop((first, second)));
    assert!(discarded.is_empty(), "consumed reports must stay consumed across clones: {discarded:?}");
}

#[test]
fn an_abandoned_fragment_warns_after_a_real_insert_failure() {
    let mut d = doc(&["destination"]);
    let (result, failed_insert) = crate::test_log::warnings(|| {
        let frag = d.adopt_with_allocator(source_with_boxed_note(1, 0), false, &mut |_, _| Err(DocError::Invalid("abandoned note".into())));
        d.insert_fragment(&Pos::body(10, 0), &frag)
    });
    assert!(matches!(result, Err(DocError::BadPath(_))), "{result:?}");
    assert_eq!(failed_insert.len(), 1, "{failed_insert:?}");
    assert!(failed_insert[0].starts_with("adopt_text_box: 1 text box is left empty"), "{failed_insert:?}");
    assert!(failed_insert[0].contains("abandoned note"), "{failed_insert:?}");

    let (_, unrelated) = crate::test_log::warnings(|| d.insert_fragment(&Pos::body(0, 0), &Fragment::from_text("unrelated ")).unwrap());
    assert!(unrelated.is_empty(), "{unrelated:?}");
    assert_eq!(d.plain_text(crate::StoryRef::Body), "unrelated destination");
}

#[test]
fn many_boxes_sharing_one_story_paste_with_their_text() {
    // Review of #3874: a document converted from PDF has thousands of boxes showing story
    // data they share. 64 boxes x a 1 MiB block is 64 MiB counted per box (over the 32 MiB
    // cap) but the block is shared, not copied, so every box keeps its text.
    let big = para_block(Paragraph::with_text(&"x".repeat(1 << 20), CharProps::default()));
    let f = fan_out(vec![big.clone()], 64);
    let mut d = doc(&["x"]);
    let (_, warned) = crate::test_log::warnings(|| d.insert_fragment(&Pos::body(0, 1), &f).unwrap());
    assert!(!warned.iter().any(|w| w.contains("text boxes are left empty")), "{warned:?}");
    let ids: Vec<u32> = boxes_in(&d, &Path::top(0)).into_iter().flatten().collect();
    assert_eq!(ids.len(), 64, "every box keeps a story");
    for id in ids {
        let b = d.parts[&id].blocks.first().unwrap();
        assert!(Arc::ptr_eq(b, &big), "shared, so not charged per box");
        assert_eq!(d.parts[&id].blocks.len(), 1);
    }
}

#[test]
fn pasted_box_copies_are_capped_in_bytes() {
    // Story 1 is a 1 MiB paragraph that holds a text box itself, so each box showing it needs
    // its own copy; 64 of them used to copy 64 MiB.
    let mut p = Paragraph::with_text(&"x".repeat(1 << 20), CharProps::default());
    p.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let f = fan_out(vec![para_block(p)], 64);
    let mut d = doc(&["x"]);
    let before = d.parts.len();
    let (_, warned) = crate::test_log::warnings(|| d.insert_fragment(&Pos::body(0, 1), &f).unwrap());
    let added = d.parts.len() - before;
    // The boxes left empty are said to be, once for the paste (review of #3874).
    let empty: Vec<_> = warned.iter().filter(|w| w.contains("text boxes are left empty")).collect();
    assert_eq!(empty.len(), 1, "{warned:?}");
    assert!(empty[0].starts_with(&format!("paste: {} text boxes", 64 - added)), "{empty:?}");
    let copied: usize = d.parts.values().flat_map(|p| p.blocks.iter()).map(|b| if let Block::Para(p) = &**b { p.text.len() } else { 0 }).sum();
    assert!((1..64).contains(&added), "{added}");
    assert!(copied <= MAX_PASTED_BOX_BYTES, "{copied}");
    // The boxes past the cap keep no story rather than a shared one.
    let got = boxes_in(&d, &Path::top(0));
    assert_eq!(got.iter().flatten().count(), added);
}

#[test]
fn pasted_box_copies_count_the_formatting_they_copy() {
    // A story holding a text box and a run whose font name is 1 MiB: each copy clones the
    // formatting too, so 64 copies used to copy 64 MiB of it past the 32 MiB cap.
    let props = CharProps { font: Some("f".repeat(1 << 20)), ..CharProps::default() };
    let mut p = Paragraph::with_text("x", props);
    p.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let f = fan_out(vec![para_block(p)], 64);
    let mut d = doc(&["x"]);
    let before = d.parts.len();
    d.insert_fragment(&Pos::body(0, 1), &f).unwrap();
    let added = d.parts.len() - before;
    let font = |p: &Paragraph| p.runs.iter().map(|r| r.props.font.as_ref().map_or(0, String::len)).sum::<usize>();
    let copied: usize = d.parts.values().flat_map(|p| p.blocks.iter()).map(|b| if let Block::Para(p) = &**b { font(p) } else { 0 }).sum();
    assert!((1..64).contains(&added), "{added}");
    assert!(copied <= MAX_PASTED_BOX_BYTES, "{copied}");
}

#[test]
fn pasted_box_copies_count_the_objects_they_copy() {
    // #3614 review: a story holding a text box and a 1 MiB kept-for-round-trip object costs
    // the object's XML too, not only its slot: 64 copies used to copy 64 MiB of it.
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let opaque = InlineObject::Opaque { format: "docx".into(), xml: "x".repeat(1 << 20), text: String::new() };
    p.insert_object(0, opaque, &CharProps::default()).unwrap();
    let f = fan_out(vec![para_block(p)], 64);
    let mut d = doc(&["x"]);
    let before = d.parts.len();
    d.insert_fragment(&Pos::body(0, 1), &f).unwrap();
    let added = d.parts.len() - before;
    let xml = |o: &InlineObject| if let InlineObject::Opaque { xml, .. } = o { xml.len() } else { 0 };
    let copied: usize =
        d.parts.values().flat_map(|p| p.blocks.iter()).map(|b| if let Block::Para(p) = &**b { p.objects.iter().map(xml).sum() } else { 0 }).sum();
    assert!((1..64).contains(&added), "{added}");
    assert!(copied <= MAX_PASTED_BOX_BYTES, "{copied}");
    // Nested group members and equations count too.
    let member = |obj| crate::para::GroupChild { x: 0.0, y: 0.0, obj };
    let deep = InlineObject::Opaque { format: String::new(), xml: "y".repeat(5000), text: String::new() };
    let inner = InlineObject::Group { w: 1.0, h: 1.0, float: Default::default(), ch_w: 1.0, ch_h: 1.0, children: vec![member(deep)], canvas: None };
    let outer = InlineObject::Group { w: 1.0, h: 1.0, float: Default::default(), ch_w: 1.0, ch_h: 1.0, children: vec![member(inner)], canvas: None };
    assert!(object_cost(&outer) >= 5000);
    let eq = InlineObject::Equation {
        linear: String::new(),
        display: false,
        math: crate::math::Math { nodes: crate::math::parse_linear(&"z".repeat(5000)), ..Default::default() },
    };
    assert!(object_cost(&eq) >= 5000);
}

#[test]
fn tables_in_paths() {
    let mut d = doc(&["before", "after"]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(2, 2, 200.0))).unwrap();
    let paths = d.para_paths(StoryRef::Body);
    assert_eq!(paths.len(), 6);
    assert_eq!(paths[1], Path(vec![1, 0, 0, 0]));
    let cell = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 1, 0]), off: 0 };
    let e = d.insert_text(&cell, "x", &CharProps::default()).unwrap();
    assert_eq!(e.off, 1);
    assert_eq!(d.next_para(StoryRef::Body, &Path(vec![1, 0, 1, 0])), Some(Path(vec![1, 1, 0, 0])));
    assert!(d.plain_text(StoryRef::Body).contains("\tx"));
    // Delete from before the table into a cell: text cleared, table kept (partially covered).
    d.delete_range(&Pos::body(0, 2), &cell).unwrap();
    assert_eq!(d.para(StoryRef::Body, &Path::top(0)).unwrap().text, "be");
    assert!(d.container(StoryRef::Body, &Path(vec![1, 0, 0, 0])).is_some());
    assert_eq!(Path(vec![1, 0, 1, 0]).cell(), Some((Path::top(1), 0, 1)));
}

fn para(text: &str) -> Block {
    Block::Para(Paragraph::with_text(text, CharProps::default()))
}

#[test]
fn appended_pieces_are_each_followed_by_one_paragraph_mark() {
    let mut spike = Fragment::default();
    spike.append_piece(Fragment { blocks: vec![para("a")], ..Default::default() });
    spike.append_piece(Fragment { blocks: vec![para("b")], ..Default::default() });
    assert_eq!(spike.plain_text(), "a\nb\n");
    // A piece that already ends with its paragraph mark gets no second one.
    let mut spike = Fragment::default();
    spike.append_piece(Fragment { blocks: vec![para("a"), para("")], ..Default::default() });
    assert_eq!(spike.plain_text(), "a\n");
    spike.append_piece(Fragment { blocks: vec![para("b"), para("c")], ..Default::default() });
    assert_eq!(spike.plain_text(), "a\nb\nc\n");
}

#[test]
fn appended_pieces_keep_their_own_text_boxes() {
    // Two documents give their first text box the same id.
    let mut one = doc(&["x"]);
    let id1 = text_box(&mut one, &Pos::body(0, 1), "One");
    let mut two = doc(&["y"]);
    let id2 = text_box(&mut two, &Pos::body(0, 1), "Two");
    assert_eq!(id1, id2);
    let mut spike = Fragment::default();
    spike.append_piece(one.copy_range(&Pos::body(0, 0), &Pos::body(0, 1 + 3)));
    spike.append_piece(two.copy_range(&Pos::body(0, 0), &Pos::body(0, 1 + 3)));
    let mut dst = doc(&[""]);
    dst.insert_fragment(&Pos::body(0, 0), &spike).unwrap();
    let texts: Vec<String> = [0, 1].iter().flat_map(|i| boxes_in(&dst, &Path::top(*i))).map(|b| dst.plain_text(StoryRef::Part(b.unwrap()))).collect();
    assert_eq!(texts, ["One", "Two"]);
}

#[test]
fn bad_positions_error() {
    let mut d = doc(&["é"]);
    assert!(d.insert_text(&Pos::body(0, 1), "x", &CharProps::default()).is_err());
    assert!(d.insert_text(&Pos::body(5, 0), "x", &CharProps::default()).is_err());
    assert!(d.split_paragraph(&Pos::body(0, 99)).is_err());
    let c = d.clamp(&Pos::body(9, 9));
    assert_eq!(c, Pos::body(0, 2));
    assert!(d.delete_range(&Pos { story: StoryRef::Part(3), path: Path::top(0), off: 0 }, &Pos::body(0, 0)).is_err());
}

// delete_range over whole tables (#1844), in the body, a header and a footnote.

/// A document whose story (the body, or a header or footnote part) holds `lines`.
fn story_doc(kind: Option<PartKind>, lines: &[&str]) -> (Document, StoryRef) {
    match kind {
        None => (doc(lines), StoryRef::Body),
        Some(k) => {
            let mut d = doc(&["body"]);
            let blocks = lines.iter().map(|l| para_block(Paragraph::with_text(l, CharProps::default()))).collect();
            let id = d.add_part(k, blocks);
            (d, StoryRef::Part(id))
        }
    }
}

const STORIES: [Option<PartKind>; 3] = [None, Some(PartKind::Header), Some(PartKind::Footnote)];

fn at(story: StoryRef, path: &[u32], off: usize) -> Pos {
    Pos { story, path: Path(path.to_vec()), off }
}

/// Insert an `rows`×`cols` table at `path` whose cells hold `texts`, row by row.
fn put_table(d: &mut Document, story: StoryRef, path: &[u32], rows: usize, cols: usize, texts: &[&str]) {
    d.insert_block(story, &Path(path.to_vec()), Block::Table(Table::new(rows, cols, 200.0))).unwrap();
    for (k, t) in texts.iter().enumerate() {
        let mut p = path.to_vec();
        p.extend([(k / cols) as u32, (k % cols) as u32, 0]);
        d.insert_text(&at(story, &p, 0), t, &CharProps::default()).unwrap();
    }
}

/// The story's top-level blocks: a paragraph's text, or `[table]`.
fn shape(d: &Document, story: StoryRef) -> Vec<String> {
    d.story(story).unwrap().iter().map(|b| b.as_para().map_or("[table]".to_string(), |p| p.text.clone())).collect()
}

fn cell_text(d: &Document, story: StoryRef, table: &[u32], r: u32, c: u32) -> String {
    let mut p = table.to_vec();
    p.extend([r, c, 0]);
    d.para(story, &Path(p)).map(|p| p.text.clone()).unwrap_or_else(|| "<none>".into())
}

#[test]
fn a_range_ending_at_the_end_of_a_cell_that_isnt_the_last_keeps_the_table() {
    for kind in STORIES {
        for (r, c) in [(0, 1), (1, 0)] {
            let (mut d, st) = story_doc(kind, &["before", "after"]);
            put_table(&mut d, st, &[1], 2, 2, &["a", "b", "c", "d"]);
            d.delete_range(&at(st, &[0], 0), &at(st, &[1, r, c, 0], 1)).unwrap();
            assert_eq!(shape(&d, st), ["", "[table]", "after"], "{kind:?} ({r},{c})");
            assert_eq!(cell_text(&d, st, &[1], 1, 1), "d", "{kind:?} ({r},{c})");
        }
    }
}

#[test]
fn a_range_from_the_start_of_one_table_into_the_middle_of_the_next_removes_only_the_first() {
    for kind in STORIES {
        let (mut d, st) = story_doc(kind, &["x", "mid", "y"]);
        put_table(&mut d, st, &[2], 2, 2, &["e", "f", "g", "h"]);
        put_table(&mut d, st, &[1], 2, 2, &["a", "b", "c", "d"]);
        assert_eq!(shape(&d, st), ["x", "[table]", "mid", "[table]", "y"]);
        let to = d.delete_range(&at(st, &[1, 0, 0, 0], 0), &at(st, &[3, 0, 1, 0], 1)).unwrap();
        assert_eq!(shape(&d, st), ["x", "", "[table]", "y"], "{kind:?}");
        assert_eq!([cell_text(&d, st, &[2], 0, 0), cell_text(&d, st, &[2], 0, 1), cell_text(&d, st, &[2], 1, 0)], ["", "", "g"], "{kind:?}");
        assert!(d.para(st, &to.path).is_some(), "{kind:?}: {to:?}");
    }
}

#[test]
fn a_range_from_a_cell_paragraph_to_the_end_of_a_table_nested_in_that_cell_removes_only_the_nested_table() {
    for kind in STORIES {
        let (mut d, st) = story_doc(kind, &["before", "after"]);
        put_table(&mut d, st, &[1], 1, 1, &["p"]);
        put_table(&mut d, st, &[1, 0, 0, 1], 1, 1, &["n"]);
        d.insert_block(st, &Path(vec![1, 0, 0, 2]), Block::Para(Paragraph::with_text("q", CharProps::default()))).unwrap();
        let to = d.delete_range(&at(st, &[1, 0, 0, 0], 1), &at(st, &[1, 0, 0, 1, 0, 0, 0], 1)).unwrap();
        assert_eq!(shape(&d, st), ["before", "[table]", "after"], "{kind:?}");
        let cell = d.container(st, &Path(vec![1, 0, 0, 0])).unwrap();
        let cell: Vec<String> = cell.iter().map(|b| b.as_para().map_or("[table]".to_string(), |p| p.text.clone())).collect();
        assert_eq!(cell, ["pq"], "{kind:?}");
        assert_eq!(to, at(st, &[1, 0, 0, 0], 1), "{kind:?}");
    }
}

#[test]
fn two_whole_tables_at_the_end_of_a_story_leave_one_empty_paragraph() {
    for kind in STORIES {
        for trailing in [true, false] {
            let (mut d, st) = story_doc(kind, &[""]);
            put_table(&mut d, st, &[0], 1, 2, &["a", "b"]);
            put_table(&mut d, st, &[1], 2, 1, &["c", "d"]);
            if !trailing {
                // A story that ends in a table (a hostile file).
                d.story_mut(st).unwrap().pop();
            }
            let to = d.delete_range(&at(st, &[0, 0, 0, 0], 0), &at(st, &[1, 1, 0, 0], 1)).unwrap();
            assert_eq!(shape(&d, st), [""], "{kind:?} trailing {trailing}");
            assert_eq!(to, at(st, &[0], 0), "{kind:?} trailing {trailing}");
        }
    }
}

/// Content controls pair their markers within one block list (a story, or a cell), so a
/// marker in a table never has its partner outside it: a control inside a table removed whole
/// goes with it, and one the range only enters keeps both markers (the control is emptied).
#[test]
fn removing_a_whole_table_keeps_a_control_the_range_only_partly_covers() {
    use crate::control::ContentControl;
    let start = || InlineObject::ControlStart { control: Box::new(ContentControl::default()) };
    for kind in STORIES {
        let (mut d, st) = story_doc(kind, &["before", "after"]);
        put_table(&mut d, st, &[1], 1, 1, &["c"]);
        // One control around "efo" in "before", one around the cell's text.
        d.insert_object(&at(st, &[0], 4), InlineObject::ControlEnd, &CharProps::default()).unwrap();
        let in_before = d.insert_object(&at(st, &[0], 1), start(), &CharProps::default()).unwrap();
        d.insert_object(&at(st, &[1, 0, 0, 0], 1), InlineObject::ControlEnd, &CharProps::default()).unwrap();
        d.insert_object(&at(st, &[1, 0, 0, 0], 0), start(), &CharProps::default()).unwrap();
        assert_eq!(d.control_ranges(st).len(), 2, "setup");
        let end = d.para(st, &Path(vec![1, 0, 0, 0])).unwrap().len();
        // From inside the first control to the end of the table.
        d.delete_range(&Pos { off: in_before.off + 1, ..in_before }, &at(st, &[1, 0, 0, 0], end)).unwrap();
        assert_eq!(shape(&d, st), ["b\u{FFFC}e\u{FFFC}after"], "{kind:?}: the table goes, the paragraphs join");
        let ranges = d.control_ranges(st);
        assert_eq!(ranges.len(), 1, "{kind:?}: {ranges:?}");
        assert!(ranges.iter().all(|r| r.start.path == Path::top(0) && r.end.path == Path::top(0)), "{kind:?}");
        let objects = d.para(st, &Path::top(0)).map_or(0, |p| p.objects.len());
        assert_eq!(objects, 2, "{kind:?}: no orphan markers left");
    }
}

#[test]
fn a_table_nested_deeper_than_the_paragraph_walk_is_never_removed_whole() {
    // The deepest nesting allowed, each table in the first cell of the one around it, ahead of
    // that cell's paragraph: the innermost paragraphs come first in the document but the
    // paragraph walk stops short.
    const { assert!(MAX_TABLE_DEPTH > crate::PARA_WALK_DEPTH) };
    let mut t = Table::new(1, 1, 200.0);
    if let Some(cell) = t.rows.get_mut(0).and_then(|r| r.cells.get_mut(0)) {
        cell.blocks = vec![para_block(Paragraph::with_text("deep", CharProps::default()))];
    }
    for _ in 1..MAX_TABLE_DEPTH {
        let mut outer = Table::new(1, 1, 200.0);
        if let Some(cell) = outer.rows.get_mut(0).and_then(|r| r.cells.get_mut(0)) {
            cell.blocks.insert(0, Arc::new(Block::Table(t)));
        }
        t = outer;
    }
    let mut d = doc(&["before", "after"]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(t)).unwrap();
    let first = d.para_paths(StoryRef::Body).into_iter().find(|p| p.0.first() == Some(&1)).unwrap();
    d.delete_range(&Pos { story: StoryRef::Body, path: first, off: 0 }, &Pos::body(2, 0)).unwrap();
    assert!(d.body.get(1).is_some_and(|b| b.as_table().is_some()), "a table with paragraphs the walk never saw was removed");
}

/// #12289: a leading bookmark moves the split back to zero. A new paragraph joined
/// to the original words must not get a second copy of the destination drop cap.
#[test]
fn pasting_before_a_bookmark_does_not_repeat_the_drop_cap() {
    let source = doc(&["First", "Second"]);
    for end in [0, "Second".len()] {
        let fragment = source.copy_range(&Pos::body(0, 0), &Pos::body(1, end));
        let mut d = doc(&["original"]);
        let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.props.drop_cap = Some(3);
        p.props.drop_cap_margin = Some(true);
        p.props.drop_cap_distance = Some(4.0);
        p.props.drop_cap_font = Some("Serif".into());
        p.props.keep_next = Some(true);
        let cap = p.props.clone();
        let caret = d.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "start".into() }, &CharProps::default()).unwrap();
        d.insert_fragment(&caret, &fragment).unwrap();

        assert_eq!(d.para_at(&Pos::body(0, 0)).unwrap().props, cap);
        let joined = d.para_at(&Pos::body(1, 0)).unwrap();
        assert_eq!(joined.text, format!("{}{}original", &"Second"[..end], crate::para::OBJ));
        if end == 0 {
            // A trailing paragraph break leaves the bookmarked paragraph untouched.
            assert_eq!(joined.props, cap);
        } else {
            assert_eq!(joined.props, ParaProps { keep_next: Some(true), ..Default::default() });
        }
    }
}

/// Whole paragraphs pasted at a caret with only bookmark starts before it go in front of them,
/// so the bookmarks stay with the paragraph's text; past any other mark or text, the paste goes
/// at the caret as before.
#[test]
fn pasted_paragraphs_leave_the_bookmarks_that_start_a_paragraph() {
    let obj = crate::para::OBJ.len_utf8();
    let start = |n: &str| InlineObject::BookmarkStart { name: n.into() };
    let end = |n: &str| InlineObject::BookmarkEnd { name: n.into() };
    let src = doc(&["new", "x"]);
    let f = src.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    // (marks at the start of "kept", caret offset, the paragraph each start ends up in)
    let cases: [(Vec<InlineObject>, usize, &[&str]); 4] = [
        (vec![start("a")], obj, &["kept"]),
        (vec![start("a"), start("b")], 2 * obj, &["kept", "kept"]),
        (vec![end("z"), start("a")], 2 * obj, &["new"]),
        (vec![start("a")], obj + 2, &["kenew"]),
    ];
    for (marks, off, want) in cases {
        let mut d = doc(&["first", "kept"]);
        let p = d.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        for (i, m) in marks.into_iter().enumerate() {
            p.insert_object(i * obj, m, &CharProps::default()).unwrap();
        }
        d.insert_fragment(&Pos::body(1, off), &f).unwrap();
        let mut got = Vec::new();
        for path in d.para_paths(StoryRef::Body) {
            let p = d.para(StoryRef::Body, &path).unwrap();
            let words = p.text.replace(crate::para::OBJ, "");
            got.extend(p.objects.iter().filter(|o| matches!(o, InlineObject::BookmarkStart { .. })).map(|_| words.clone()));
        }
        assert_eq!(got, want, "caret at {off}");
    }
    // The last pasted paragraph has words: they join the front of the paragraph, the bookmark
    // staying just before its own words.
    let two = doc(&["new", "more", "x"]).copy_range(&Pos::body(0, 0), &Pos::body(1, 4));
    let mut d = doc(&["first", "kept"]);
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().insert_object(0, start("a"), &CharProps::default()).unwrap();
    d.insert_fragment(&Pos::body(1, obj), &two).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(2)).unwrap();
    assert_eq!(p.text, format!("more{}kept", crate::para::OBJ));
    assert!(matches!(p.object_at(4), Some(InlineObject::BookmarkStart { .. })));
}
#[test]
fn adopting_a_document_renumbers_what_it_refers_to() {
    use crate::para::NoteKind;
    use crate::{Comment, Revision, RevisionKind};
    // Ours already has a footnote, a comment, a list and a revision with the ids the other's use.
    let mut ours = doc(&["ours"]);
    let our_note = ours.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text("our note", CharProps::default()))]);
    ours.comments.insert(0, Comment { part: our_note, ..Comment::default() });
    let our_list = Arc::make_mut(&mut ours.numbering).add_list(crate::numbering::ListKind::Bullet);
    ours.revisions.push(Revision { kind: RevisionKind::Insert, ..Revision::default() });

    let mut theirs = doc(&["theirs"]);
    let note = theirs.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text("their note", CharProps::default()))]);
    let said = theirs.add_part(PartKind::Comment, vec![para_block(Paragraph::with_text("their comment", CharProps::default()))]);
    theirs.comments.insert(0, Comment { author: "Them".into(), part: said, durable_id: Some("0A0B0C0D".into()), ..Comment::default() });
    let list = Arc::make_mut(&mut theirs.numbering).add_list(crate::numbering::ListKind::Bullet);
    assert_eq!(list, our_list);
    theirs.revisions.push(Revision { kind: RevisionKind::Delete, ..Revision::default() });
    let mut style = crate::styles::Style { id: "TheirList".into(), name: "Their List".into(), ..Default::default() };
    style.para.numbering = Some(crate::props::NumRef { num: list, level: 0 });
    Arc::make_mut(&mut theirs.styles).upsert(style);
    let p = theirs.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.props.numbering = Some(crate::props::NumRef { num: list, level: 0 });
    p.runs[0].props.del = Some(0);
    // An insertion naming a revision it doesn't have.
    p.runs[0].props.ins = Some(7);
    let props = p.props_of_char(0).clone();
    p.insert_object(0, InlineObject::NoteRef { kind: NoteKind::Footnote, id: note, custom: String::new() }, &props).unwrap();
    p.insert_object(0, InlineObject::CommentStart { id: 0 }, &props).unwrap();

    let frag = ours.adopt(theirs);
    let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
    let new_list = p.props.numbering.unwrap().num;
    assert_ne!(new_list, our_list);
    assert!(ours.numbering.num(new_list).is_some());
    assert_eq!(ours.styles.get("TheirList").and_then(|s| s.para.numbering).map(|n| n.num), Some(new_list));
    // Their deletion is their revision, after ours.
    let del = p.runs.iter().find_map(|r| r.props.del).unwrap();
    assert_eq!(ours.revisions.get(del as usize).map(|r| r.kind), Some(RevisionKind::Delete));
    assert!(p.runs.iter().all(|r| r.props.ins.is_none()));
    // Their note and comment come along under ids of their own.
    let (note_id, comment_id) = p.objects.iter().fold((None, None), |(n, c), o| match o {
        InlineObject::NoteRef { id, .. } => (Some(*id), c),
        InlineObject::CommentStart { id } => (n, Some(*id)),
        _ => (n, c),
    });
    let text = |id: u32| {
        ours.parts
            .get(&id)
            .map(|p| p.blocks.iter().map(|b| if let Block::Para(p) = &**b { p.text.clone() } else { String::new() }).collect::<String>())
    };
    assert_eq!(text(note_id.unwrap()).as_deref(), Some("their note"));
    let comment = ours.comments.get(&comment_id.unwrap()).unwrap();
    assert_eq!((comment.author.as_str(), text(comment.part).as_deref()), ("Them", Some("their comment")));
    // Its durable id is the other document's: the writer gives the copy one of its own.
    assert_eq!(comment.durable_id, None);
    assert_eq!(text(our_note).as_deref(), Some("our note"));
}

#[test]
fn a_kept_character_style_leaves_what_it_doesnt_set_to_the_paragraph_style() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut ours = doc(&["ours"]);
    let mut theirs = doc(&["theirs"]);
    theirs.styles = Arc::new(StyleSheet::empty());
    Arc::make_mut(&mut theirs.styles).default_chr = CharProps { size: Some(9.0), ..Default::default() };
    let big = CharProps { size: Some(20.0), ..Default::default() };
    Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Big".into(), name: "Big".into(), chr: big, ..Default::default() });
    Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Link".into(), name: "Link".into(), kind: StyleKind::Character, ..Default::default() });
    let p = theirs.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.props.style = Some("Big".into());
    p.runs[0].props.style = Some("Link".into());

    let frag = ours.adopt_with(theirs, true);
    let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
    assert_eq!(ours.styles.resolve_char(p.props.style.as_deref(), &p.runs[0].props).size, 20.0);
}

#[test]
fn kept_styles_renamed_on_adoption_are_renamed_in_list_levels_too() {
    use crate::styles::Style;
    let mut ours = doc(&["ours"]);
    Arc::make_mut(&mut ours.styles).upsert(Style { id: "Heading1".into(), name: "heading 1".into(), ..Default::default() });
    let mut theirs = doc(&["theirs"]);
    Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Heading1".into(), name: "heading 1".into(), ..Default::default() });
    let list = Arc::make_mut(&mut theirs.numbering).add_list(crate::numbering::ListKind::Numbered);
    let abs = theirs.numbering.nums.iter().find(|n| n.id == list).map(|n| n.abstract_id).unwrap();
    let a = Arc::make_mut(&mut theirs.numbering).abstracts.iter_mut().find(|a| a.id == abs).unwrap();
    a.levels[0].style = Some("Heading1".into());
    let level = a.levels[0].clone();
    Arc::make_mut(&mut theirs.numbering).nums.iter_mut().find(|n| n.id == list).unwrap().level_overrides.push((1, level));

    let before = ours.numbering.abstracts.len();
    ours.adopt_with(theirs, true);
    let copied = &ours.numbering.abstracts[before..];
    let styles: Vec<_> = copied
        .iter()
        .flat_map(|a| a.levels.iter())
        .chain(ours.numbering.nums.iter().flat_map(|n| n.level_overrides.iter().map(|(_, l)| l)))
        .filter_map(|l| l.style.clone())
        .collect();
    assert_eq!(styles.len(), 2, "{styles:?}");
    for st in &styles {
        assert_ne!(st, "Heading1");
        assert!(ours.styles.get(st).is_some(), "{st}");
    }
}

#[test]
fn an_adopted_section_breaks_tracked_change_names_its_revision() {
    use crate::{Revision, RevisionKind, SectionProps};
    let mut ours = doc(&["ours"]);
    ours.revisions.push(Revision { kind: RevisionKind::Insert, ..Revision::default() });
    let mut theirs = doc(&["theirs"]);
    theirs.revisions.push(Revision { kind: RevisionKind::Format, ..Revision::default() });
    let p = theirs.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.section = Some(Box::new(SectionProps { fmt_change: crate::props::PropChange::boxed(0, SectionProps::default()), ..SectionProps::default() }));

    let frag = ours.adopt(theirs);
    let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
    let rev = p.section.as_ref().and_then(|s| s.fmt_change.as_ref()).map(|c| c.rev);
    assert_eq!(rev.and_then(|r| ours.revisions.get(r as usize)).map(|r| r.kind), Some(RevisionKind::Format));
}

#[test]
fn an_adopted_tracked_format_change_keeps_its_old_styles_and_list() {
    use crate::props::{NumRef, ParaProps, PropChange};
    use crate::{Revision, RevisionKind};
    for keep in [false, true] {
        let mut ours = doc(&["ours"]);
        let our_list = Arc::make_mut(&mut ours.numbering).add_list(crate::numbering::ListKind::Bullet);
        let mut theirs = doc(&["theirs"]);
        theirs.revisions.push(Revision { kind: RevisionKind::Format, ..Revision::default() });
        let list = Arc::make_mut(&mut theirs.numbering).add_list(crate::numbering::ListKind::Bullet);
        assert_eq!(list, our_list);
        let p = theirs.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        // Live and old props name the same styles (ours has them too) and their list.
        p.props.style = Some("Quote".into());
        p.props.numbering = Some(NumRef { num: list, level: 0 });
        let old = ParaProps { style: Some("Quote".into()), numbering: Some(NumRef { num: list, level: 0 }), ..ParaProps::default() };
        p.props.fmt_change = PropChange::boxed(0, old);
        p.runs[0].props.style = Some("Strong".into());
        p.runs[0].props.fmt_change = PropChange::boxed(0, CharProps { style: Some("Strong".into()), ..CharProps::default() });

        let frag = ours.adopt_with(theirs, keep);
        let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
        let old = &p.props.fmt_change.as_ref().unwrap().old;
        assert_eq!((&old.style, old.numbering), (&p.props.style, p.props.numbering), "keep_styles {keep}");
        assert_ne!(old.numbering.map(|n| n.num), Some(our_list));
        let run = &p.runs[0].props;
        assert_eq!(run.fmt_change.as_ref().unwrap().old.style, run.style, "keep_styles {keep}");
    }
}

#[test]
fn adopted_styles_never_become_our_defaults() {
    use crate::styles::{Style, StyleKind};
    for keep in [false, true] {
        let mut ours = doc(&["ours"]);
        let mut theirs = doc(&["theirs"]);
        // A localized default character style, and one whose id we have too.
        Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Absatz".into(), kind: StyleKind::Character, default: true, ..Default::default() });
        Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Strong".into(), kind: StyleKind::Character, default: true, ..Default::default() });
        ours.adopt_with(theirs, keep);
        assert!(ours.styles.styles.iter().all(|s| !s.default), "keep_styles {keep}");
    }
}

#[test]
fn adopted_permission_ranges_keep_ids_of_their_own() {
    let perm = |id, editor: &str| InlineObject::PermStart { id, group: String::new(), editor: editor.into() };
    let mut ours = doc(&["ours"]);
    ours.insert_object(&Pos::body(0, 4), InlineObject::PermEnd { id: 0 }, &CharProps::default()).unwrap();
    ours.insert_object(&Pos::body(0, 0), perm(0, "us"), &CharProps::default()).unwrap();
    // Theirs: a closed range and one left open, numbered from 0 like ours.
    let mut theirs = doc(&["theirs"]);
    theirs.insert_object(&Pos::body(0, 6), perm(1, "them"), &CharProps::default()).unwrap();
    theirs.insert_object(&Pos::body(0, 6), InlineObject::PermEnd { id: 0 }, &CharProps::default()).unwrap();
    theirs.insert_object(&Pos::body(0, 0), perm(0, "them"), &CharProps::default()).unwrap();

    let frag = ours.adopt(theirs);
    let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
    let ids: Vec<u32> = p
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::PermStart { id, .. } | InlineObject::PermEnd { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(!ids.contains(&0), "{ids:?}");
    assert_eq!(ids[0], ids[1], "a range's start and end still pair: {ids:?}");
    assert_ne!(ids[1], ids[2]);
}

#[test]
fn an_adopted_notes_text_box_gets_a_story_of_its_own() {
    use crate::para::NoteKind;
    // Ours has a text box under the id their note's text box has.
    let mut ours = doc(&["ours"]);
    ours.add_part(PartKind::Footnote, Vec::new());
    let our_box = text_box(&mut ours, &Pos::body(0, 0), "our box");
    let mut theirs = doc(&["theirs"]);
    let note = theirs.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text("note", CharProps::default()))]);
    let their_box = theirs.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("their box", CharProps::default()))]);
    assert_eq!(their_box, our_box);
    theirs
        .insert_object(&Pos { story: StoryRef::Part(note), path: Path::top(0), off: 0 }, box_shape(Some(their_box)), &CharProps::default())
        .unwrap();
    theirs
        .insert_object(&Pos::body(0, 0), InlineObject::NoteRef { kind: NoteKind::Footnote, id: note, custom: String::new() }, &CharProps::default())
        .unwrap();

    let blocks = ours.adopt(theirs).blocks;
    let Some(Block::Para(p)) = blocks.first() else { panic!() };
    let new_note = p.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).unwrap();
    let story = ours.parts[&new_note]
        .blocks
        .iter()
        .find_map(|b| if let Block::Para(p) = &**b { p.objects.iter().find_map(|o| o.text_boxes().first().copied()) } else { None })
        .unwrap();
    assert_ne!(story, our_box);
    let part = &ours.parts[&story];
    assert_eq!(part.kind, PartKind::TextBox);
    assert!(matches!(part.blocks.first().map(|b| &**b), Some(Block::Para(p)) if p.text == "their box"));
}

#[test]
fn adopted_style_tracked_revisions_remap_offset_and_author() {
    use crate::props::{CharProps, ParaProps, PropChange};
    use crate::styles::{Style, StyleKind};
    use crate::{Revision, RevisionKind};

    for keep in [false, true] {
        let mut ours = doc(&["ours"]);
        ours.revisions.push(Revision {
            author: "Alice".into(),
            kind: RevisionKind::Format,
            date: "2026-01-01T00:00:00Z".into(),
            move_name: None,
            date_utc: None,
        });

        let mut theirs = doc(&["theirs"]);
        theirs.revisions.push(Revision {
            author: "Bob".into(),
            kind: RevisionKind::Format,
            date: "2026-02-02T00:00:00Z".into(),
            move_name: None,
            date_utc: None,
        });

        Arc::make_mut(&mut theirs.styles).upsert(Style {
            id: "CustomCallout".into(),
            name: "Custom Callout".into(),
            kind: StyleKind::Paragraph,
            para: ParaProps { fmt_change: PropChange::boxed(0, ParaProps { space_after: Some(12.0), ..Default::default() }), ..Default::default() },
            chr: CharProps { fmt_change: PropChange::boxed(0, CharProps { bold: Some(true), ..Default::default() }), ..Default::default() },
            ..Default::default()
        });

        ours.adopt_with(theirs, keep);

        let adopted_style = ours.styles.get("CustomCallout").expect("adopted style must exist");
        let para_chg = adopted_style.para.fmt_change.as_ref().expect("para fmt_change preserved");
        let chr_chg = adopted_style.chr.fmt_change.as_ref().expect("chr fmt_change preserved");

        // Offset 0 in theirs must now point to rev 1 in ours ("Bob"), not rev 0 ("Alice").
        assert_eq!(para_chg.rev, 1);
        assert_eq!(chr_chg.rev, 1);
        assert_eq!(ours.revisions[para_chg.rev as usize].author, "Bob");
        assert_eq!(ours.revisions[chr_chg.rev as usize].author, "Bob");
    }
}

#[test]
fn adopted_style_out_of_range_revisions_are_dropped() {
    use crate::props::{CharProps, ParaProps, PropChange};
    use crate::styles::{Style, StyleKind};
    use crate::{Revision, RevisionKind};

    let mut ours = doc(&["ours"]);
    ours.revisions.push(Revision {
        author: "Alice".into(),
        kind: RevisionKind::Format,
        date: "2026-01-01T00:00:00Z".into(),
        move_name: None,
        date_utc: None,
    });

    let mut theirs = doc(&["theirs"]);
    // Theirs has NO revisions, so rev 0 or 99 is out of range.
    Arc::make_mut(&mut theirs.styles).upsert(Style {
        id: "InvalidRevStyle".into(),
        name: "Invalid Rev Style".into(),
        kind: StyleKind::Paragraph,
        para: ParaProps { fmt_change: PropChange::boxed(99, ParaProps::default()), ..Default::default() },
        chr: CharProps { fmt_change: PropChange::boxed(0, CharProps::default()), ..Default::default() },
        ..Default::default()
    });

    ours.adopt(theirs);

    let adopted = ours.styles.get("InvalidRevStyle").expect("adopted style exists");
    assert!(adopted.para.fmt_change.is_none(), "out-of-range para revision must be dropped");
    assert!(adopted.chr.fmt_change.is_none(), "out-of-range chr revision must be dropped");
}

#[test]
fn adopted_style_rejection_baseline_gets_source_defaults() {
    use crate::props::{Align, CharProps, ParaProps, PropChange};
    use crate::styles::{Style, StyleKind};
    use crate::{Revision, RevisionKind};

    let mut ours = doc(&["ours"]);
    ours.revisions.push(Revision {
        author: "Alice".into(),
        kind: RevisionKind::Format,
        date: "2026-01-01T00:00:00Z".into(),
        move_name: None,
        date_utc: None,
    });

    let mut theirs = doc(&["theirs"]);
    {
        let styles = Arc::make_mut(&mut theirs.styles);
        styles.default_chr.font = Some("Source Serif".into());
        styles.default_chr.size = Some(15.0);
        styles.default_para.space_after = Some(11.0);
    }
    theirs.revisions.push(Revision {
        author: "Bob".into(),
        kind: RevisionKind::Format,
        date: "2026-02-02T00:00:00Z".into(),
        move_name: None,
        date_utc: None,
    });
    Arc::make_mut(&mut theirs.styles).upsert(Style {
        id: "ImportedQuote".into(),
        name: "Imported Quote".into(),
        kind: StyleKind::Paragraph,
        para: ParaProps {
            align: Some(Align::Right),
            fmt_change: PropChange::boxed(0, ParaProps { align: Some(Align::Left), ..Default::default() }),
            ..Default::default()
        },
        chr: CharProps {
            bold: Some(true),
            fmt_change: PropChange::boxed(0, CharProps { italic: Some(true), ..Default::default() }),
            ..Default::default()
        },
        para_change: PropChange::boxed(0, ParaProps { align: Some(Align::Center), ..Default::default() }),
        chr_change: PropChange::boxed(0, CharProps { underline: Some(crate::props::Underline::Single), ..Default::default() }),
        ..Default::default()
    });

    ours.adopt_with(theirs, true);

    let st = ours.styles.get("ImportedQuote").expect("adopted style exists");
    let chr = st.chr.fmt_change.as_ref().expect("chr change kept").old.clone();
    assert_eq!(chr.font.as_deref(), Some("Source Serif"), "old run properties keep the source defaults");
    assert_eq!(chr.size, Some(15.0));
    assert_eq!(chr.italic, Some(true), "old values keep their own formatting");
    let para = st.para.fmt_change.as_ref().expect("para change kept").old.clone();
    assert_eq!(para.space_after, Some(11.0), "old paragraph properties keep the source defaults");
    assert_eq!(para.align, Some(Align::Left));
    let top_chr = st.chr_change.as_ref().expect("top-level chr_change kept").old.clone();
    assert_eq!(top_chr.font.as_deref(), Some("Source Serif"), "top-level chr_change baseline keeps source defaults");
    assert_eq!(top_chr.size, Some(15.0));
    assert_eq!(top_chr.underline, Some(crate::props::Underline::Single));
    let top_para = st.para_change.as_ref().expect("top-level para_change kept").old.clone();
    assert_eq!(top_para.space_after, Some(11.0), "top-level para_change baseline keeps source defaults");
    assert_eq!(top_para.align, Some(Align::Center));
}

#[test]
fn media_of_blocks_collects_graphic_and_group_images() {
    let mut d = doc(&["test"]);
    d.media.insert("graphic_img.png".into(), Arc::new(vec![1, 2, 3]));
    d.media.insert("group_img.png".into(), Arc::new(vec![4, 5, 6]));

    let graphic = crate::graphic::Graphic {
        kind: crate::graphic::GraphicKind::Diagram,
        items: vec![crate::graphic::GraphicItem::Image { rect: [0.0, 0.0, 10.0, 10.0], media: "graphic_img.png".into() }],
        ..Default::default()
    };
    let group = InlineObject::Group {
        w: 50.0,
        h: 50.0,
        float: Default::default(),
        ch_w: 50.0,
        ch_h: 50.0,
        canvas: None,
        children: vec![crate::para::GroupChild {
            x: 0.0,
            y: 0.0,
            obj: InlineObject::Image {
                media: "group_img.png".into(),
                w: 10.0,
                h: 10.0,
                alt: String::new(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
        }],
    };
    let mut p = Paragraph::with_text(&crate::para::OBJ.to_string(), CharProps::default());
    p.objects.push(InlineObject::Graphic { w: 100.0, h: 100.0, float: Default::default(), alt: String::new(), graphic: Arc::new(graphic) });
    p.objects.push(group);
    let blocks = vec![Block::Para(p)];
    let collected = d.media_of_blocks(&blocks);
    assert!(collected.contains_key("graphic_img.png"));
    assert!(collected.contains_key("group_img.png"));
}

#[test]
fn insert_fragment_remaps_conflicting_media_keys() {
    let mut d = doc(&["destination"]);
    d.media.insert("image1.png".into(), Arc::new(vec![1, 1, 1]));

    let mut frag_media = std::collections::BTreeMap::new();
    frag_media.insert("image1.png".into(), Arc::new(vec![2, 2, 2]));

    let mut p = Paragraph::with_text(&crate::para::OBJ.to_string(), CharProps::default());
    p.objects.push(InlineObject::Image {
        media: "image1.png".into(),
        w: 10.0,
        h: 10.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    });
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), frag_media);

    let pos = Pos::body(0, 0);
    d.insert_fragment(&pos, &frag).unwrap();
    // The original destination media is preserved.
    assert_eq!(d.media["image1.png"].as_slice(), &[1, 1, 1]);
    // A second media key was created for the conflicting fragment media.
    assert_eq!(d.media.len(), 2);
    let other_key = d.media.keys().find(|k| k.as_str() != "image1.png").unwrap();
    assert_eq!(d.media[other_key].as_slice(), &[2, 2, 2]);
    // The inserted paragraph references the remapped key.
    let para = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    let remapped = para.objects.iter().find_map(|o| if let InlineObject::Image { media, .. } = o { Some(media.as_str()) } else { None }).unwrap();
    assert_eq!(remapped, other_key);
}

#[test]
fn adopt_fragment_copies_and_remaps_conflicting_media_in_blocks_and_text_boxes() {
    let mut d = doc(&["destination"]);
    d.media.insert("image1.png".into(), Arc::new(vec![1, 1, 1]));

    let mut frag_media = std::collections::BTreeMap::new();
    frag_media.insert("image1.png".into(), Arc::new(vec![2, 2, 2]));
    frag_media.insert("missing.png".into(), Arc::new(vec![3, 3, 3]));

    let img = |key: &str| InlineObject::Image {
        media: key.into(),
        w: 10.0,
        h: 10.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };

    let mut tb_para = Paragraph::with_text(&crate::para::OBJ.to_string(), CharProps::default());
    tb_para.objects.push(img("image1.png"));
    let mut parts = std::collections::BTreeMap::new();
    parts.insert(7, Part { kind: PartKind::TextBox, blocks: vec![para_block(tb_para)], body: Default::default() });

    let mut top_para = Paragraph::with_text(&format!("{}{}", crate::para::OBJ, crate::para::OBJ), CharProps::default());
    top_para.objects.push(img("missing.png"));
    top_para.objects.push(InlineObject::Shape {
        kind: crate::para::ShapeKind::TextBox,
        w: 40.0,
        h: 40.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(7),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    });
    let frag = Fragment::new(vec![Block::Para(top_para)], parts, frag_media);

    let adopted = d.adopt_fragment(&frag);
    assert_eq!(d.media["image1.png"].as_slice(), &[1, 1, 1]);
    assert_eq!(d.media["missing.png"].as_slice(), &[3, 3, 3]);
    let remapped_key = d.media.keys().find(|k| k.as_str() != "image1.png" && k.as_str() != "missing.png").unwrap();
    assert_eq!(d.media[remapped_key].as_slice(), &[2, 2, 2]);

    let adopted_para = adopted[0].as_para().unwrap();
    assert!(matches!(&adopted_para.objects[0], InlineObject::Image { media, .. } if media == "missing.png"));
    let adopted_tb_id = adopted_para.objects[1].text_box().unwrap();
    let adopted_tb_para = d.parts[&adopted_tb_id].blocks[0].as_para().unwrap();
    assert!(matches!(&adopted_tb_para.objects[0], InlineObject::Image { media, .. } if media == remapped_key));
}

/// #6788: splitting a paragraph after its first letters leaves the drop cap on the first
/// paragraph only; the new one (also when it is empty) is plain. A split at offset 0 is unchanged.
#[test]
fn split_paragraph_keeps_the_drop_cap_on_the_first_paragraph_only() {
    let drop_cap = |d: &Document, i: usize| {
        let p = d.body.get(i).and_then(|b| b.as_para()).map(|p| p.props.clone()).unwrap_or_default();
        (p.drop_cap, p.drop_cap_margin, p.drop_cap_distance, p.drop_cap_font)
    };
    let capped = |text: &str| {
        let mut d = doc(&[text]);
        if let Ok(p) = d.para_mut(StoryRef::Body, &Path::top(0)) {
            p.props.drop_cap = Some(3);
            p.props.drop_cap_margin = Some(true);
            p.props.drop_cap_distance = Some(4.0);
            p.props.drop_cap_font = Some("Serif".into());
        }
        d
    };
    let cap = (Some(3), Some(true), Some(4.0), Some("Serif".to_string()));
    let plain = (None, None, None, None);

    let mut d = capped("Sugar and knowledge");
    d.split_paragraph(&Pos::body(0, 10)).unwrap();
    assert_eq!((drop_cap(&d, 0), drop_cap(&d, 1)), (cap.clone(), plain.clone()));

    let mut d = capped("Sugar");
    d.split_paragraph(&Pos::body(0, 5)).unwrap();
    assert_eq!((drop_cap(&d, 0), drop_cap(&d, 1)), (cap.clone(), plain.clone()));

    // At offset 0 nothing changes: both paragraphs keep the properties, as before.
    let mut d = capped("Sugar");
    d.split_paragraph(&Pos::body(0, 0)).unwrap();
    assert_eq!((drop_cap(&d, 0), drop_cap(&d, 1)), (cap.clone(), cap));
}

/// #6900: `adopt_lists` maps another document's list references onto this document's lists: a
/// list with the same definition takes this document's id, one this document lacks is copied in
/// with a fresh id (its definition reused when there is one), and a reference to no list of the
/// other document names none. Paragraphs in tables are mapped too.
#[test]
fn adopted_list_references_name_lists_of_this_document() {
    use crate::numbering::{ListKind, Numbering};
    let mut here = doc(&["a"]);
    let numbered_here = std::sync::Arc::make_mut(&mut here.numbering).add_list(ListKind::Numbered);
    let mut src = Numbering::default();
    let bullets = src.add_list(ListKind::Bullet);
    let numbered = src.add_list(ListKind::Numbered);
    assert_ne!(numbered, numbered_here, "the other document numbers its lists differently");
    let para = |num: u32| {
        let mut p = Paragraph::with_text("x", Default::default());
        p.props.numbering = Some(crate::props::NumRef { num, level: 0 });
        p
    };
    let mut table = Table::new(1, 1, 100.0);
    table.rows[0].cells[0].blocks = vec![crate::para_block(para(numbered))];
    let mut blocks =
        vec![crate::para_block(para(numbered)), crate::para_block(para(bullets)), crate::para_block(para(77)), Arc::new(Block::Table(table))];
    here.adopt_lists(&src, &mut blocks);
    let num = |b: &Block| match b {
        Block::Para(p) => p.props.numbering.map(|n| n.num),
        Block::Table(t) => t.rows[0].cells[0].blocks[0].as_para().and_then(|p| p.props.numbering).map(|n| n.num),
    };
    assert_eq!(num(&blocks[0]), Some(numbered_here), "the same definition: this document's list");
    assert_eq!(num(&blocks[3]), Some(numbered_here), "in a table too");
    let copied = num(&blocks[1]).unwrap();
    assert!(copied != numbered_here && copied != 0, "bullets this document lacks are copied in");
    assert!(here.numbering.level(copied, 0).is_some_and(|l| l.text == src.level(bullets, 0).map(|l| l.text.clone()).unwrap_or_default()));
    assert_eq!(num(&blocks[2]), Some(0), "a list the other document doesn't have: none");
}

/// #6921 review: two lists of the other document with one definition stay two lists here, so the
/// second restarts its numbers; a copy takes a free id when the largest one is taken; and a list
/// whose definition the other document lacks names no list, not this document's definition of
/// that id.
#[test]
fn adopted_lists_stay_apart_take_free_ids_and_keep_a_missing_definition_missing() {
    use crate::numbering::{ListKind, Num, Numbering};
    let para = |num: u32| {
        let mut p = Paragraph::with_text("x", Default::default());
        p.props.numbering = Some(crate::props::NumRef { num, level: 0 });
        crate::para_block(p)
    };
    let nums = |blocks: &[Arc<Block>]| blocks.iter().map(|b| b.as_para().and_then(|p| p.props.numbering).map_or(0, |n| n.num)).collect::<Vec<_>>();

    // Two numbered lists there, one numbered list here with the same definition.
    let mut here = doc(&["a"]);
    let mine = Arc::make_mut(&mut here.numbering).add_list(ListKind::Numbered);
    let mut src = Numbering::default();
    let first = src.add_list(ListKind::Numbered);
    let second = src.add_list(ListKind::Numbered);
    let mut blocks = vec![para(first), para(second)];
    here.adopt_lists(&src, &mut blocks);
    let got = nums(&blocks);
    assert_eq!(got[0], mine, "the list of the same id and definition");
    assert!(got[1] != got[0] && got[1] != 0, "the second list stays a list of its own: {got:?}");

    // The largest list id is taken here: the copy takes a free one, not a duplicate.
    let mut here = doc(&["a"]);
    let n = Arc::make_mut(&mut here.numbering);
    let bullets = n.add_list(ListKind::Bullet);
    let abstract_id = n.num(bullets).map(|m| m.abstract_id).unwrap();
    n.nums.push(Num { id: u32::MAX, abstract_id, ..Default::default() });
    let mut src = Numbering::default();
    let numbered = src.add_list(ListKind::Numbered);
    let mut blocks = vec![para(numbered)];
    here.adopt_lists(&src, &mut blocks);
    let copied = nums(&blocks)[0];
    assert!(copied != 0 && copied != u32::MAX && copied != bullets, "a free id: {copied}");
    assert_eq!(here.numbering.nums.iter().filter(|m| m.id == copied).count(), 1, "one list of that id");
    assert!(here.numbering.level(copied, 0).is_some_and(|l| l.text == src.level(numbered, 0).map(|l| l.text.clone()).unwrap_or_default()));

    // A list there names a definition that isn't there; here that id is a bullet definition.
    let mut here = doc(&["a"]);
    let bullets = Arc::make_mut(&mut here.numbering).add_list(ListKind::Bullet);
    let missing = here.numbering.num(bullets).map(|m| m.abstract_id).unwrap();
    let mut src = Numbering::default();
    src.nums.push(Num { id: 7, abstract_id: missing, ..Default::default() });
    assert!(src.abstracts.iter().all(|a| a.id != missing));
    let mut blocks = vec![para(7)];
    here.adopt_lists(&src, &mut blocks);
    assert_eq!(nums(&blocks), [0], "no list, not this document's bullets");
}

/// #5906: Copying a range spanning from inside a table to an outside paragraph preserves the table.
#[test]
fn copy_range_preserves_table_structure_across_blocks() {
    let mut d = Document::new();
    let mut t = Table::new(2, 2, 200.0);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("A1", CharProps::default()))];
    t.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("B1", CharProps::default()))];
    t.rows[1].cells[0].blocks = vec![para_block(Paragraph::with_text("A2", CharProps::default()))];
    t.rows[1].cells[1].blocks = vec![para_block(Paragraph::with_text("B2", CharProps::default()))];
    d.body = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::with_text("Trailing", CharProps::default())))];
    let start = d.start_of(StoryRef::Body);
    let end = d.end_of(StoryRef::Body);
    let frag = d.copy_range(&start, &end);
    assert_eq!(frag.blocks.len(), 2, "expected table and trailing paragraph, got {:?}", frag.blocks);
    let Block::Table(tbl) = &frag.blocks[0] else { panic!("first block should be Table") };
    assert_eq!(tbl.rows.len(), 2, "copied table row count");
    assert_eq!(tbl.cols(), 2, "copied table col count");
    let c00 = tbl.rows[0].cells[0].blocks.first().and_then(|b| match &**b {
        Block::Para(p) => Some(p.text.as_str()),
        _ => None,
    });
    assert_eq!(c00, Some("A1"), "cell (0, 0) text");
    let Block::Para(trail) = &frag.blocks[1] else { panic!("second block should be Para") };
    assert_eq!(trail.text.as_str(), "Trailing");
}

/// #5906: Copying a range enclosing a table between paragraphs preserves the table block.
#[test]
fn copy_range_preserves_table_between_paragraphs() {
    let mut d = Document::new();
    let mut t = Table::new(2, 2, 200.0);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("A1", CharProps::default()))];
    t.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("B1", CharProps::default()))];
    t.rows[1].cells[0].blocks = vec![para_block(Paragraph::with_text("A2", CharProps::default()))];
    t.rows[1].cells[1].blocks = vec![para_block(Paragraph::with_text("B2", CharProps::default()))];
    d.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Intro", CharProps::default()))),
        Arc::new(Block::Table(t)),
        Arc::new(Block::Para(Paragraph::with_text("Outro", CharProps::default()))),
    ];
    let start = Pos { story: StoryRef::Body, path: Path(vec![0]), off: 0 };
    let end = d.end_of(StoryRef::Body);
    let frag = d.copy_range(&start, &end);
    assert_eq!(frag.blocks.len(), 3, "expected intro, table, and outro, got {:?}", frag.blocks);
    assert!(matches!(&frag.blocks[0], Block::Para(p) if p.text == "Intro"));
    let Block::Table(tbl) = &frag.blocks[1] else { panic!("second block should be Table") };
    assert_eq!(tbl.rows.len(), 2, "copied table row count");
    assert_eq!(tbl.cols(), 2, "copied table col count");
    assert!(matches!(&frag.blocks[2], Block::Para(p) if p.text == "Outro"));
}

/// #5906: Copy range across cells inside a table preserves all traversed paragraphs in linear order.
#[test]
fn copy_range_linear_cross_cells_preserves_all_traversed_paragraphs() {
    let mut d = Document::new();
    let mut t = Table::new(3, 3, 300.0);
    for (r, row) in t.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = vec![para_block(Paragraph::with_text(&format!("R{r}C{c}"), CharProps::default()))];
        }
    }
    d.body = vec![Arc::new(Block::Table(t))];
    // Start at (0, 1) offset 1 ("0C1"), end at (1, 1) offset 3 ("R1C")
    let a = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 1, 0]), off: 1 };
    let b = Pos { story: StoryRef::Body, path: Path(vec![0, 1, 1, 0]), off: 3 };
    let frag = d.copy_range(&a, &b);
    assert_eq!(frag.blocks.len(), 4, "all 4 traversed cells in linear order");
    let texts: Vec<&str> = frag
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Para(p) => Some(p.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["0C1", "R0C2", "R1C0", "R1C"]);
}

/// #5906: Copy range from paragraph before table into non-corner cell preserves all traversed text in linear order.
#[test]
fn copy_range_from_para_before_table_to_non_corner_cell() {
    let mut d = Document::new();
    let mut t = Table::new(3, 3, 300.0);
    for (r, row) in t.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = vec![para_block(Paragraph::with_text(&format!("R{r}C{c}"), CharProps::default()))];
        }
    }
    d.body = vec![Arc::new(Block::Para(Paragraph::with_text("LeadingText", CharProps::default()))), Arc::new(Block::Table(t))];
    let a = Pos { story: StoryRef::Body, path: Path(vec![0]), off: 7 };
    let b = Pos { story: StoryRef::Body, path: Path(vec![1, 1, 1, 0]), off: 3 };
    let frag = d.copy_range(&a, &b);
    let texts: Vec<&str> = frag
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Para(p) => Some(p.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["Text", "R0C0", "R0C1", "R0C2", "R1C0", "R1C"]);
}

/// #5906: Copy range from non-corner cell into following paragraph preserves all traversed text in linear order.
#[test]
fn copy_range_from_cell_into_para_after_table() {
    let mut d = Document::new();
    let mut t = Table::new(2, 2, 200.0);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("Hello", CharProps::default()))];
    t.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("World", CharProps::default()))];
    t.rows[1].cells[0].blocks = vec![para_block(Paragraph::with_text("Foo", CharProps::default()))];
    t.rows[1].cells[1].blocks = vec![para_block(Paragraph::with_text("Bar", CharProps::default()))];
    d.body = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::with_text("Trailing", CharProps::default())))];
    let a = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 1, 0]), off: 1 };
    let b = Pos { story: StoryRef::Body, path: Path(vec![1]), off: 5 };
    let frag = d.copy_range(&a, &b);
    let texts: Vec<&str> = frag
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Para(p) => Some(p.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["orld", "Foo", "Bar", "Trail"]);
}

#[test]
fn inserting_a_document_relinks_cell_backgrounds() {
    use crate::props::{CellPicture, CellProps, PropChange};
    use crate::{Revision, RevisionKind};

    let (mut src, mut dst) = (doc(&["source"]), doc(&["destination"]));
    let picture = |doc: &mut Document, bytes: &[u8]| {
        let media = doc.add_media(bytes.to_vec(), "png");
        Some(Box::new(CellPicture { media, ..Default::default() }))
    };
    let mut outer = Table::new(1, 1, 100.0);
    let cell = &mut outer.rows[0].cells[0];
    cell.props.picture = picture(&mut src, b"current");
    src.revisions.push(Revision { kind: RevisionKind::Format, ..Revision::default() });
    let old = CellProps { picture: picture(&mut src, b"previous"), ..Default::default() };
    cell.props.fmt_change = PropChange::boxed(0, old);
    let mut nested = Table::new(1, 1, 50.0);
    nested.rows[0].cells[0].props.picture = picture(&mut src, b"nested");
    cell.blocks.insert(0, Arc::new(Block::Table(nested)));
    src.insert_block(StoryRef::Body, &Path::top(0), Block::Table(outer)).unwrap();
    for bytes in [b"one", b"two", b"abc"] {
        dst.add_media(bytes.to_vec(), "png");
    }

    let fragment = dst.adopt(src);
    dst.insert_fragment(&Pos::body(0, 0), &fragment).unwrap();
    let cell = &dst.body.iter().find_map(|b| b.as_table()).unwrap().rows[0].cells[0];
    let previous = &cell.props.fmt_change.as_ref().unwrap().old;
    let nested = &cell.blocks[0].as_table().unwrap().rows[0].cells[0].props;
    for (props, expected) in [(&cell.props, "current"), (previous, "previous"), (nested, "nested")] {
        assert_eq!(dst.media[&props.picture.as_ref().unwrap().media].as_slice(), expected.as_bytes());
    }
}

/// Cell backgrounds (in a nested table, a text box and a tracked change) come with a copy, under
/// new keys where the other document already uses theirs for something else.
#[test]
fn copied_cell_backgrounds_bring_their_pictures() {
    use crate::props::{CellPicture, CellProps, PropChange};
    let picture = |key: &str| CellProps { picture: Some(Box::new(CellPicture { media: key.into(), ..Default::default() })), ..Default::default() };
    let table = |props: CellProps| {
        let mut t = Table::new(1, 1, 100.0);
        t.rows[0].cells[0].props = props;
        t
    };
    let (mut src, mut dst) = (doc(&["x"]), doc(&["y"]));
    for key in ["nested", "boxed", "tracked"] {
        src.media.insert(key.into(), Arc::new(key.into()));
        dst.media.insert(key.into(), Arc::new(b"other".to_vec()));
    }
    let change = |old| CellProps { fmt_change: PropChange::boxed(0, old), ..Default::default() };
    src.insert_block(StoryRef::Body, &Path::top(0), Block::Table(table(change(change(picture("tracked")))))).unwrap();
    let id = text_box(&mut src, &Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 }, "box");
    src.parts.get_mut(&id).unwrap().blocks.insert(0, Arc::new(Block::Table(table(picture("boxed")))));
    src.table_mut(StoryRef::Body, &Path::top(0)).unwrap().rows[0].cells[0].blocks.insert(0, Arc::new(Block::Table(table(picture("nested")))));

    let copy = src.copy_block(StoryRef::Body, &Path::top(0)).unwrap();
    dst.insert_fragment(&Pos { story: StoryRef::Body, path: Path::top(0), off: 0 }, &copy).unwrap();

    let cell = &dst.body.iter().find_map(|b| b.as_table()).unwrap().rows[0].cells[0];
    let tracked = &cell.props.fmt_change.as_ref().unwrap().old.fmt_change.as_ref().unwrap().old;
    let nested = &cell.blocks[0].as_table().unwrap().rows[0].cells[0].props;
    let boxed = &dst.parts.values().find_map(|p| p.blocks[0].as_table()).unwrap().rows[0].cells[0].props;
    for (props, bytes) in [(nested, "nested"), (boxed, "boxed"), (tracked, "tracked")] {
        assert_eq!(dst.media[&props.picture.as_ref().unwrap().media].as_slice(), bytes.as_bytes(), "{bytes}");
    }
}

/// Pasting keeps bookmark names unique against non-deleted markers in the destination, preserves
/// a half-bookmark when the destination holds its matching partner (partial cut + paste back),
/// drops unmatched halves otherwise, and matches bookmark names with exact casing.
#[test]
fn insert_fragment_reconciles_bookmark_markers_against_live_destination() {
    let live_counts = |d: &Document, name: &str| -> (usize, usize) {
        let mut starts = 0;
        let mut ends = 0;
        for st in d.shown_stories() {
            for path in d.para_paths(st) {
                let Some(p) = d.para(st, &path) else { continue };
                let mut runs = p.run_ranges().peekable();
                for (off, o) in p.objects_with_offsets() {
                    while runs.next_if(|(r, _)| r.end <= off).is_some() {}
                    if runs.peek().is_some_and(|(_, props)| props.del.is_some()) {
                        continue;
                    }
                    match o {
                        InlineObject::BookmarkStart { name: n } if n == name => starts += 1,
                        InlineObject::BookmarkEnd { name: n } if n == name => ends += 1,
                        _ => {}
                    }
                }
            }
        }
        (starts, ends)
    };
    let all_counts = |d: &Document, name: &str| -> (usize, usize) {
        let mut starts = 0;
        let mut ends = 0;
        for st in d.shown_stories() {
            for path in d.para_paths(st) {
                if let Some(p) = d.para(st, &path) {
                    for o in &p.objects {
                        match o {
                            InlineObject::BookmarkStart { name: n } if n == name => starts += 1,
                            InlineObject::BookmarkEnd { name: n } if n == name => ends += 1,
                            _ => {}
                        }
                    }
                }
            }
        }
        (starts, ends)
    };
    let plain = CharProps::default();

    // 1) Normal copy + paste strips duplicate while keeping formatting; exact casing keeps "Intro" distinct from "intro".
    let mut d = doc(&["Hello", "Tail"]);
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().format(0, 5, &|c| c.bold = Some(true)).unwrap();
    d.insert_object(&Pos::body(0, 5), InlineObject::BookmarkEnd { name: "intro".into() }, &plain).unwrap();
    d.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "intro".into() }, &plain).unwrap();
    let end0 = d.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    let copied = d.copy_range(&Pos::body(0, 0), &Pos::body(0, end0));
    d.insert_fragment_linked(&Pos::body(1, 0), &copied).unwrap();
    assert_eq!(all_counts(&d, "intro"), (1, 1));
    let p1 = d.para(StoryRef::Body, &Path::top(1)).unwrap();
    assert_eq!(p1.text, "HelloTail");
    assert_eq!(p1.props_of_char(0).bold, Some(true));

    let mut upper = doc(&["Cap"]);
    upper.insert_object(&Pos::body(0, 3), InlineObject::BookmarkEnd { name: "Intro".into() }, &plain).unwrap();
    upper.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "Intro".into() }, &plain).unwrap();
    let upper_frag = d.adopt(upper);
    d.insert_fragment(&Pos::body(1, 0), &upper_frag).unwrap();
    assert_eq!(all_counts(&d, "intro"), (1, 1));
    assert_eq!(all_counts(&d, "Intro"), (1, 1));

    // 2) Cut + paste once moves the bookmark; second paste does not duplicate it.
    let end0 = d.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    let cut = d.copy_range(&Pos::body(0, 0), &Pos::body(0, end0));
    d.delete_range(&Pos::body(0, 0), &Pos::body(0, end0)).unwrap();
    assert_eq!(all_counts(&d, "intro"), (0, 0));
    let p1_len = d.para(StoryRef::Body, &Path::top(1)).unwrap().len();
    d.insert_fragment_linked(&Pos::body(1, p1_len), &cut).unwrap();
    assert_eq!(all_counts(&d, "intro"), (1, 1));
    d.insert_fragment_linked(&Pos::body(0, 0), &cut).unwrap();
    assert_eq!(all_counts(&d, "intro"), (1, 1));

    // 3) Partial copy (start-only / end-only): dropped when destination already has a complete pair or another doc has no partner.
    let mut h = doc(&["Alpha Beta Gamma", "Dest"]);
    h.insert_object(&Pos::body(0, 10), InlineObject::BookmarkEnd { name: "half".into() }, &plain).unwrap();
    h.insert_object(&Pos::body(0, 6), InlineObject::BookmarkStart { name: "half".into() }, &plain).unwrap();
    let mid = h.para(StoryRef::Body, &Path::top(0)).unwrap().text.find("ta").unwrap();
    let end_p0 = h.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    let start_half = h.copy_range(&Pos::body(0, 0), &Pos::body(0, mid));
    let end_half = h.copy_range(&Pos::body(0, mid), &Pos::body(0, end_p0));
    h.insert_fragment_linked(&Pos::body(1, 0), &start_half).unwrap();
    h.insert_fragment_linked(&Pos::body(1, 0), &end_half).unwrap();
    assert_eq!(all_counts(&h, "half"), (1, 1));
    let mut other = doc(&["Other"]);
    other.insert_fragment(&Pos::body(0, 0), &start_half).unwrap();
    other.insert_fragment(&Pos::body(0, 0), &end_half).unwrap();
    assert_eq!(all_counts(&other, "half"), (0, 0));

    // 4) Partial cut + paste back restores the bookmark (both start-half and end-half).
    h.delete_range(&Pos::body(0, 0), &Pos::body(0, mid)).unwrap();
    assert_eq!(all_counts(&h, "half"), (0, 1));
    h.insert_fragment_linked(&Pos::body(0, 0), &start_half).unwrap();
    assert_eq!(all_counts(&h, "half"), (1, 1));
    let mid2 = h.para(StoryRef::Body, &Path::top(0)).unwrap().text.find("ta").unwrap();
    let end_p0 = h.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    let end_half2 = h.copy_range(&Pos::body(0, mid2), &Pos::body(0, end_p0));
    h.delete_range(&Pos::body(0, mid2), &Pos::body(0, end_p0)).unwrap();
    assert_eq!(all_counts(&h, "half"), (1, 0));
    h.insert_fragment_linked(&Pos::body(0, mid2), &end_half2).unwrap();
    assert_eq!(all_counts(&h, "half"), (1, 1));

    // 5) Tracked-deleted bookmark in destination does not block the first pasted bookmark, but blocks a second live copy.
    let mut tr = doc(&["Marked", "Here", "Again"]);
    tr.insert_object(&Pos::body(0, 6), InlineObject::BookmarkEnd { name: "tr".into() }, &plain).unwrap();
    tr.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "tr".into() }, &plain).unwrap();
    let len0 = tr.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    let tr_copy = tr.copy_range(&Pos::body(0, 0), &Pos::body(0, len0));
    tr.para_mut(StoryRef::Body, &Path::top(0)).unwrap().format(0, len0, &|c| c.del = Some(0)).unwrap();
    assert_eq!(live_counts(&tr, "tr"), (0, 0));
    tr.insert_fragment_linked(&Pos::body(1, 0), &tr_copy).unwrap();
    assert_eq!(live_counts(&tr, "tr"), (1, 1));
    tr.insert_fragment_linked(&Pos::body(2, 0), &tr_copy).unwrap();
    assert_eq!(live_counts(&tr, "tr"), (1, 1));

    // 6) Bookmark inside a copied text box is stripped when pasted into the same document.
    let mut tb = doc(&["Body", "Dest"]);
    let box_id = text_box(&mut tb, &Pos::body(0, 4), "Boxed");
    tb.insert_object(&Pos::new(StoryRef::Part(box_id), Path::top(0), 5), InlineObject::BookmarkEnd { name: "in_box".into() }, &plain).unwrap();
    tb.insert_object(&Pos::new(StoryRef::Part(box_id), Path::top(0), 0), InlineObject::BookmarkStart { name: "in_box".into() }, &plain).unwrap();
    let len0 = tb.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    let tb_copy = tb.copy_range(&Pos::body(0, 0), &Pos::body(0, len0));
    tb.insert_fragment_linked(&Pos::body(1, 4), &tb_copy).unwrap();
    assert_eq!(all_counts(&tb, "in_box"), (1, 1));

    // 7) Cross-document adopt: colliding bookmark stripped, distinct bookmark kept, internal duplicate keeps only first pair.
    let mut dst = doc(&["Original"]);
    dst.insert_object(&Pos::body(0, 8), InlineObject::BookmarkEnd { name: "shared".into() }, &plain).unwrap();
    dst.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "shared".into() }, &plain).unwrap();
    let mut src = doc(&["Imported", "Extra1", "Extra2"]);
    src.insert_object(&Pos::body(0, 8), InlineObject::BookmarkEnd { name: "shared".into() }, &plain).unwrap();
    src.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "shared".into() }, &plain).unwrap();
    for i in [1, 2] {
        src.insert_object(&Pos::body(i, 6), InlineObject::BookmarkEnd { name: "extra".into() }, &plain).unwrap();
        src.insert_object(&Pos::body(i, 0), InlineObject::BookmarkStart { name: "extra".into() }, &plain).unwrap();
    }
    let adopted = dst.adopt(src);
    dst.insert_fragment(&Pos::body(0, 0), &adopted).unwrap();
    assert_eq!(all_counts(&dst, "shared"), (1, 1));
    assert_eq!(all_counts(&dst, "extra"), (1, 1));
}

/// Destination scans ignore text boxes reached only via tracked-deleted anchors, and incoming
/// bookmark reconciliation prefers live pairs over tracked-deleted pairs (keeping the deleted pair
/// alongside a tracked-inserted live pair so Reject All restores it).
#[test]
fn reconcile_pasted_bookmarks_handles_tracked_text_boxes_and_deleted_incoming_pairs() {
    let plain = CharProps::default();
    let counts_in = |d: &Document, stories: Vec<StoryRef>, name: &str| -> (usize, usize, usize, usize) {
        let (mut ls, mut le, mut ds, mut de) = (0, 0, 0, 0);
        for st in stories {
            for path in d.para_paths(st) {
                let Some(p) = d.para(st, &path) else { continue };
                let mut runs = p.run_ranges().peekable();
                for (off, o) in p.objects_with_offsets() {
                    while runs.next_if(|(r, _)| r.end <= off).is_some() {}
                    let del = runs.peek().is_some_and(|(_, props)| props.del.is_some());
                    match o {
                        InlineObject::BookmarkStart { name: n } if n == name => {
                            if del {
                                ds += 1;
                            } else {
                                ls += 1;
                            }
                        }
                        InlineObject::BookmarkEnd { name: n } if n == name => {
                            if del {
                                de += 1;
                            } else {
                                le += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        (ls, le, ds, de)
    };

    // 1) Tracked-deleted text box anchor in destination does not block pasting a live copy of the box.
    use crate::{Revision, RevisionKind};
    let mut tb = doc(&["Body", "Dest"]);
    tb.revisions.push(Revision { kind: RevisionKind::Delete, ..Revision::default() });
    let box_id = text_box(&mut tb, &Pos::body(0, 4), "Boxed");
    tb.insert_object(&Pos::new(StoryRef::Part(box_id), Path::top(0), 5), InlineObject::BookmarkEnd { name: "box_bm".into() }, &plain).unwrap();
    tb.insert_object(&Pos::new(StoryRef::Part(box_id), Path::top(0), 0), InlineObject::BookmarkStart { name: "box_bm".into() }, &plain).unwrap();
    let len0 = tb.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    let tb_copy = tb.copy_range(&Pos::body(0, 0), &Pos::body(0, len0));
    tb.para_mut(StoryRef::Body, &Path::top(0)).unwrap().format(0, len0, &|c| c.del = Some(0)).unwrap();
    tb.insert_fragment_linked(&Pos::body(1, 4), &tb_copy).unwrap();
    // Both old (under deleted anchor) and new (under live anchor) text boxes keep their bookmark.
    let new_box = tb.para(StoryRef::Body, &Path::top(1)).unwrap().objects.iter().flat_map(InlineObject::text_boxes).next().unwrap();
    assert_eq!(counts_in(&tb, vec![StoryRef::Part(new_box)], "box_bm"), (1, 1, 0, 0));

    // 2) Incoming fragment with a tracked-deleted pair followed by a live tracked-inserted pair:
    // into an empty destination both survive; into a destination that already has the name both are stripped.
    let mut src = doc(&["Old", "New"]);
    src.revisions.push(Revision { kind: RevisionKind::Delete, ..Revision::default() });
    src.revisions.push(Revision { kind: RevisionKind::Insert, ..Revision::default() });
    src.insert_object(&Pos::body(0, 3), InlineObject::BookmarkEnd { name: "mv".into() }, &plain).unwrap();
    src.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "mv".into() }, &plain).unwrap();
    let s0 = src.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().format(0, s0, &|c| c.del = Some(0)).unwrap();
    src.insert_object(&Pos::body(1, 3), InlineObject::BookmarkEnd { name: "mv".into() }, &plain).unwrap();
    src.insert_object(&Pos::body(1, 0), InlineObject::BookmarkStart { name: "mv".into() }, &plain).unwrap();
    let s1 = src.para(StoryRef::Body, &Path::top(1)).unwrap().len();
    src.para_mut(StoryRef::Body, &Path::top(1)).unwrap().format(0, s1, &|c| c.ins = Some(1)).unwrap();

    let mut dst_empty = doc(&["Dest"]);
    let frag = dst_empty.adopt(src.clone());
    dst_empty.insert_fragment(&Pos::body(0, 4), &frag).unwrap();
    assert_eq!(counts_in(&dst_empty, vec![StoryRef::Body], "mv"), (1, 1, 1, 1));

    let mut dst_taken = doc(&["Keep"]);
    dst_taken.insert_object(&Pos::body(0, 4), InlineObject::BookmarkEnd { name: "mv".into() }, &plain).unwrap();
    dst_taken.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "mv".into() }, &plain).unwrap();
    let frag2 = dst_taken.adopt(src);
    dst_taken.insert_fragment(&Pos::body(0, 0), &frag2).unwrap();
    assert_eq!(counts_in(&dst_taken, vec![StoryRef::Body], "mv"), (1, 1, 0, 0));

    // 3) Incoming fragment with ONLY a deleted pair into empty destination keeps it without blocking a later live pair.
    let mut del_only = doc(&["Gone"]);
    del_only.revisions.push(Revision { kind: RevisionKind::Delete, ..Revision::default() });
    del_only.insert_object(&Pos::body(0, 4), InlineObject::BookmarkEnd { name: "ghost".into() }, &plain).unwrap();
    del_only.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "ghost".into() }, &plain).unwrap();
    let glen = del_only.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    del_only.para_mut(StoryRef::Body, &Path::top(0)).unwrap().format(0, glen, &|c| c.del = Some(0)).unwrap();
    let mut live_doc = doc(&["Live"]);
    live_doc.insert_object(&Pos::body(0, 4), InlineObject::BookmarkEnd { name: "ghost".into() }, &plain).unwrap();
    live_doc.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "ghost".into() }, &plain).unwrap();
    let mut target = doc(&["T"]);
    let f_del = target.adopt(del_only);
    target.insert_fragment(&Pos::body(0, 1), &f_del).unwrap();
    assert_eq!(counts_in(&target, vec![StoryRef::Body], "ghost"), (0, 0, 1, 1));
    let f_live = target.adopt(live_doc);
    target.insert_fragment(&Pos::body(0, 1), &f_live).unwrap();
    assert_eq!(counts_in(&target, vec![StoryRef::Body], "ghost"), (1, 1, 1, 1));

    // 4) Incoming fragment with a tracked-deleted text box followed by a live inserted text box of the same bookmark:
    // live box keeps the bookmark and deleted box keeps its copy for Reject All; taken destination strips both.
    let mut src_tb = doc(&["A", "B"]);
    src_tb.revisions.push(Revision { kind: RevisionKind::Delete, ..Revision::default() });
    src_tb.revisions.push(Revision { kind: RevisionKind::Insert, ..Revision::default() });
    let old_tb = text_box(&mut src_tb, &Pos::body(0, 1), "OldBox");
    src_tb.insert_object(&Pos::new(StoryRef::Part(old_tb), Path::top(0), 6), InlineObject::BookmarkEnd { name: "tbm".into() }, &plain).unwrap();
    src_tb.insert_object(&Pos::new(StoryRef::Part(old_tb), Path::top(0), 0), InlineObject::BookmarkStart { name: "tbm".into() }, &plain).unwrap();
    let l0 = src_tb.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    src_tb.para_mut(StoryRef::Body, &Path::top(0)).unwrap().format(0, l0, &|c| c.del = Some(0)).unwrap();
    let new_tb = text_box(&mut src_tb, &Pos::body(1, 1), "NewBox");
    src_tb.insert_object(&Pos::new(StoryRef::Part(new_tb), Path::top(0), 6), InlineObject::BookmarkEnd { name: "tbm".into() }, &plain).unwrap();
    src_tb.insert_object(&Pos::new(StoryRef::Part(new_tb), Path::top(0), 0), InlineObject::BookmarkStart { name: "tbm".into() }, &plain).unwrap();
    let l1 = src_tb.para(StoryRef::Body, &Path::top(1)).unwrap().len();
    src_tb.para_mut(StoryRef::Body, &Path::top(1)).unwrap().format(0, l1, &|c| c.ins = Some(1)).unwrap();

    let mut dst_tb = doc(&["Target"]);
    let f_tb = dst_tb.adopt(src_tb);
    dst_tb.insert_fragment(&Pos::body(0, 6), &f_tb).unwrap();
    let live_ids: Vec<StoryRef> =
        dst_tb.para(StoryRef::Body, &Path::top(1)).unwrap().objects.iter().flat_map(InlineObject::text_boxes).map(StoryRef::Part).collect();
    assert_eq!(counts_in(&dst_tb, live_ids, "tbm"), (1, 1, 0, 0));
    assert_eq!(counts_in(&dst_tb, dst_tb.shown_stories(), "tbm"), (2, 2, 0, 0));

    // 5) Mixed pairs where only one end is tracked-deleted: kept in an empty destination with
    // deletion flags intact; stripped when the destination already holds a live bookmark of that name.
    let del_props = CharProps { del: Some(0), ..CharProps::default() };
    for (start_del, end_del, want_empty) in [(false, true, (1, 0, 0, 1)), (true, false, (0, 1, 1, 0))] {
        let mut mixed = doc(&["HalfGone"]);
        mixed.revisions.push(Revision { kind: RevisionKind::Delete, ..Revision::default() });
        mixed.insert_object(&Pos::body(0, 8), InlineObject::BookmarkEnd { name: "mix".into() }, if end_del { &del_props } else { &plain }).unwrap();
        mixed
            .insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "mix".into() }, if start_del { &del_props } else { &plain })
            .unwrap();

        let mut dst_empty = doc(&["Dest"]);
        let fm = dst_empty.adopt(mixed.clone());
        dst_empty.insert_fragment(&Pos::body(0, 4), &fm).unwrap();
        assert_eq!(counts_in(&dst_empty, vec![StoryRef::Body], "mix"), want_empty);

        let mut dst_taken = doc(&["Keep"]);
        dst_taken.insert_object(&Pos::body(0, 4), InlineObject::BookmarkEnd { name: "mix".into() }, &plain).unwrap();
        dst_taken.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: "mix".into() }, &plain).unwrap();
        let fm2 = dst_taken.adopt(mixed);
        dst_taken.insert_fragment(&Pos::body(0, 0), &fm2).unwrap();
        assert_eq!(counts_in(&dst_taken, vec![StoryRef::Body], "mix"), (1, 1, 0, 0));
    }
}
