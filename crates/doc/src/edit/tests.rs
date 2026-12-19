use super::*;
use crate::{StoryRef, Style, Table};

fn doc(lines: &[&str]) -> Document {
    Document::from_text(&lines.join("\n"))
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
fn collapsed_cell_range_uses_the_direct_single_paragraph_path() {
    // A collapsed range on one table cell paragraph must resolve to exactly that path. The direct
    // index fast path skips walking every cell of the containing table, but must agree with the
    // general walk for nested cells and reject stale indices (#10127 review).
    let mut d = doc(&["x"]);
    let inner = Table::new(2, 3, 100.0);
    let mut outer = Table::new(1, 2, 200.0);
    outer.rows[0].cells[0].blocks.push(Arc::new(Block::Table(inner)));
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(outer)).unwrap();
    // A nested cell paragraph path: [outer block, row, cell, inner block, row, cell].
    let all = d.para_paths(StoryRef::Body);
    let target = all.iter().find(|p| p.0.len() == 7).cloned().expect("a nested cell para path");
    let pos = Pos { story: StoryRef::Body, path: target.clone(), off: 0 };
    assert_eq!(d.paths_between(&pos, &pos), vec![target.clone()]);
    // A stale index falls back to the general walk and returns nothing rather than a wrong path.
    let stale = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0, 9, 9]), off: 0 };
    assert!(d.paths_between(&stale, &stale).is_empty());
}

#[test]
fn collapsed_range_respects_the_paragraph_walk_depth_limit() {
    // A paragraph inside 17 nested tables passes MAX_TABLE_DEPTH but exceeds PARA_WALK_DEPTH.
    // The collapsed fast path must not make it targetable when the general walk omits it
    // (#10127 current-head review).
    let mut d = doc(&["x"]);
    let mut current = Table::new(1, 1, 100.0);
    current.rows[0].cells[0].blocks.push(crate::para_block(crate::Paragraph::new()));
    for _ in 0..17 {
        let mut outer = Table::new(1, 1, 100.0);
        outer.rows[0].cells[0].blocks.push(Arc::new(Block::Table(current)));
        current = outer;
    }
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(current)).unwrap();
    // Each cell starts with a default paragraph at block 0, so the nested table is block 1.
    // Outer [0,0,0] + 16 x [1,0,0] + innermost paragraph [0] = 52 components, 17 table levels.
    let mut components = vec![0, 0, 0];
    for _ in 0..16 {
        components.extend_from_slice(&[1, 0, 0]);
    }
    components.push(0);
    let deep = Path(components);
    let paths = d.para_paths(StoryRef::Body);
    assert!(!paths.contains(&deep), "a walk past depth 16 must omit this paragraph");
    let pos = Pos { story: StoryRef::Body, path: deep, off: 0 };
    assert!(d.paths_between(&pos, &pos).is_empty(), "the depth limit must win over the shortcut");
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
        let (mut d, a, _) = build();
        let f = d.copy_range(&Pos::body(1, 0), &Pos::body(2, 0));
        d.delete_range(&Pos::body(1, 0), &Pos::body(2, 0)).unwrap();
        if pruned {
            d.prune_text_boxes();
        }
        if linked {
            d.insert_fragment_linked(&Pos::body(0, 0), &f).unwrap();
        } else {
            d.insert_fragment(&Pos::body(0, 0), &f).unwrap();
        }
        d.prune_text_boxes();
        let chains = d.text_box_chains();
        // The plain insert only does it while the old story is still here.
        if !linked && pruned {
            assert!(chains.is_empty());
            continue;
        }
        let [chain] = &chains[..] else { panic!("one chain: {chains:?}") };
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0], a);
        // Pasted a second time, the box left isn't linked again.
        let before = d.parts.values().filter(|p| p.body.next.is_some()).count();
        d.insert_fragment_linked(&Pos::body(0, 0), &f).unwrap();
        assert_eq!(d.parts.values().filter(|p| p.body.next.is_some()).count(), before);
    }
    // A box left that changed since (its text edited) isn't linked.
    let (mut d, a, _) = build();
    let f = d.copy_range(&Pos::body(1, 0), &Pos::body(2, 0));
    d.delete_range(&Pos::body(1, 0), &Pos::body(2, 0)).unwrap();
    d.prune_text_boxes();
    d.insert_text(&d.start_of(StoryRef::Part(a)), "More ", &CharProps::default()).unwrap();
    d.insert_fragment_linked(&Pos::body(0, 0), &f).unwrap();
    assert!(d.text_box_chains().is_empty());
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

/// #10131 review finding 4902316877: ending at an empty cell of a retained whole table must
/// not flag an endpoint paragraph that was never copied. Fitting can expand the table later and
/// `insert_heading_fragment` would then delete a real cell paragraph as a placeholder.
#[test]
fn copy_range_ending_in_a_retained_tables_empty_cell_has_no_endpoint_placeholder() {
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(Table::new(1, 2, 200.0)))];
    let a = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 };
    let b = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 1, 0]), off: 0 };
    let frag = d.copy_range(&a, &b);
    assert_eq!(frag.blocks.len(), 1, "the whole table is retained as one block");
    assert!(matches!(&frag.blocks[0], Block::Table(_)), "no endpoint paragraph was copied");
    assert!(!frag.trailing_endpoint_is_placeholder, "an empty final cell is not a copied endpoint paragraph");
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

/// A heading fragment copied from the middle of its text keeps the run's heading style but not
/// the paragraph mark; pasting it inline must not create a new heading paragraph.
#[test]
fn partial_heading_text_pastes_inline_without_a_paragraph_mark() {
    let mut src = doc(&["Alpha Beta"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let frag = src.copy_range(&Pos::body(0, 6), &Pos::body(0, 10));
    assert!(!frag.includes_paragraph_boundary, "selecting Beta ends at the text end, not the paragraph mark");

    let mut d = doc(&["leftright"]);
    d.insert_fragment(&Pos::body(0, 4), &frag).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "leftBetaright");
    assert_eq!(
        d.para(StoryRef::Body, &Path::top(0)).unwrap().props.style.as_deref(),
        None,
        "the destination paragraph keeps its own style"
    );
}

/// A heading copied from its start through the paragraph mark remains a structural paste.
#[test]
fn whole_heading_copy_still_pastes_as_a_heading_paragraph() {
    let mut src = doc(&["Alpha Beta"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let frag = src.copy_range(&Pos::body(0, 0), &Pos::body(0, 10));
    assert!(frag.includes_paragraph_boundary);

    let mut d = doc(&["leftright"]);
    d.insert_fragment(&Pos::body(0, 4), &frag).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "left\nAlpha Beta\nright");
    assert_eq!(d.para(StoryRef::Body, &Path::top(1)).unwrap().props.style.as_deref(), Some("Heading2"));
}

/// A structural paste that ends in a table returns the paragraph after it, not a table path.
#[test]
fn heading_fragment_ending_in_a_table_returns_a_paragraph_position() {
    let mut src = doc(&["Heading"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let frag = Fragment {
        blocks: vec![
            Block::Para(src.para(StoryRef::Body, &Path::top(0)).unwrap().clone()),
            Block::Table(Table::new(1, 1, 100.0)),
        ],
        includes_paragraph_boundary: true,
        ..Default::default()
    };

    let mut d = doc(&["left|right"]);
    let end = d.insert_fragment(&Pos::body(0, 4), &frag).unwrap();
    assert!(d.para(end.story, &end.path).is_some(), "the returned caret must be in a paragraph");
    assert_ne!(end.path.last(), 0, "the caret must not point at the pasted table");
}

/// The boundary metadata must not depend on which end of the selection was dragged first.
#[test]
fn copy_range_backwards_matches_forwards() {
    let mut src = doc(&["Alpha", "Beta"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let forward = src.copy_range(&Pos::body(0, 0), &Pos::body(1, 4));
    let backward = src.copy_range(&Pos::body(1, 4), &Pos::body(0, 0));
    assert!(forward.includes_paragraph_boundary);
    assert_eq!(backward, forward);
}

/// Select Paragraph ends at offset 0 of the next paragraph: that includes the previous mark but
/// not the next paragraph itself. The empty endpoint stays in the fragment so ordinary paste
/// keeps the paragraph break, while structural heading paste drops it before inserting.
#[test]
fn select_paragraph_copy_ends_at_next_paragraph_start_without_extra_pasted_paragraph() {
    let mut src = doc(&["Heading", "Next"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let frag = src.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
    assert!(frag.includes_paragraph_boundary);
    assert!(frag.trailing_endpoint_is_placeholder, "the next paragraph's start is only a marker");
    assert_eq!(frag.blocks.len(), 2, "the endpoint block carries the paragraph mark for inline paste");

    let mut d = doc(&["target"]);
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Normal".into());
    d.insert_fragment(&Pos::body(0, 3), &frag).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "tar\nHeading\nget");
    assert_eq!(d.para(StoryRef::Body, &Path::top(1)).unwrap().props.style.as_deref(), Some("Heading2"));
    assert_eq!(d.para(StoryRef::Body, &Path::top(2)).unwrap().props.style.as_deref(), Some("Normal"));
}

/// `nav.copy` on a section whose last heading is an empty numbered paragraph ends at that
/// paragraph's offset 0. It is a selected block, not the endpoint marker of Select Paragraph,
/// and must survive a structural paste.
#[test]
fn nav_style_copy_keeps_a_real_empty_numbered_heading() {
    let mut src = doc(&["One", "", "Next"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
    let empty = src.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
    empty.props.style = Some("Heading2".into());
    empty.props.numbering = Some(crate::props::NumRef { num: 1, level: 1 });
    src.para_mut(StoryRef::Body, &Path::top(2)).unwrap().props.style = Some("Heading1".into());

    let frag = src.copy_range_keeping_endpoint(&Pos::body(0, 0), &Pos::body(1, 0));
    assert!(frag.includes_paragraph_boundary);
    assert!(!frag.trailing_endpoint_is_placeholder, "the empty heading is selected");
    assert_eq!(frag.blocks.len(), 2);

    let mut d = doc(&["target"]);
    d.insert_fragment(&Pos::body(0, 3), &frag).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "tar\nOne\n\nget", "the empty heading is pasted");
    let p = d.para(StoryRef::Body, &Path::top(2)).unwrap();
    assert_eq!(p.props.style.as_deref(), Some("Heading2"));
    assert_eq!(p.props.numbering, Some(crate::props::NumRef { num: 1, level: 1 }));
}

/// A tracked structural heading paste into the middle of a paragraph makes two new breaks; the
/// destination's own mark stays past them so it is not marked as an insertion.
#[test]
fn tracked_heading_paste_marks_only_the_two_new_breaks() {
    let mut src = doc(&["Heading"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let frag = src.copy_range(&Pos::body(0, 0), &Pos::body(0, 7));
    assert!(frag.includes_paragraph_boundary);

    let mut d = doc(&["leftright"]);
    d.settings.track_changes = true;
    let at = Pos::body(0, 4);
    let end = d.insert_fragment(&at, &frag).unwrap();
    // Mirror the engine's inserted-break marking (paste.rs `insert_as_is`).
    for i in at.path.last()..end.path.last() {
        if let Ok(p) = d.para_mut(at.story, &at.path.with_last(i)) {
            p.mark.ins = Some(1);
            p.mark.del = None;
        }
    }
    assert_eq!(d.plain_text(StoryRef::Body), "left\nHeading\nright");
    assert_eq!(d.para(StoryRef::Body, &Path::top(0)).unwrap().mark.ins, Some(1), "break before the heading");
    assert_eq!(d.para(StoryRef::Body, &Path::top(1)).unwrap().mark.ins, Some(1), "break after the heading");
    assert_eq!(d.para(StoryRef::Body, &Path::top(2)).unwrap().mark.ins, None, "the original mark stays untracked");
}

#[test]
fn tracked_heading_paste_at_boundaries_tracks_the_new_break_only() {
    let mut src = doc(&["Heading"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let frag = src.copy_range(&Pos::body(0, 0), &Pos::body(0, 7));
    assert!(frag.includes_paragraph_boundary);

    for at_start in [true, false] {
        let mut d = doc(&["target"]);
        d.settings.track_changes = true;
        let at = Pos::body(0, if at_start { 0 } else { 6 });
        let (end, breaks, structural, _caret) = d.insert_fragment_with_breaks(&at, &frag, false).unwrap();
        assert!(structural, "the heading fragment is a structural paste");
        let (from, to) = breaks.expect("a structural paste under Track Changes must report its new breaks");
        for i in from..to {
            if let Ok(p) = d.para_mut(StoryRef::Body, &Path::top(i)) {
                p.mark.ins = Some(1);
                p.mark.del = None;
            }
        }
        if at_start {
            assert_eq!(d.plain_text(StoryRef::Body), "Heading\ntarget");
            assert_eq!(d.para(StoryRef::Body, &Path::top(0)).unwrap().mark.ins, Some(1));
            assert_eq!(d.para(StoryRef::Body, &Path::top(1)).unwrap().mark.ins, None, "original mark stays untracked");
        } else {
            assert_eq!(d.plain_text(StoryRef::Body), "target\nHeading");
            assert_eq!(d.para(StoryRef::Body, &Path::top(0)).unwrap().mark.ins, None, "original mark stays untracked");
            assert_eq!(d.para(StoryRef::Body, &Path::top(1)).unwrap().mark.ins, Some(1));
        }
        assert!(end.path.last() < 3);
    }
}

/// A structural paste that ends in a table reports the paragraph after the table. When that
/// paragraph is the destination's original paragraph, its mark must not be reported as inserted:
/// Reject All would otherwise merge the original paragraph into the next one.
#[test]
fn tracked_heading_table_paste_at_start_keeps_the_original_mark_untracked() {
    let mut src = doc(&["Heading"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let frag = Fragment {
        blocks: vec![
            Block::Para(src.para(StoryRef::Body, &Path::top(0)).unwrap().clone()),
            Block::Table(Table::new(1, 1, 100.0)),
        ],
        includes_paragraph_boundary: true,
        ..Default::default()
    };

    let mut d = doc(&["target", "next"]);
    d.settings.track_changes = true;
    let (end, breaks, structural, _caret) = d.insert_fragment_with_breaks(&Pos::body(0, 0), &frag, false).unwrap();
    assert!(structural, "the heading-table fragment is a structural paste");
    let (from, to) = breaks.expect("a structural paste under Track Changes must report its new breaks");
    assert_eq!((from, to), (0, 2), "only the pasted heading and table are new");
    for i in from..to {
        if let Ok(p) = d.para_mut(StoryRef::Body, &Path::top(i)) {
            p.mark.ins = Some(1);
            p.mark.del = None;
        }
    }
    assert_eq!(d.para(StoryRef::Body, &Path::top(0)).unwrap().mark.ins, Some(1));
    assert_eq!(d.para(StoryRef::Body, &Path::top(2)).unwrap().mark.ins, None, "original target mark stays untracked");
    assert_eq!(end.path.last(), 2);
}

/// #10131 review finding 4901301185: an ordinary copy from a heading through a table to the next
/// paragraph's offset 0 records an empty endpoint placeholder. `insert_heading_fragment` drops it
/// and returns the caret in the original destination, so the table-ending bound must be derived
/// from the effective blocks (placeholder removed) — not the raw tail, which still shows a Para.
#[test]
fn tracked_heading_table_with_endpoint_placeholder_keeps_the_original_mark_untracked() {
    let mut src = doc(&["Heading"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let mut frag = Fragment {
        blocks: vec![
            Block::Para(src.para(StoryRef::Body, &Path::top(0)).unwrap().clone()),
            Block::Table(Table::new(1, 1, 100.0)),
            Block::Para(Paragraph::new()),
        ],
        includes_paragraph_boundary: true,
        ..Default::default()
    };
    frag.trailing_endpoint_is_placeholder = true;

    let mut d = doc(&["target", "next"]);
    d.settings.track_changes = true;
    let (_end, breaks, structural, _caret) = d.insert_fragment_with_breaks(&Pos::body(0, 0), &frag, false).unwrap();
    assert!(structural, "the heading-table fragment is structural even with a trailing placeholder");
    let (_from, to) = breaks.expect("a structural paste under Track Changes must report its new breaks");
    assert_eq!(to, 2, "the destination's original paragraph mark must stay out of the inserted bounds");
}

/// An empty heading copied as the endpoint of a normal range carries the paragraph break for an
/// inline paste. It must not turn that paste into a three-paragraph structural insertion, and the
/// right half of the destination must keep its own paragraph style.
#[test]
fn empty_heading_endpoint_does_not_split_an_inline_paste() {
    let mut src = doc(&["Body", "Heading"]);
    src.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("Heading2".into());
    let frag = src.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));

    let mut d = doc(&["left|right"]);
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Normal".into());
    let end = d.insert_fragment(&Pos::body(0, 2), &frag).unwrap();

    assert_eq!(d.story(StoryRef::Body).expect("body story").len(), 2, "no extra paragraph was inserted");
    assert_eq!(d.plain_text(StoryRef::Body), "leBody\nft|right");
    assert_eq!(end.path.last(), 1, "the caret stays in the right half after the split");
    let right_style = d.para(StoryRef::Body, &Path::top(1)).unwrap().props.style.as_deref();
    assert_ne!(right_style, Some("Heading2"), "the tail keeps the destination style");
}

/// #10131 review 6318723012: navigation recognizes TOC styles by display name as well as id.
/// A localized TOC entry that kept a non-TOC id must not become a structural heading just because
/// its style carries an outline level.
#[test]
fn toc_style_name_with_a_non_toc_id_is_not_a_heading() {
    let mut d = doc(&["entry"]);
    Arc::make_mut(&mut d.styles).upsert(Style {
        id: "Sumrio3".into(),
        name: "toc 3".into(),
        kind: crate::StyleKind::Paragraph,
        para: crate::ParaProps { outline_level: Some(2), ..Default::default() },
        ..Default::default()
    });
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Sumrio3".into());
    let blocks: Vec<Block> = d.body.iter().map(|b| (**b).clone()).collect();
    assert!(!fragment_has_heading(&d, &blocks), "the localized TOC name must exclude heading detection");
}

/// A too-deep trailing table is fitted into paragraphs before insertion. The structural-heading
/// decision for the reported break bounds must use those fitted blocks too: an empty Heading2
/// that fitting exposes as the endpoint must not make the bounds cover an extra paragraph
/// (#10122 review).
#[test]
fn structural_break_bounds_use_fitted_blocks_for_a_too_deep_table() {
    let d = doc(&["Body", "target"]);
    let mut heading = crate::Paragraph::new();
    heading.props.style = Some("Heading2".into());
    let mut table = Table::new(1, 1, 100.0);
    table.rows[0].cells[0].blocks.push(Arc::new(Block::Para(heading)));
    let mut frag =
        Fragment { blocks: vec![Block::Para(crate::Paragraph::new()), Block::Table(table)], includes_paragraph_boundary: true, ..Default::default() };
    frag.trailing_endpoint_is_placeholder = true;

    // Raw blocks still see the heading inside the table, so the raw classification is structural.
    assert!(super::structural_heading(&d, &frag.blocks, frag.trailing_endpoint_is_placeholder));

    // At a depth where the table is fitted away, the exposed empty Heading2 is the endpoint
    // placeholder and is excluded. The insertion path and the break-bounds path must agree.
    let deep = Pos { story: StoryRef::Body, path: Path(vec![0; MAX_TABLE_DEPTH * 3 + 1]), off: 0 };
    let fitted = super::fitted_fragment_blocks(&frag, &deep);
    assert!(!super::structural_heading(&d, &fitted, frag.trailing_endpoint_is_placeholder), "fitted endpoint placeholder must not be structural");
}

/// Heading+table pasted at the end of the only paragraph creates the paragraph after the table;
/// its mark is new, so the reported bounds must cover it. A pre-existing following paragraph
/// stays outside (CodeRabbit on #10122).
#[test]
fn tracked_heading_table_paste_at_end_tracks_the_created_tail_paragraph() {
    let mut src = doc(&["Heading"]);
    src.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
    let frag = Fragment {
        blocks: vec![Block::Para(src.para(StoryRef::Body, &Path::top(0)).unwrap().clone()), Block::Table(Table::new(1, 1, 100.0))],
        includes_paragraph_boundary: true,
        ..Default::default()
    };

    let mut only = doc(&["target"]);
    only.settings.track_changes = true;
    let (end, breaks, _, _) = only.insert_fragment_with_breaks(&Pos::body(0, 6), &frag, false).unwrap();
    let (from, to) = breaks.unwrap();
    assert!(to > end.path.last(), "the created tail paragraph is inside the new-break bounds");
    assert_eq!(from, 1);

    let mut with_next = doc(&["target", "next"]);
    with_next.settings.track_changes = true;
    let (end, breaks, _, _) = with_next.insert_fragment_with_breaks(&Pos::body(0, 6), &frag, false).unwrap();
    let (_, to) = breaks.unwrap();
    assert_eq!(to, end.path.last(), "an existing following paragraph stays untracked");
}


/// A history re-adoption must import only the styles the fragment references, and must not touch
/// numbering definitions: a full `adopt_with` through an empty document remapped every nonzero
/// numbering id to 0 (remove numbering) and imported the whole stylesheet (#10123 round-6 review).
#[test]
fn adopt_fragment_with_styles_preserves_numbering_and_imports_only_referenced_styles() {
    use crate::props::NumRef;
    use crate::numbering::{Numbering, ListKind};
    let mut d = Document::new();
    // Two numbering instances; the paragraph uses num 1.
    let mut numbering = Numbering::default();
    let n1 = numbering.try_add_list(ListKind::Bullet).unwrap();
    let n2 = numbering.try_add_list(ListKind::Bullet).unwrap();
    d.numbering = Arc::new(numbering);
    let mut p = Paragraph::with_text("item", CharProps::default());
    p.props.numbering = Some(NumRef { num: n1, level: 0 });
    let mut frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    // Copy-time sheet has styles A and B; only A is referenced by the fragment.
    let mut sheet = crate::styles::StyleSheet::empty();
    sheet.upsert(crate::Style { id: "A".into(), name: "A".into(), ..Default::default() });
    sheet.upsert(crate::Style { id: "B".into(), name: "B".into(), ..Default::default() });
    // Reference A from the fragment so it must be imported.
    if let Block::Para(p) = &mut frag.blocks[0] { p.props.style = Some("A".into()); }
    let before = d.styles.styles.len();
    let out = d.adopt_fragment_with_styles(&frag, &Arc::new(sheet));
    // Numbering reference survives unchanged (not zeroed).
    let num = match &out.blocks[0] { Block::Para(p) => p.props.numbering.unwrap().num, _ => unreachable!() };
    assert_eq!(num, n1, "numbering id preserved");
    assert_ne!(n1, n2, "setup: two distinct lists");
    // Only A was imported; B was not.
    assert!(d.styles.get("A").is_some(), "referenced style imported");
    assert!(d.styles.get("B").is_none(), "unreferenced style not imported");
    assert_eq!(d.styles.styles.len(), before + 1, "exactly one new style");
}

/// A root style can leave its font size unset and inherit it from document defaults. If the
/// template default changed between copy and paste, comparing raw style definitions calls the
/// two Normals equal and reuses the live one — which resolves to the *new* size. The adopted
/// style must carry the copy-time default layer so the pasted text keeps its size, while a
/// non-root style must stay untouched so table-style precedence and character inheritance still
/// work (#10123 round-7 review, edit.rs:1912).
#[test]
fn adopt_fragment_with_styles_preserves_copy_time_document_defaults() {
    use crate::styles::{Style, StyleKind, StyleSheet};

    // Document with its default size changed to 20 by a template update. Its Normal is a root
    // paragraph style that does not set its own size.
    let mut live = doc(&["target"]);
    {
        let st = Arc::make_mut(&mut live.styles);
        st.default_chr.size = Some(20.0);
        st.upsert(Style {
            id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
            based_on: None, default: true, ..Default::default()
        });
    }

    // Snapshot taken when the default size was 10; Normal's raw definition is identical to the
    // live one (size unset), so only the default layer distinguishes them.
    let mut snap = StyleSheet::empty();
    snap.default_chr.size = Some(10.0);
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
        based_on: None, default: true, ..Default::default()
    });

    let mut p = Paragraph::with_text("copied", CharProps::default());
    p.props.style = Some("Normal".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));

    let Block::Para(pasted) = &out.blocks[0] else { panic!("paragraph") };
    let pasted_style = pasted.props.style.as_deref().expect("style retargeted");
    assert_ne!(pasted_style, "Normal", "a root style with different defaults must be imported, not reused");
    // Resolution must yield the copy-time size 10 even though the live default is 20.
    let resolved = live.styles.resolve_char(Some(pasted_style), &CharProps::default());
    assert_eq!(resolved.size, 10.0, "pasted text keeps the copy-time default font size");
    // The live document's own default and Normal are untouched.
    assert_eq!(live.styles.default_chr.size, Some(20.0));
}

/// A non-root style inherits defaults through its `based_on` chain. Injecting the snapshot's
/// defaults into it would override a table style's precedence and a character style's
/// inheritance, so only root styles carry the copied default layer (#10123 round-7 review).
#[test]
fn adopt_fragment_with_styles_does_not_inject_defaults_into_non_root_styles() {
    use crate::styles::{Style, StyleKind, StyleSheet};

    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    snap.default_chr.size = Some(10.0);
    // Derived style based on Normal; it sets no size of its own.
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
        based_on: None, default: true, ..Default::default()
    });
    snap.upsert(Style {
        id: "Body2".into(), name: "Body 2".into(), kind: StyleKind::Paragraph,
        based_on: Some("Normal".into()), ..Default::default()
    });
    // Character style inheriting from the paragraph style.
    snap.upsert(Style {
        id: "CharA".into(), name: "Char A".into(), kind: StyleKind::Character,
        based_on: Some("DefaultParagraphFont".into()), ..Default::default()
    });

    let mut p = Paragraph::with_text("copied", CharProps::default());
    p.props.style = Some("Body2".into());
    p.mark.style = Some("CharA".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    live.adopt_fragment_with_styles(&frag, &Arc::new(snap));

    let body = live.styles.get("Body2").expect("derived style imported");
    assert_eq!(body.chr.size, None, "a non-root style keeps its size unset and inherits it");
    let char = live.styles.get("CharA").expect("character style imported");
    assert_eq!(char.chr.size, None, "a character style never receives document defaults");
}

/// A Normal Table must not be reused as the equivalent of an ordinary copied table style:
/// resolution ignores a Normal Table's own parts, so the pasted fill/borders would vanish
/// (#10123 round-8 review, edit.rs:1997).
#[test]
fn adopt_fragment_does_not_reuse_normal_table_for_an_ordinary_style() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let blue = crate::Rgb(0, 0, 0xFF);
    let red = crate::Rgb(0xFF, 0, 0);
    // Give the live Normal Table the SAME stored defaults adoption gives the imported style, so
    // equivalence can only be prevented by the classification guard — not by a defaults mismatch
    // (#10123 full review, Eb9gT). Its fill differs so a wrong reuse is observable.
    let stored_defaults = Box::new(crate::ParaProps { space_after: Some(8.0), ..Default::default() });
    let mut live = doc(&["target"]);
    Arc::make_mut(&mut live.styles).upsert(Style {
        id: "TableNormal".into(), name: "Normal Table".into(), kind: StyleKind::Table,
        copied_default_para: Some(stored_defaults),
        table: Some(crate::styles::TableStyleParts { fill: Some(blue), ..Default::default() }),
        ..Default::default()
    });
    // Snapshot has an ordinary table style whose defaults fold to the same stored value.
    let mut snap = StyleSheet::empty();
    snap.default_para.space_after = Some(8.0);
    snap.upsert(Style {
        id: "Gridish".into(), name: "Gridish".into(), kind: StyleKind::Table,
        table: Some(crate::styles::TableStyleParts { fill: Some(red), ..Default::default() }),
        ..Default::default()
    });
    let mut p = Paragraph::with_text("cell", CharProps::default());
    let mut t = Table::new(1, 1, 100.0);
    t.props.style = Some("Gridish".into());
    if let Some(cell) = t.rows[0].cells.get_mut(0) {
        cell.blocks.push(crate::para_block(p));
    }
    let frag = Fragment::new(vec![Block::Table(t)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Table(pasted) = &out.blocks[0] else { panic!() };
    let style_id = pasted.props.style.as_deref().expect("table keeps its ordinary style");
    assert_eq!(style_id, "Gridish", "an ordinary table style must not be mapped to Normal Table");
    let adopted = live.styles.get(style_id).expect("Gridish imported");
    assert_eq!(adopted.table.as_ref().and_then(|t| t.fill), Some(red),
        "the imported table style keeps its own nonempty fill");
}

/// An imported style must not become a second default of its kind; and clearing that
/// destination-owned marker must still let a repeated paste reuse the import
/// (#10123 round-8 review, edit.rs:2019).
#[test]
fn adopt_fragment_clears_default_marker_and_still_reuses_on_repeat() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
        based_on: None, default: true, chr: CharProps { size: Some(10.0), ..Default::default() },
        ..Default::default()
    });
    let mk = || {
        let mut p = Paragraph::with_text("x", CharProps::default());
        p.props.style = Some("Normal".into());
        Fragment::new(vec![Block::Para(p)], Default::default(), Default::default())
    };
    let snap = Arc::new(snap);
    let out1 = live.adopt_fragment_with_styles(&mk(), &snap);
    let id1 = match &out1.blocks[0] { Block::Para(p) => p.props.style.clone().unwrap(), _ => unreachable!() };
    assert_eq!(live.styles.get(&id1).unwrap().default, false, "imported style must not stay the default");
    let count1 = live.styles.styles.len();
    let out2 = live.adopt_fragment_with_styles(&mk(), &snap);
    let id2 = match &out2.blocks[0] { Block::Para(p) => p.props.style.clone().unwrap(), _ => unreachable!() };
    assert_eq!(id1, id2, "a repeated paste reuses the imported style");
    assert_eq!(live.styles.styles.len(), count1, "no second style added on repeat");
}

/// A style's inherited formatting comes from its `based_on` ancestors. Adoption must import the
/// transitive closure so an unchanged Child does not silently inherit the *live* Parent
/// (#10123 round-8 review, edit.rs:1841).
#[test]
fn adopt_fragment_imports_inherited_style_ancestors() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "Parent".into(), name: "Parent".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(10.0), ..Default::default() }, ..Default::default()
    });
    snap.upsert(Style {
        id: "Child".into(), name: "Child".into(), kind: StyleKind::Paragraph,
        based_on: Some("Parent".into()), ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("Child".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let child_id = pasted.props.style.as_deref().unwrap();
    assert!(live.styles.get("Parent").is_some(), "the inherited Parent must be imported too");
    // The copied Child still resolves to the copy-time inherited size 10.
    assert_eq!(live.styles.resolve_char(Some(child_id), &CharProps::default()).size, 10.0);
}

/// Copy-time paragraph spacing must stay at the document-defaults layer, below the table style.
/// Folding Normal's saved after-spacing into the imported style would override TableGrid's own
/// spacing in cells; the copy-time font size (character layer) is still preserved
/// (#10123 round-8 review, edit.rs:1832).
#[test]
fn adopt_fragment_keeps_table_style_spacing_below_copied_defaults() {
    use crate::props::LineSpacing;
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    snap.default_chr.size = Some(10.0);
    snap.default_para.space_after = Some(8.0);
    snap.default_para.line_spacing = Some(LineSpacing::Multiple(1.15));
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
        based_on: None, default: true, ..Default::default()
    });
    let mut p = Paragraph::with_text("cell", CharProps::default());
    p.props.style = Some("Normal".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    // The imported Normal must NOT carry the copied spacing: resolution of a table cell then
    // keeps the table style's spacing (defaults -> table style -> style chain).
    let imported = live.styles.get(pasted.props.style.as_deref().unwrap()).unwrap();
    assert_eq!(imported.para.space_after, None, "spacing stays out of the imported style");
    // Font size is still carried on the character layer.
    assert_eq!(live.styles.resolve_char(Some(&imported.id), &CharProps::default()).size, 10.0);
    let table_para = crate::ParaProps { space_after: Some(0.0), line_spacing: Some(LineSpacing::Multiple(1.0)), ..Default::default() };
    let resolved = live.styles.resolve_para_in(&pasted.props, Some(&table_para));
    assert_eq!(resolved.space_after, 0.0, "the table style's spacing wins over copied defaults");
}

/// Local review: retarget reused children when an ancestor is renamed. Live `Child` matches the
/// copied definition, but the copied `Parent` changed and is imported as `Parent1`. Reusing the
/// live Child would keep `based_on = Parent` and inherit the *live* parent's formatting.
#[test]
fn adopt_fragment_retargets_a_reused_child_when_its_ancestor_is_renamed() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let st = Arc::make_mut(&mut live.styles);
        // Live Parent has a different definition from the copied one; live Child matches.
        st.upsert(Style {
            id: "Parent".into(), name: "Parent".into(), kind: StyleKind::Paragraph, based_on: None,
            chr: CharProps { size: Some(20.0), ..Default::default() }, ..Default::default()
        });
        st.upsert(Style {
            id: "Child".into(), name: "Child".into(), kind: StyleKind::Paragraph,
            based_on: Some("Parent".into()), ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "Parent".into(), name: "Parent".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(10.0), ..Default::default() }, ..Default::default()
    });
    snap.upsert(Style {
        id: "Child".into(), name: "Child".into(), kind: StyleKind::Paragraph,
        based_on: Some("Parent".into()), ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("Child".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let snap = Arc::new(snap);
    let out = live.adopt_fragment_with_styles(&frag, &snap);
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let child_id = pasted.props.style.as_deref().unwrap();
    // The pasted Child must resolve to the copy-time inherited size 10, not the live 20.
    assert_eq!(live.styles.resolve_char(Some(child_id), &CharProps::default()).size, 10.0,
        "a reused child must follow the imported parent, not the live one");
    // Round-4: pasting the same Parent/Child a second time must reuse the already imported
    // Child (and its renamed Parent), not mint Child2 because `based_on` still says "Parent".
    let child_id = child_id.to_string();
    let count_after_first = live.styles.styles.len();
    let out2 = live.adopt_fragment_with_styles(&frag, &snap);
    let Block::Para(pasted2) = &out2.blocks[0] else { panic!() };
    assert_eq!(pasted2.props.style.as_deref(), Some(child_id.as_str()),
        "a second paste reuses the imported child instead of creating another");
    assert_eq!(live.styles.styles.len(), count_after_first,
        "a second paste adds no new styles");
}

/// Local review: apply the numbering remap before style equivalence. A copied ListStyle and the
/// live one both reference list 7 but with different definitions; adoption imports the copied
/// list under a fresh id, so reusing the live style would bind inherited numbering to the wrong
/// destination list.
#[test]
fn adopt_fragment_full_does_not_reuse_a_style_whose_list_was_remapped() {
    use crate::numbering::{AbstractNum, Num, Numbering};
    use crate::styles::{Style, StyleKind, StyleSheet};
    use crate::props::NumRef;
    let mut live = doc(&["target"]);
    // Match the snapshot's document defaults to the destination so an equivalence mismatch can
    // only come from the numbering remap — not from unrelated defaults (#10123 full review,
    // Eck9a). Destination has list 7 with a DIFFERENT label format than the copy.
    let (live_para, live_chr) = {
        let s = &live.styles;
        (s.default_para.clone(), s.default_chr.clone())
    };
    {
        Arc::make_mut(&mut live.numbering).abstracts.push(AbstractNum {
            id: 7, levels: vec![crate::numbering::Level { text: "%1)".into(), ..Default::default() }], ..Default::default()
        });
        Arc::make_mut(&mut live.numbering).nums.push(Num { id: 7, abstract_id: 7, ..Default::default() });
        Arc::make_mut(&mut live.styles).upsert(Style {
            id: "ListStyle".into(), name: "ListStyle".into(), kind: StyleKind::Paragraph, based_on: None,
            para: crate::ParaProps { numbering: Some(NumRef { num: 7, level: 0 }), ..Default::default() },
            ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.default_para = live_para;
    snap.default_chr = live_chr;
    snap.upsert(Style {
        id: "ListStyle".into(), name: "ListStyle".into(), kind: StyleKind::Paragraph, based_on: None,
        para: crate::ParaProps { numbering: Some(NumRef { num: 7, level: 0 }), ..Default::default() },
        ..Default::default()
    });
    let mut snap_num = Numbering::default();
    snap_num.abstracts.push(AbstractNum {
        id: 7, levels: vec![crate::numbering::Level { text: "%1.".into(), ..Default::default() }], ..Default::default()
    });
    snap_num.nums.push(Num { id: 7, abstract_id: 7, ..Default::default() });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("ListStyle".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let (out, map) = live.adopt_fragment_full(&frag, &Arc::new(snap), &Arc::new(snap_num));
    let copied_id = map.get(&7).copied().expect("copied list 7 must be imported under a fresh id");
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let sid = pasted.props.style.as_deref().unwrap();
    // The style actually used by the pasted text must reference the imported list, so its label
    // format is the copied one — not the live style's destination list 7.
    let used = live.styles.get(sid).unwrap();
    let used_num = used.para.numbering.as_ref().map(|n| n.num);
    assert_eq!(used_num, Some(copied_id),
        "an equivalent live style with the old list id must not be reused");
    let abstract_id = live.numbering.nums.iter().find(|n| n.id == copied_id).map(|n| n.abstract_id);
    let label = live.numbering.abstracts.iter().find(|a| Some(a.id) == abstract_id)
        .and_then(|a| a.levels.first()).map(|l| l.text.as_str());
    assert_eq!(label, Some("%1."), "the pasted list resolves through the imported label format");
}

/// R11: a copied num whose source abstract is missing must not bind to an unrelated destination
/// abstract with the same raw id (#10123 R11 review, edit.rs:2394).
#[test]
fn adopt_fragment_full_maps_an_unresolved_abstract_to_no_list() {
    use crate::numbering::{AbstractNum, ListKind, Num, Numbering};
    use crate::props::NumRef;
    use crate::styles::StyleSheet;
    let mut live = doc(&["target"]);
    // The destination happens to define abstract 42 (bullets) but has no num 7.
    Arc::make_mut(&mut live.numbering).abstracts.push(AbstractNum {
        id: 42, levels: crate::numbering::levels_for(ListKind::Bullet), ..Default::default()
    });
    let nums_before = live.numbering.nums.len();
    let mut snap_num = Numbering::default();
    snap_num.nums.push(Num { id: 7, abstract_id: 42, ..Default::default() });
    // No source abstract 42: the source showed no label for num 7.
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.numbering = Some(NumRef { num: 7, level: 0 });
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let (out, map) = live.adopt_fragment_full(&frag, &Arc::new(StyleSheet::empty()), &Arc::new(snap_num));
    assert_eq!(map.get(&7).copied(), Some(0), "an unresolved source list maps to no-list");
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    assert_eq!(pasted.props.numbering.map(|n| n.num), Some(0), "the pasted paragraph stays unnumbered");
    assert_eq!(live.numbering.nums.len(), nums_before, "no fresh num binds the raw abstract id");
    assert!(live.numbering.nums.iter().all(|n| n.abstract_id != 42));
}

/// Local review: collect inherited list IDs only from referenced styles. An unrelated style in
/// the copy sheet that references a list must not cause that list to be imported.
#[test]
fn adopt_fragment_full_imports_only_referenced_styles_lists() {
    use crate::numbering::{AbstractNum, ListKind, Num, Numbering};
    use crate::styles::{Style, StyleKind, StyleSheet};
    use crate::props::NumRef;
    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph, based_on: None,
        ..Default::default()
    });
    // An unrelated style references list 99; it must not be imported.
    snap.upsert(Style {
        id: "Unused".into(), name: "Unused".into(), kind: StyleKind::Paragraph, based_on: None,
        para: crate::ParaProps { numbering: Some(NumRef { num: 99, level: 0 }), ..Default::default() },
        ..Default::default()
    });
    let mut snap_num = Numbering::default();
    for id in [7u32, 99] {
        snap_num.abstracts.push(AbstractNum { id, levels: crate::numbering::levels_for(ListKind::Numbered), ..Default::default() });
        snap_num.nums.push(Num { id, abstract_id: id, ..Default::default() });
    }
    // The fragment references only Normal with direct list 7.
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("Normal".into());
    p.props.numbering = Some(NumRef { num: 7, level: 0 });
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let (_, map) = live.adopt_fragment_full(&frag, &Arc::new(snap), &Arc::new(snap_num));
    assert!(map.contains_key(&7), "the referenced list 7 is imported");
    assert!(!map.contains_key(&99), "a list referenced only by an unrelated style is not imported");
}

/// Local review: preserve copied spacing outside table-style overrides. Ordinary paragraphs must
/// keep the copy-time default spacing, while a table cell still lets the table style win.
#[test]
fn adopt_fragment_keeps_copied_spacing_for_ordinary_paragraphs() {
    use crate::props::LineSpacing;
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    // Destination defaults differ from the copy-time defaults, so the copied spacing is
    // distinguishable from the destination's own.
    Arc::make_mut(&mut live.styles).default_para.space_after = Some(0.0);
    Arc::make_mut(&mut live.styles).default_para.line_spacing = Some(LineSpacing::Multiple(1.0));
    let mut snap = StyleSheet::empty();
    snap.default_para.space_after = Some(8.0);
    snap.default_para.line_spacing = Some(LineSpacing::Multiple(1.15));
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
        based_on: None, default: true, ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("Normal".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    // No table: the copied spacing survives at the defaults layer.
    let plain = live.styles.resolve_para(&pasted.props);
    assert_eq!(plain.space_after, 8.0, "ordinary paragraph keeps the copy-time spacing");
    // With a table style: the table's spacing wins.
    let table_para = crate::ParaProps { space_after: Some(0.0), line_spacing: Some(LineSpacing::Multiple(1.0)), ..Default::default() };
    let in_table = live.styles.resolve_para_in(&pasted.props, Some(&table_para));
    assert_eq!(in_table.space_after, 0.0, "table style still overrides copied spacing");
}

/// Local review round 2: remap an imported style's list id only once. `copy_effective` already
/// holds the destination id; a second remap would chain it through an overlapping id.
#[test]
fn adopt_fragment_full_remaps_style_list_only_once() {
    use crate::numbering::{AbstractNum, ListKind, Num, Numbering};
    use crate::styles::{Style, StyleKind, StyleSheet};
    use crate::props::NumRef;
    let mut live = doc(&["target"]);
    // Destination owns num 1. Source owns lists 1 and 2, both referenced by the fragment, so
    // allocation maps 1 -> 2 (free after 1) and 2 -> 3. The fixture MUST have key 2 in num_map:
    // a style whose list was already remapped 1 -> 2 must not be chained again to 3.
    { Arc::make_mut(&mut live.numbering).add_list(ListKind::Numbered); }
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "S1".into(), name: "S1".into(), kind: StyleKind::Paragraph, based_on: None,
        para: crate::ParaProps { numbering: Some(NumRef { num: 1, level: 0 }), ..Default::default() },
        ..Default::default()
    });
    snap.upsert(Style {
        id: "S2".into(), name: "S2".into(), kind: StyleKind::Paragraph, based_on: None,
        para: crate::ParaProps { numbering: Some(NumRef { num: 2, level: 0 }), ..Default::default() },
        ..Default::default()
    });
    let mut snap_num = Numbering::default();
    for id in [1u32, 2] {
        snap_num.abstracts.push(AbstractNum { id, levels: crate::numbering::levels_for(ListKind::Numbered), ..Default::default() });
        snap_num.nums.push(Num { id, abstract_id: id, ..Default::default() });
    }
    let mut p1 = Paragraph::with_text("a", CharProps::default());
    p1.props.style = Some("S1".into());
    let mut p2 = Paragraph::with_text("b", CharProps::default());
    p2.props.style = Some("S2".into());
    let frag = Fragment::new(vec![Block::Para(p1), Block::Para(p2)], Default::default(), Default::default());
    let (out, map) = live.adopt_fragment_full(&frag, &Arc::new(snap), &Arc::new(snap_num));
    assert_eq!(map.get(&1).copied(), Some(2), "fixture: source list 1 allocated to 2");
    assert_eq!(map.get(&2).copied(), Some(3), "fixture: key 2 must exist so a second remap can chain 2 -> 3");
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let used = live.styles.get(pasted.props.style.as_deref().unwrap()).unwrap();
    let got = used.para.numbering.as_ref().map(|n| n.num);
    assert_eq!(got, map.get(&1).copied(), "style list id remapped exactly once (1->2), not chained to 3");
}

/// Local review round 2: collect `default_para.numbering` for a root style that inherits its
/// list from the document defaults, so the imported root does not bind to an unrelated list.
#[test]
fn adopt_fragment_full_collects_default_para_numbering() {
    use crate::numbering::{AbstractNum, ListKind, Num, Numbering};
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    snap.default_para.numbering = Some(crate::props::NumRef { num: 7, level: 0 });
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph, based_on: None,
        ..Default::default()
    });
    let mut snap_num = Numbering::default();
    snap_num.abstracts.push(AbstractNum { id: 7, levels: crate::numbering::levels_for(ListKind::Numbered), ..Default::default() });
    snap_num.nums.push(Num { id: 7, abstract_id: 7, ..Default::default() });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("Normal".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let (_, map) = live.adopt_fragment_full(&frag, &Arc::new(snap), &Arc::new(snap_num));
    assert!(map.contains_key(&7), "a list inherited from default_para.numbering is imported");
}

/// Local review round 2: importing more than one list must allocate DISTINCT destination ids.
/// A free_id call with a max captured before the loop hands out the same `max + 1` twice, so two
/// source lists collapse onto one destination list and the second style binds to the wrong one.
#[test]
fn adopt_fragment_full_allocates_distinct_ids_for_multiple_lists() {
    use crate::numbering::{AbstractNum, ListKind, Num, Numbering};
    use crate::props::NumRef;
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    // Destination owns num 1 (and its abstract). Importing source lists 5 and 6 must not reuse
    // a single id for both abstracts or both nums.
    { Arc::make_mut(&mut live.numbering).add_list(ListKind::Numbered); }
    let mut snap = StyleSheet::empty();
    for (sid, num) in [("S5", 5u32), ("S6", 6u32)] {
        snap.upsert(Style {
            id: sid.into(), name: sid.into(), kind: StyleKind::Paragraph, based_on: None,
            para: crate::ParaProps { numbering: Some(NumRef { num, level: 0 }), ..Default::default() },
            ..Default::default()
        });
    }
    let mut snap_num = Numbering::default();
    for id in [5u32, 6] {
        snap_num.abstracts.push(AbstractNum { id, levels: crate::numbering::levels_for(ListKind::Numbered), ..Default::default() });
        snap_num.nums.push(Num { id, abstract_id: id, ..Default::default() });
    }
    let mut p5 = Paragraph::with_text("a", CharProps::default());
    p5.props.style = Some("S5".into());
    let mut p6 = Paragraph::with_text("b", CharProps::default());
    p6.props.style = Some("S6".into());
    let frag = Fragment::new(vec![Block::Para(p5), Block::Para(p6)], Default::default(), Default::default());
    let (_, map) = live.adopt_fragment_full(&frag, &Arc::new(snap), &Arc::new(snap_num));
    let a = map.get(&5).copied().expect("list 5 imported");
    let b = map.get(&6).copied().expect("list 6 imported");
    assert_ne!(a, b, "two source lists must get two distinct destination ids (got {a})");
    let dest: std::collections::BTreeSet<u32> = live.numbering.nums.iter().map(|n| n.id).collect();
    let dest_abs: std::collections::BTreeSet<u32> = live.numbering.abstracts.iter().map(|n| n.id).collect();
    assert_eq!(dest.len(), live.numbering.nums.len(), "no duplicate num ids in destination");
    assert_eq!(dest_abs.len(), live.numbering.abstracts.len(), "no duplicate abstract ids in destination");
}

/// Local review round 2: undefined paragraph styles must see copied defaults, like explicit
/// Normal. A paragraph naming a style the sheet lacks falls back to Normal in resolution.
#[test]
fn undefined_style_uses_normal_copied_defaults() {
    use crate::props::LineSpacing;
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    Arc::make_mut(&mut live.styles).default_para.space_after = Some(0.0);
    Arc::make_mut(&mut live.styles).upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph, based_on: None,
        copied_default_para: Some(Box::new(crate::ParaProps {
            space_after: Some(8.0), line_spacing: Some(LineSpacing::Multiple(1.15)), ..Default::default()
        })),
        ..Default::default()
    });
    let undefined = crate::ParaProps { style: Some("DoesNotExist".into()), ..Default::default() };
    let explicit = crate::ParaProps { style: Some("Normal".into()), ..Default::default() };
    assert_eq!(live.styles.resolve_para(&undefined).space_after,
               live.styles.resolve_para(&explicit).space_after,
               "an undefined style and explicit Normal resolve to the same copied spacing");
}

/// R11: when the copied sheet has no Normal at all, implicit and undefined paragraph styles must
/// still follow the source document defaults rather than the destination's Normal
/// (#10123 R11 review, edit.rs:1990).
#[test]
fn adopt_fragment_invents_copy_time_normal_from_source_defaults() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let mut styles = Arc::make_mut(&mut live.styles);
        styles.upsert(Style {
            id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph, based_on: None,
            chr: CharProps { size: Some(9.0), ..Default::default() },
            para: crate::ParaProps { space_after: Some(1.0), ..Default::default() },
            ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.default_chr.size = Some(15.0);
    snap.default_para.space_after = Some(12.0);
    // Deliberately no Normal definition in `snap`.
    let implicit = Paragraph::with_text("implicit", CharProps::default());
    let mut undefined = Paragraph::with_text("undefined", CharProps::default());
    undefined.props.style = Some("Missing".into());
    let frag = Fragment::new(vec![Block::Para(implicit), Block::Para(undefined)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    for block in out.blocks {
        let Block::Para(p) = block else { panic!() };
        let id = p.props.style.as_deref().expect("both paragraphs get an explicit adopted style");
        assert_ne!(id, "Normal", "the destination Normal must not supply the formatting: {id}");
        assert_eq!(live.styles.resolve_char(Some(id), &CharProps::default()).size, 15.0);
        assert_eq!(live.styles.resolve_para(&p.props).space_after, 12.0);
    }
}

/// Local review round 3: adoption order must follow `based_on` links even when the chain is
/// longer than `StyleSheet::chain`'s 32-level resolution cap. A root at depth 34 must be
/// imported before its descendant so a renamed root stays visible to the child's reuse check.
#[test]
fn adopt_fragment_imports_root_beyond_resolution_chain_cap() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    // S0 (root) -> S1 -> ... -> S34; fragment references the leaf S34.
    snap.upsert(Style { id: "S0".into(), name: "S0".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: crate::CharProps { size: Some(99.0), ..Default::default() }, ..Default::default() });
    for i in 1..=34u32 {
        snap.upsert(Style { id: format!("S{i}"), name: format!("S{i}"), kind: StyleKind::Paragraph,
            based_on: Some(format!("S{}", i - 1)), ..Default::default() });
    }
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("S34".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let leaf = live.styles.get(pasted.props.style.as_deref().unwrap()).expect("leaf imported");
    // Walk the adopted parent links to the root; the copy-time root's 99pt must survive.
    let mut cur = leaf;
    let mut seen = std::collections::BTreeSet::new();
    while let Some(parent) = cur.based_on.as_deref() {
        if !seen.insert(parent) { break; }
        match live.styles.get(parent) { Some(s) => cur = s, None => break }
    }
    assert_eq!(cur.chr.size, Some(99.0), "the root beyond 32 levels was imported with its copy-time size");
}

/// Local review round 4: numbering collection must use the same adoption closure as style
/// import. A root imported at depth >32 that names a copy-time list must have that list imported
/// and remapped even though the 32-level rendering walk never reaches the root.
#[test]
fn adopt_fragment_full_collects_numbering_from_deep_root() {
    use crate::numbering::{AbstractNum, ListKind, Num, Numbering};
    use crate::props::NumRef;
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    // Destination owns list 7 (a different definition); the deep copy-time root also uses 7.
    { Arc::make_mut(&mut live.numbering).add_list(ListKind::Bullet); }
    let mut snap = StyleSheet::empty();
    snap.upsert(Style { id: "S0".into(), name: "S0".into(), kind: StyleKind::Paragraph, based_on: None,
        para: crate::ParaProps { numbering: Some(NumRef { num: 7, level: 0 }), ..Default::default() },
        ..Default::default() });
    for i in 1..=34u32 {
        snap.upsert(Style { id: format!("S{i}"), name: format!("S{i}"), kind: StyleKind::Paragraph,
            based_on: Some(format!("S{}", i - 1)), ..Default::default() });
    }
    let mut snap_num = Numbering::default();
    snap_num.abstracts.push(AbstractNum { id: 7, levels: crate::numbering::levels_for(ListKind::Numbered), ..Default::default() });
    snap_num.nums.push(Num { id: 7, abstract_id: 7, ..Default::default() });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("S34".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let (_, map) = live.adopt_fragment_full(&frag, &Arc::new(snap), &Arc::new(snap_num));
    assert!(map.contains_key(&7), "a list named by a deep root must be imported and remapped");
}

/// Local review round 3: a TABLE root style inherits `default_para.numbering` in
/// `style_with_defaults`, so the collector must import that list too (not just paragraph roots).
#[test]
fn adopt_fragment_full_collects_default_numbering_for_table_root() {
    use crate::numbering::{AbstractNum, ListKind, Num, Numbering};
    use crate::props::NumRef;
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    snap.default_para.numbering = Some(NumRef { num: 9, level: 0 });
    // A table style root with no list of its own; style_with_defaults folds in list 9.
    snap.upsert(Style { id: "TableGrid".into(), name: "Table Grid".into(), kind: StyleKind::Table,
        based_on: None, ..Default::default() });
    let mut snap_num = Numbering::default();
    snap_num.abstracts.push(AbstractNum { id: 9, levels: crate::numbering::levels_for(ListKind::Numbered), ..Default::default() });
    snap_num.nums.push(Num { id: 9, abstract_id: 9, ..Default::default() });
    let mut cell_p = Paragraph::with_text("x", CharProps::default());
    cell_p.props.style = Some("TableGrid".into());
    let mut table = crate::Table::new(1, 1, 100.0);
    table.rows[0].cells[0].blocks = vec![Arc::new(crate::Block::Para(cell_p))];
    let frag = Fragment::new(vec![Block::Table(table)], Default::default(), Default::default());
    let (_, map) = live.adopt_fragment_full(&frag, &Arc::new(snap), &Arc::new(snap_num));
    assert!(map.contains_key(&9), "a list inherited by a table root from default_para.numbering is imported");
}

/// Local review round 3: automatic-spacing flags must travel with their spacing amounts into
/// the defaults layer, so a table style turning auto-spacing back on is not reversed by the
/// imported paragraph style's copy-time auto flag.
#[test]
fn adopted_style_keeps_auto_spacing_in_defaults_layer() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    snap.default_para.space_after = Some(4.0);
    snap.default_para.space_after_auto = Some(true);
    snap.upsert(Style { id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
        based_on: None, ..Default::default() });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("Normal".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let adopted = live.styles.get(pasted.props.style.as_deref().unwrap()).unwrap();
    let defaults = adopted.copied_default_para.as_ref().expect("defaults layer present");
    assert_eq!(defaults.space_after_auto, Some(true), "copy-time auto flag parked in defaults layer");
    assert_eq!(adopted.para.space_after_auto, None, "auto flag cleared from the style so a table style can override");
}

/// Local review round 5: a copy-time FIXED spacing with no auto flag must not inherit the
/// destination's automatic-spacing default. Store an explicit `false` in the defaults layer.
#[test]
fn adopted_fixed_spacing_does_not_inherit_destination_auto() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    // Destination defaults to automatic after-spacing (14pt).
    Arc::make_mut(&mut live.styles).default_para.space_after_auto = Some(true);
    let mut snap = StyleSheet::empty();
    snap.default_para.space_after = Some(8.0); // fixed, no auto flag
    snap.upsert(Style { id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
        based_on: None, ..Default::default() });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("Normal".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let adopted = live.styles.get(pasted.props.style.as_deref().unwrap()).unwrap();
    let defaults = adopted.copied_default_para.as_ref().expect("defaults layer present");
    assert_eq!(defaults.space_after_auto, Some(false), "unset copy-time auto stored as explicit false");
    let resolved = live.styles.resolve_para(&pasted.props);
    assert_eq!(resolved.space_after, 8.0, "fixed 8pt wins over destination's automatic spacing");
}

/// Local review R10: a copy-time undefined paragraph style resolves through Normal. Adoption
/// must normalize it to the adopted Normal — even when Normal needs no rename — so it cannot
/// bind to an unrelated destination style that happens to reuse the undefined id.
#[test]
fn adopt_fragment_normalizes_undefined_style_to_normal() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    // The destination happens to define `Missing` with a distinct size.
    Arc::make_mut(&mut live.styles).upsert(Style {
        id: "Missing".into(), name: "Missing".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(99.0), ..Default::default() }, ..Default::default()
    });
    // Copy-time Normal was edited to 10 pt; the copied paragraph names an undefined `Missing`.
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(10.0), ..Default::default() }, ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("Missing".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let id = pasted.props.style.as_deref().unwrap();
    assert_ne!(id, "Missing", "undefined style must not bind to the unrelated destination style");
    assert_eq!(live.styles.resolve_char(Some(id), &CharProps::default()).size, 10.0,
               "the undefined reference follows the copy-time Normal");
}

/// R11: a style referenced only by an imported numbering level must be adopted and remapped;
/// otherwise the level binds to an unrelated destination style with the same raw id
/// (#10123 R11 review, edit.rs:2084).
#[test]
fn adopt_fragment_full_imports_a_list_level_only_style() {
    use crate::numbering::{AbstractNum, Level, Num, Numbering};
    use crate::props::NumRef;
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    Arc::make_mut(&mut live.styles).upsert(Style {
        id: "H".into(), name: "H".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(20.0), ..Default::default() }, ..Default::default()
    });
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "H".into(), name: "H".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
    });
    let mut level = Level::default();
    level.style = Some("H".into());
    let mut snap_num = Numbering::default();
    snap_num.abstracts.push(AbstractNum { id: 7, levels: vec![level], ..Default::default() });
    snap_num.nums.push(Num { id: 7, abstract_id: 7, ..Default::default() });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.numbering = Some(NumRef { num: 7, level: 0 });
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let (_, map) = live.adopt_fragment_full(&frag, &Arc::new(snap), &Arc::new(snap_num));
    let num_id = map.get(&7).copied().expect("list 7 imported");
    let abs_id = live.numbering.nums.iter().find(|n| n.id == num_id).unwrap().abstract_id;
    let linked = live.numbering.abstracts.iter().find(|a| a.id == abs_id).unwrap()
        .levels[0].style.clone().expect("the level keeps a style link");
    assert_ne!(linked, "H", "the level must not bind to the unrelated destination H");
    assert_eq!(live.styles.resolve_char(Some(&linked), &CharProps::default()).size, 12.0);
    assert_eq!(live.styles.resolve_char(Some("H"), &CharProps::default()).size, 20.0,
               "the destination style is untouched");
}

/// R11: `next` is a style dependency. A freshly imported A must not hand Enter at the end of the
/// pasted paragraph to an unrelated destination B with the same id (#10123 R11 review,
/// edit.rs:2096).
#[test]
fn adopt_fragment_imports_follow_on_next_style() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    Arc::make_mut(&mut live.styles).upsert(Style {
        id: "B".into(), name: "B".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(20.0), ..Default::default() }, ..Default::default()
    });
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph, based_on: None,
        next: Some("B".into()), chr: CharProps { size: Some(10.0), ..Default::default() },
        ..Default::default()
    });
    snap.upsert(Style {
        id: "B".into(), name: "B".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("A".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let aid = pasted.props.style.as_deref().unwrap();
    let next = live.styles.get(aid).unwrap().next.as_deref().expect("A keeps a follow-on style");
    assert_ne!(next, "B", "the follow-on link must not point at the unrelated destination B");
    assert_eq!(live.styles.resolve_char(Some(next), &CharProps::default()).size, 12.0);
    assert_eq!(live.styles.resolve_char(Some("B"), &CharProps::default()).size, 20.0);
}

/// R11: an inline clipboard paste takes only the source runs, so the outer paragraph's numbering
/// must not install an unused list definition (#10123 R11 review, edit.rs:2276).
#[test]
fn inline_adoption_does_not_import_the_outer_paragraph_list() {
    use crate::numbering::{AbstractNum, ListKind, Num, Numbering};
    use crate::props::NumRef;
    use crate::styles::StyleSheet;
    let mut live = doc(&["target"]);
    let nums_before = live.numbering.nums.len();
    let mut snap_num = Numbering::default();
    snap_num.abstracts.push(AbstractNum {
        id: 7, levels: crate::numbering::levels_for(ListKind::Numbered), ..Default::default()
    });
    snap_num.nums.push(Num { id: 7, abstract_id: 7, ..Default::default() });
    let mut p = Paragraph::with_text("word", CharProps::default());
    p.props.numbering = Some(NumRef { num: 7, level: 0 });
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let (_, map) = live.adopt_fragment_full_with_numbering(
        &frag, &Arc::new(StyleSheet::empty()), &Arc::new(snap_num), false,
    );
    assert!(!map.contains_key(&7), "an inline-only paste does not adopt the outer list");
    assert_eq!(live.numbering.nums.len(), nums_before, "no list definition is added");
}

/// Local R11 review: style and numbering dependencies must reach a fixed point. `A.next = B` and
/// `B` uses list 7, but no copied paragraph names B or 7; both must still be adopted with a
/// remapped list (#10123 local R11 review, edit.rs:2452).
#[test]
fn adoption_closes_next_style_and_numbering_dependencies_together() {
    use crate::numbering::{AbstractNum, ListKind, Num, Numbering};
    use crate::props::NumRef;
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    Arc::make_mut(&mut live.numbering).abstracts.push(AbstractNum {
        id: 7, levels: crate::numbering::levels_for(ListKind::Bullet), ..Default::default()
    });
    Arc::make_mut(&mut live.numbering).nums.push(Num { id: 7, abstract_id: 7, ..Default::default() });
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph, based_on: None,
        next: Some("B".into()), ..Default::default()
    });
    snap.upsert(Style {
        id: "B".into(), name: "B".into(), kind: StyleKind::Paragraph, based_on: None,
        para: crate::ParaProps { numbering: Some(NumRef { num: 7, level: 0 }), ..Default::default() },
        ..Default::default()
    });
    let mut snap_num = Numbering::default();
    snap_num.abstracts.push(AbstractNum {
        id: 7, levels: crate::numbering::levels_for(ListKind::Numbered), ..Default::default()
    });
    snap_num.nums.push(Num { id: 7, abstract_id: 7, ..Default::default() });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("A".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let (_, map) = live.adopt_fragment_full(&frag, &Arc::new(snap), &Arc::new(snap_num));
    let list = map.get(&7).copied().expect("the follow-on style's list is imported");
    assert_ne!(list, 7, "the copied list must not bind to the destination list 7");
    let b = live.styles.get("B").expect("follow-on style imported");
    assert_eq!(b.para.numbering.map(|n| n.num), Some(list), "B uses the adopted list");
}

/// Local R11 review: an otherwise equivalent style cannot be reused when its `next` target was
/// imported under a different id (#10123 local R11 review, edit.rs:2140).
#[test]
fn adoption_does_not_reuse_a_style_with_a_remapped_next_target() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let mut styles = Arc::make_mut(&mut live.styles);
        styles.upsert(Style {
            id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph, based_on: None,
            next: Some("B".into()), chr: CharProps { size: Some(10.0), ..Default::default() },
            ..Default::default()
        });
        styles.upsert(Style {
            id: "B".into(), name: "B".into(), kind: StyleKind::Paragraph, based_on: None,
            chr: CharProps { size: Some(20.0), ..Default::default() }, ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph, based_on: None,
        next: Some("B".into()), chr: CharProps { size: Some(10.0), ..Default::default() },
        ..Default::default()
    });
    snap.upsert(Style {
        id: "B".into(), name: "B".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("A".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let aid = pasted.props.style.as_deref().unwrap();
    assert_ne!(aid, "A", "reusing A would keep Enter on the destination B");
    let next = live.styles.get(aid).unwrap().next.as_deref().unwrap();
    assert_ne!(next, "B", "the follow-on style was remapped");
    assert_eq!(live.styles.resolve_char(Some(next), &CharProps::default()).size, 12.0);
}

/// Local R11 review round2: a `based_on`/`next` cycle has no topological order. The first member
/// must still be allocated before the other one's reuse decision, so a changed A is imported and
/// its follow-on B inherits the copied A rather than the destination A
/// (#10123 local R11 review, edit.rs:2218).
#[test]
fn adoption_resolves_a_based_on_next_style_cycle() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let mut styles = Arc::make_mut(&mut live.styles);
        styles.upsert(Style {
            id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph, based_on: None,
            next: Some("B".into()), chr: CharProps { size: Some(20.0), ..Default::default() },
            ..Default::default()
        });
        styles.upsert(Style {
            id: "B".into(), name: "B".into(), kind: StyleKind::Paragraph,
            based_on: Some("A".into()), ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph, based_on: None,
        next: Some("B".into()), chr: CharProps { size: Some(12.0), ..Default::default() },
        ..Default::default()
    });
    snap.upsert(Style {
        id: "B".into(), name: "B".into(), kind: StyleKind::Paragraph,
        based_on: Some("A".into()), ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("A".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let aid = pasted.props.style.as_deref().unwrap();
    assert_ne!(aid, "A", "the changed A must be imported rather than reused");
    let next = live.styles.get(aid).unwrap().next.as_deref().unwrap();
    assert_ne!(next, "B", "the follow-on must be imported too");
    assert_eq!(live.styles.get(next).unwrap().based_on.as_deref(), Some(aid),
               "the imported B inherits the imported A");
    assert_eq!(live.styles.resolve_char(Some(next), &CharProps::default()).size, 12.0);
    assert_eq!(live.styles.resolve_char(Some("B"), &CharProps::default()).size, 20.0,
               "the destination cycle is untouched");
}

/// Local R11 review round3: a self-referential `next` link is also a cycle. A dependant style
/// that matches the live copy must not be reused while its parent's destination id is unresolved
/// (#10123 local R11 review, edit.rs:2227).
#[test]
fn adoption_resolves_a_self_next_parent_before_its_dependant() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let mut styles = Arc::make_mut(&mut live.styles);
        styles.upsert(Style {
            id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph, based_on: None,
            next: Some("Normal".into()), chr: CharProps { size: Some(20.0), ..Default::default() },
            ..Default::default()
        });
        styles.upsert(Style {
            id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph,
            based_on: Some("Normal".into()), ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph, based_on: None,
        next: Some("Normal".into()), chr: CharProps { size: Some(12.0), ..Default::default() },
        ..Default::default()
    });
    snap.upsert(Style {
        id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph,
        based_on: Some("Normal".into()), ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("A".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let aid = pasted.props.style.as_deref().unwrap();
    assert_ne!(aid, "A", "A must not inherit the destination Normal after Normal is renamed");
    assert_eq!(live.styles.resolve_char(Some(aid), &CharProps::default()).size, 12.0);
    assert_eq!(live.styles.resolve_char(Some("Normal"), &CharProps::default()).size, 20.0);
}

/// Local R11 review round5: a self-referential `next` style whose `based_on` was imported under a
/// new id must not be reused as the live style — reused styles skip the link rewrite, so the paste
/// would silently inherit the *changed* live base instead of the copied one (#10123).
#[test]
fn self_loop_reuse_applies_external_renames_before_comparison() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let mut styles = Arc::make_mut(&mut live.styles);
        styles.upsert(Style {
            id: "Base".into(), name: "Base".into(), kind: StyleKind::Paragraph,
            chr: CharProps { size: Some(20.0), ..Default::default() }, ..Default::default()
        });
        styles.upsert(Style {
            id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
            based_on: Some("Base".into()), next: Some("P".into()), ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "Base".into(), name: "Base".into(), kind: StyleKind::Paragraph,
        chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
    });
    snap.upsert(Style {
        id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
        based_on: Some("Base".into()), next: Some("P".into()), ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("P".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let pid = pasted.props.style.as_deref().unwrap();
    assert_ne!(pid, "P", "reusing live P would inherit the changed live Base");
    assert_eq!(live.styles.get(pid).unwrap().based_on.as_deref(), Some("Base1"));
    assert_eq!(live.styles.get(pid).unwrap().next.as_deref(), Some(pid), "self link stays self");
    assert_eq!(live.styles.resolve_char(Some(pid), &CharProps::default()).size, 12.0);
    assert_eq!(live.styles.resolve_char(Some("P"), &CharProps::default()).size, 20.0);
}

/// Local R11 review round5: a reciprocal `linked` pair is one style component. When both live
/// definitions already match the copy, repeated pastes must reuse that pair instead of minting
/// P1/C1, P2/C2 (#10123).
#[test]
fn reciprocal_linked_component_is_reused_as_a_whole() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let mut styles = Arc::make_mut(&mut live.styles);
        styles.upsert(Style {
            id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
            linked: Some("C".into()), ..Default::default()
        });
        styles.upsert(Style {
            id: "C".into(), name: "C".into(), kind: StyleKind::Character,
            linked: Some("P".into()), ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.default_chr = live.styles.default_chr.clone();
    snap.default_para = live.styles.default_para.clone();
    snap.upsert(Style {
        id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
        linked: Some("C".into()), ..Default::default()
    });
    snap.upsert(Style {
        id: "C".into(), name: "C".into(), kind: StyleKind::Character,
        linked: Some("P".into()), ..Default::default()
    });
    let mk = || {
        let mut p = Paragraph::with_text("x", CharProps::default());
        p.props.style = Some("P".into());
        Fragment::new(vec![Block::Para(p)], Default::default(), Default::default())
    };
    let snap = Arc::new(snap);
    let before = live.styles.styles.len();
    let out1 = live.adopt_fragment_with_styles(&mk(), &snap);
    let id1 = match &out1.blocks[0] { Block::Para(p) => p.props.style.clone().unwrap(), _ => unreachable!() };
    assert_eq!(id1, "P", "the matching live pair is reused");
    assert_eq!(live.styles.styles.len(), before, "no styles added for the first paste");
    let out2 = live.adopt_fragment_with_styles(&mk(), &snap);
    let id2 = match &out2.blocks[0] { Block::Para(p) => p.props.style.clone().unwrap(), _ => unreachable!() };
    assert_eq!(id2, "P");
    assert_eq!(live.styles.styles.len(), before, "no P1/C1 pair on a repeated paste");
}

/// Local R11 review round5: a self-referential ordinary table style must not be collapsed into a
/// live Normal Table with the same normalized definition — resolution ignores Normal Table's own
/// parts, so the copied fill would disappear (#10123).
#[test]
fn self_loop_table_style_is_not_reused_as_normal_table() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let blue = crate::Rgb(0, 0, 0xFF);
    let mut live = doc(&["target"]);
    Arc::make_mut(&mut live.styles).upsert(Style {
        id: "TableNormal".into(), name: "Normal Table".into(), kind: StyleKind::Table,
        next: Some("TableNormal".into()),
        table: Some(crate::styles::TableStyleParts { fill: Some(blue), ..Default::default() }),
        ..Default::default()
    });
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "Gridish".into(), name: "Gridish".into(), kind: StyleKind::Table,
        next: Some("Gridish".into()),
        table: Some(crate::styles::TableStyleParts { fill: Some(blue), ..Default::default() }),
        ..Default::default()
    });
    let mut p = Paragraph::with_text("cell", CharProps::default());
    let mut t = Table::new(1, 1, 100.0);
    t.props.style = Some("Gridish".into());
    if let Some(cell) = t.rows[0].cells.get_mut(0) { cell.blocks.push(crate::para_block(p)); }
    let frag = Fragment::new(vec![Block::Table(t)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Table(pasted) = &out.blocks[0] else { panic!() };
    let style_id = pasted.props.style.as_deref().unwrap();
    assert_eq!(style_id, "Gridish", "an ordinary self-loop table style keeps its own id");
    assert_eq!(live.styles.get(style_id).unwrap().table.as_ref().and_then(|t| t.fill), Some(blue));
}

/// Local R11 review round6: `@self` is a legal Word style ID. A copied self-link must not be
/// mistaken for a live style whose id literally spells `@self`, even when the rest of the
/// component matches — otherwise the reciprocal-pair reuse would keep the wrong inheritance
/// graph (#10123).
#[test]
fn a_literal_self_style_id_is_not_a_self_link() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let mut styles = Arc::make_mut(&mut live.styles);
        styles.upsert(Style {
            id: "@self".into(), name: "Literal".into(), kind: StyleKind::Paragraph,
            chr: CharProps { size: Some(20.0), ..Default::default() }, ..Default::default()
        });
        styles.upsert(Style {
            id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
            based_on: Some("@self".into()), linked: Some("C".into()),
            chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
        });
        styles.upsert(Style {
            id: "C".into(), name: "C".into(), kind: StyleKind::Character,
            linked: Some("P".into()), ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.default_chr = live.styles.default_chr.clone();
    snap.default_para = live.styles.default_para.clone();
    snap.upsert(Style {
        id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
        based_on: Some("P".into()), linked: Some("C".into()),
        chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
    });
    snap.upsert(Style {
        id: "C".into(), name: "C".into(), kind: StyleKind::Character,
        linked: Some("P".into()), ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("P".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let pid = pasted.props.style.as_deref().unwrap();
    assert_ne!(pid, "P", "a live style based on the literal @self must not be reused");
    assert_eq!(live.styles.get(pid).unwrap().based_on.as_deref(), Some(pid),
               "the copied self-link is remapped to the imported style");
}

/// Local review F5/F6: a whole cyclic component reused as a set of prior imports (P1/C1) must be
/// found even though the import ids differ from the source ids. The candidate key ignores links
/// and validates them under the mapping, so the reciprocal back-links match. External dependency
/// renames (Base -> Base1) must be applied in that validation too.
#[test]
fn adopt_fragment_reuses_a_renamed_cyclic_component_as_a_whole() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    // Live P changed, so the copied P/C component cannot reuse live P and is imported as P1/C1.
    {
        let st = Arc::make_mut(&mut live.styles);
        st.default_chr = crate::CharProps { size: Some(11.0), ..Default::default() };
        st.upsert(Style {
            id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
            linked: Some("C".into()), chr: CharProps { size: Some(20.0), ..Default::default() },
            ..Default::default()
        });
        st.upsert(Style {
            id: "C".into(), name: "C".into(), kind: StyleKind::Character,
            linked: Some("P".into()), ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.default_chr = crate::CharProps { size: Some(11.0), ..Default::default() };
    snap.upsert(Style {
        id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
        linked: Some("C".into()), chr: CharProps { size: Some(12.0), ..Default::default() },
        ..Default::default()
    });
    snap.upsert(Style {
        id: "C".into(), name: "C".into(), kind: StyleKind::Character,
        linked: Some("P".into()), ..Default::default()
    });
    let frag = || {
        let mut p = Paragraph::with_text("x", CharProps::default());
        p.props.style = Some("P".into());
        Fragment::new(vec![Block::Para(p)], Default::default(), Default::default())
    };
    let snap = Arc::new(snap);
    live.adopt_fragment_with_styles(&frag(), &snap);
    let count1 = live.styles.styles.len();
    let out2 = live.adopt_fragment_with_styles(&frag(), &snap);
    let Block::Para(p2) = &out2.blocks[0] else { panic!() };
    let pid2 = p2.props.style.as_deref().unwrap();
    assert_eq!(live.styles.styles.len(), count1,
        "a second paste must reuse the P1/C1 import as a whole, not add P2/C2 ({pid2})");
    // The reused paragraph style keeps the copy-time 12pt, never the changed live 20pt.
    assert_eq!(live.styles.resolve_char(Some(pid2), &CharProps::default()).size, 12.0,
        "the whole component reused the prior import, not the live definition");
}

/// Local review F7: a singleton cyclic built-in style (P.next=P) imported once as P1 with
/// `builtin=false` must be reused on the next paste. Comparing the source `builtin=true` against
/// the alias used to mint P2 each time.
#[test]
fn adopt_fragment_reuses_builtin_self_next_alias() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let st = Arc::make_mut(&mut live.styles);
        st.upsert(Style {
            id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
            next: Some("P".into()), builtin: true,
            chr: CharProps { size: Some(30.0), ..Default::default() }, ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "P".into(), name: "P".into(), kind: StyleKind::Paragraph,
        next: Some("P".into()), builtin: true,
        chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
    });
    let frag = || {
        let mut p = Paragraph::with_text("x", CharProps::default());
        p.props.style = Some("P".into());
        Fragment::new(vec![Block::Para(p)], Default::default(), Default::default())
    };
    let snap = Arc::new(snap);
    let out1 = live.adopt_fragment_with_styles(&frag(), &snap);
    let Block::Para(p1) = &out1.blocks[0] else { panic!() };
    let pid1 = p1.props.style.as_deref().unwrap().to_string();
    assert_ne!(pid1, "P", "the changed live P forces an import");
    let count1 = live.styles.styles.len();
    let out2 = live.adopt_fragment_with_styles(&frag(), &snap);
    let Block::Para(p2) = &out2.blocks[0] else { panic!() };
    assert_eq!(p2.props.style.as_deref(), Some(pid1.as_str()),
        "the built-in self-next alias must be reused, not copied again");
    assert_eq!(live.styles.styles.len(), count1, "no P2 alias");
}

/// Local review F8: a style whose `next` names an id the source sheet never defined is normalized
/// to copy-time Normal on install; a second paste must reuse that import instead of minting an
/// alias because the comparison still reads the undefined target.
#[test]
fn adopt_fragment_reuses_style_with_undefined_next() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        Arc::make_mut(&mut live.styles).upsert(Style {
            id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph,
            next: Some("Missing".into()), chr: CharProps { size: Some(30.0), ..Default::default() },
            ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.upsert(Style {
        id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph,
        next: Some("Missing".into()), chr: CharProps { size: Some(12.0), ..Default::default() },
        ..Default::default()
    });
    let frag = || {
        let mut p = Paragraph::with_text("x", CharProps::default());
        p.props.style = Some("A".into());
        Fragment::new(vec![Block::Para(p)], Default::default(), Default::default())
    };
    let snap = Arc::new(snap);
    let out1 = live.adopt_fragment_with_styles(&frag(), &snap);
    let Block::Para(p1) = &out1.blocks[0] else { panic!() };
    let aid1 = p1.props.style.as_deref().unwrap().to_string();
    let count1 = live.styles.styles.len();
    let out2 = live.adopt_fragment_with_styles(&frag(), &snap);
    let Block::Para(p2) = &out2.blocks[0] else { panic!() };
    assert_eq!(p2.props.style.as_deref(), Some(aid1.as_str()),
        "the import with undefined next normalized to Normal must be reused");
    assert_eq!(live.styles.styles.len(), count1, "no alias from the undefined-target mismatch");
}

/// Local review F10: a fully symmetric cyclic ring admits no injective mapping to a set of
/// self-linked destinations. The bounded search must terminate and fall back to importing rather
/// than enumerate every permutation.
#[test]
fn adopt_fragment_handles_a_symmetric_ring_without_blowing_up() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    let mut snap = StyleSheet::empty();
    // #10123 review: give both sheets the same defaults so `Root` is reused as-is (no rename);
    // otherwise every destination candidate fails the external-parent check at the first ring
    // member and the search never runs, hiding a missing budget.
    snap.default_para = live.styles.default_para.clone();
    snap.default_chr = live.styles.default_chr.clone();
    let n = 12usize;
    for i in 0..n {
        let id = format!("S{i}");
        // Every source style is identical except for its id; `next` forms a ring. All share a
        // defined parent so `style_with_defaults` does not fold document defaults into the key —
        // otherwise the root-only `copied_default_para` would differ from the stored destination
        // and every candidate list would be empty, so the search never ran (local review round3).
        snap.upsert(Style {
            id: id.clone(), name: id.clone(), kind: StyleKind::Paragraph,
            based_on: Some("Root".into()), next: Some(format!("S{}", (i + 1) % n)),
            chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
        });
    }
    let root = || Style {
        id: "Root".into(), name: "Root".into(), kind: StyleKind::Paragraph, based_on: None,
        chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
    };
    snap.upsert(root());
    // Live destinations use DIFFERENT ids (T0..T11) but matching non-link fields, so the candidate
    // key matches and the search really runs. All self-link: no mapping satisfies the ring, so
    // the bounded search must fall back to importing. Using a different size here would make the
    // key comparison reject candidates before any link is checked and hide a broken budget.
    {
        let st = Arc::make_mut(&mut live.styles);
        st.upsert(root());
        for i in 0..2 * n {
            let id = format!("T{i}");
            st.upsert(Style {
                id: id.clone(), name: id.clone(), kind: StyleKind::Paragraph,
                based_on: Some("Root".into()), next: Some(id.clone()),
                chr: CharProps { size: Some(12.0), ..Default::default() },
                ..Default::default()
            });
        }
    }
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("S0".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    // Must complete (bounded search) and import the whole component with a valid ring of 12
    // distinct ids — not collapse into the self-linked T styles. The search must actually run and
    // exhaust its trial budget before falling back (#10123 review).
    super::SEARCH_TRIALS.with(|trials| trials.set(0));
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let trials = super::SEARCH_TRIALS.with(|trials| trials.get());
    assert_eq!(trials, 100_000, "the bounded search spends its full trial budget before falling back");
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    let mut seen = std::collections::BTreeSet::new();
    let mut cur_id = pasted.props.style.as_deref().unwrap().to_string();
    for _ in 0..=n {
        seen.insert(cur_id.clone());
        let Some(next) = live.styles.get(&cur_id).expect("ring member imported").next.clone() else { break };
        cur_id = next;
    }
    assert_eq!(seen.len(), n, "the full ring was imported under fresh ids, not reused as T styles");
    assert!(!seen.iter().any(|id| id.starts_with('T')), "no self-linked T style was reused");
}

/// Local review round2 (edit.rs:2639): a style whose `based_on` names an undefined id falls back
/// to copy-time Normal. That Normal must be adopted *before* the style's reuse check, or the style
/// reuses the live version and keeps inheriting the live Normal's formatting instead of the
/// copied one.
#[test]
fn adopt_fragment_undefined_parent_follows_copy_time_normal_not_live() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut live = doc(&["target"]);
    {
        let st = Arc::make_mut(&mut live.styles);
        st.upsert(Style {
            id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph, based_on: None,
            default: true, chr: CharProps { size: Some(20.0), ..Default::default() }, ..Default::default()
        });
        // Live A already points at Normal and is otherwise identical to the copy.
        st.upsert(Style {
            id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph,
            based_on: Some("Normal".into()), ..Default::default()
        });
    }
    let mut snap = StyleSheet::empty();
    snap.default_chr = CharProps { size: Some(12.0), ..Default::default() };
    snap.upsert(Style {
        id: "Normal".into(), name: "Normal".into(), kind: StyleKind::Paragraph, based_on: None,
        default: true, chr: CharProps { size: Some(12.0), ..Default::default() }, ..Default::default()
    });
    snap.upsert(Style {
        id: "A".into(), name: "A".into(), kind: StyleKind::Paragraph,
        based_on: Some("Missing".into()), ..Default::default()
    });
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.props.style = Some("A".into());
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), Default::default());
    let out = live.adopt_fragment_with_styles(&frag, &Arc::new(snap));
    let Block::Para(pasted) = &out.blocks[0] else { panic!() };
    assert_eq!(live.styles.resolve_char(pasted.props.style.as_deref(), &CharProps::default()).size,
               12.0, "A must inherit the copy-time Normal (12pt), not the live Normal (20pt)");
}

