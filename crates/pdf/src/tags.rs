use std::collections::{HashMap, HashSet, VecDeque};
use std::iter::Peekable;
use std::vec::IntoIter;

use super::{
    ArtifactType, DocPath, Document, Draw, GraphicKind, ListNumbering, Node, NonZeroU32, StoryRef, TableHeaderScope, Tag, TagGroup, TagKind, TagTree,
};
use wordcraft_doc::{MAX_TEXT_BOX_DEPTH, PartKind, para::InlineObject, section::NumFormat};

/// A chart's or diagram's alt text: its own, else what it is ("chart", "diagram").
pub(crate) fn graphic_alt(alt: &str, kind: GraphicKind) -> &str {
    if alt.trim().is_empty() { kind.noun() } else { alt }
}

/// A picture, or a rotation or clip holding one at any depth (a rotated group's turned members, a
/// turned picture cut at its line).
pub(crate) fn holds_picture(d: &Draw) -> bool {
    match d {
        Draw::Image { .. } => true,
        Draw::Rotated { items, .. } | Draw::Clip { items, .. } => items.iter().any(holds_picture),
        _ => false,
    }
}

/// Text, or a rotation (or clip) holding it at any depth: a turned text box's lines.
pub(crate) fn holds_text(d: &Draw) -> bool {
    match d {
        Draw::Glyphs { .. } | Draw::Turned { .. } => true,
        Draw::Rotated { items, .. } | Draw::Clip { items, .. } => items.iter().any(holds_text),
        _ => false,
    }
}

/// The alt text of an inline figure: a graphic's (see [`graphic_alt`]) or a described shape's.
pub(crate) fn figure_alt(alt: &str, kind: Option<GraphicKind>) -> &str {
    match kind {
        Some(k) => graphic_alt(alt, k),
        None => alt,
    }
}

/// A structure element being collected (one per paragraph or figure).
pub(crate) struct TagEntry {
    pub(crate) kind: TagKind,
    pub(crate) children: Vec<Node>,
    /// Paragraph this entry belongs to, for grouping text boxes and nesting table cells.
    pub(crate) source: Option<(StoryRef, DocPath)>,
    /// Where it is first read: the page (in the order pages are drawn) and the place there of
    /// the item it came from (`Page::reading`). The tree is in this order, not the drawing order.
    pub(crate) at: (usize, usize),
    /// The list this paragraph is an item of.
    pub(crate) list: Option<ListKind>,
    /// A list item's number or bullet.
    pub(crate) label: Vec<Node>,
}

impl TagEntry {
    pub(crate) fn new(kind: TagKind, children: Vec<Node>, source: Option<(StoryRef, DocPath)>, at: (usize, usize)) -> Self {
        Self { kind, children, source, at, list: None, label: Vec::new() }
    }
}

/// The list an item is in. Items one after another with the same one are in one `L`.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ListKind {
    /// The numbering instance (`w:num`).
    pub(crate) num: u32,
    pub(crate) level: u8,
    pub(crate) numbering: ListNumbering,
}

/// The PDF `ListNumbering` of a list level's number format.
pub(crate) fn list_numbering(format: NumFormat) -> ListNumbering {
    match format {
        NumFormat::Bullet => ListNumbering::Disc,
        NumFormat::Decimal | NumFormat::DecimalZero | NumFormat::DecimalFullWidth | NumFormat::DecimalHalfWidth | NumFormat::DecimalFullWidth2 => {
            ListNumbering::Decimal
        }
        NumFormat::LowerRoman => ListNumbering::LowerRoman,
        NumFormat::UpperRoman => ListNumbering::UpperRoman,
        NumFormat::LowerLetter => ListNumbering::LowerAlpha,
        NumFormat::UpperLetter => ListNumbering::UpperAlpha,
        _ => ListNumbering::None,
    }
}

/// What the content being drawn is, for tagging.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Role<'a> {
    /// Paragraph content of the structure entry at this index.
    Para(usize),
    /// Header/footer, decorations: not part of the structure.
    Artifact(ArtifactType),
    /// A figure (its own `Figure`), optionally anchored to `(story, path)`.
    Figure(Option<(StoryRef, &'a DocPath)>),
}

enum StructNode {
    Leaf(TagGroup),
    Item(ItemNode),
    Table(TableNode),
    TextBox { part: u32, page: usize, children: Vec<StructNode> },
}

/// A list item: its paragraph, with the pictures in it and its text on later pages.
struct ItemNode {
    source: (StoryRef, DocPath),
    list: ListKind,
    label: Vec<Node>,
    body: Vec<Node>,
}

struct TableNode {
    story: StoryRef,
    path: DocPath,
    /// The page (`TagEntry::at`) of the last entry put in it.
    page: usize,
    rows: Vec<RowNode>,
}

struct RowNode {
    index: usize,
    cells: Vec<CellNode>,
}

struct CellNode {
    index: usize,
    children: Vec<StructNode>,
}

/// The paragraph each text box is anchored in; `None` for a box anchored in more than one.
type Anchors = HashMap<u32, Option<(StoryRef, DocPath)>>;

/// From the paragraphs being tagged, so only what is exported is looked at.
fn box_anchors(doc: &Document, tags: &[TagEntry]) -> Anchors {
    let mut found = Anchors::new();
    if !doc.parts.values().any(|p| p.kind == PartKind::TextBox) {
        return found;
    }
    let mut seen = HashSet::new();
    for source in tags.iter().filter_map(|e| e.source.as_ref()).filter(|s| seen.insert(*s)) {
        let Some(para) = doc.para(source.0, &source.1) else { continue };
        for id in para.objects.iter().flat_map(InlineObject::text_boxes) {
            let anchor = found.entry(id).or_insert_with(|| Some(source.clone()));
            if anchor.as_ref() != Some(source) {
                *anchor = None;
            }
        }
    }
    found
}

fn is_box(doc: &Document, id: u32) -> bool {
    doc.parts.get(&id).is_some_and(|p| p.kind == PartKind::TextBox)
}

/// The paragraph in a table cell that box `id`'s section goes with, when that table is in a
/// story whose tables stand at the root (the body, a note). Otherwise the section stays at the
/// root: also for linked boxes and boxes anchored in a table inside a text box.
fn anchor_cell<'a>(doc: &Document, anchors: &'a Anchors, linked: &HashSet<u32>, mut id: u32) -> Option<&'a (StoryRef, DocPath)> {
    for _ in 0..=MAX_TEXT_BOX_DEPTH {
        if linked.contains(&id) {
            return None;
        }
        let anchor = anchors.get(&id)?.as_ref()?;
        // A cell's path: block, row, cell, block.
        let in_cell = anchor.1.0.len() >= 4;
        match anchor.0 {
            // A box anchored straight in another box's text goes where that one does.
            StoryRef::Part(outer) if is_box(doc, outer) && !in_cell => id = outer,
            StoryRef::Part(outer) if is_box(doc, outer) => return None,
            _ => return in_cell.then_some(anchor),
        }
    }
    None
}

/// Build the structure tree in reading order. A text box has its own section at its anchor.
/// Within it, paragraphs, figures and tables keep the same structure as in the body.
pub(crate) fn build_tag_tree(doc: &Document, tags: Vec<TagEntry>) -> TagTree {
    let anchors = box_anchors(doc, &tags);
    let linked: HashSet<u32> = doc.text_box_chains().into_iter().flatten().collect();
    let mut roots = Vec::new();
    for e in tags {
        let empty = e.children.is_empty() && e.label.is_empty();
        // Skip empty paragraphs before opening a section. A blank cell still needs its TD/TH.
        if empty && e.source.as_ref().is_none_or(|(_, path)| path.0.len() < 4) {
            continue;
        }
        let page = e.at.0;
        let part = match e.source {
            Some((StoryRef::Part(id), _)) if is_box(doc, id) => Some(id),
            _ => None,
        };
        let add = |nodes: &mut Vec<StructNode>| match e.source.clone() {
            Some((story, path)) => insert_into_nodes(nodes, story, &path, page, |cell| {
                if !empty {
                    add_entry(cell, e)
                }
            }),
            None => nodes.push(StructNode::Leaf(TagGroup::with_children(e.kind, e.children))),
        };
        let Some(id) = part else {
            add(&mut roots);
            continue;
        };
        let add_in_section = |nodes: &mut Vec<StructNode>| {
            // Only join consecutive entries on the same output page. A repeated page gets
            // its own section even when the box is the only content on it.
            if !matches!(nodes.last(), Some(StructNode::TextBox { part, page: p, .. }) if *part == id && *p == page) {
                nodes.push(StructNode::TextBox { part: id, page, children: Vec::new() });
            }
            if let Some(StructNode::TextBox { children, .. }) = nodes.last_mut() {
                add(children);
            }
        };
        match anchor_cell(doc, &anchors, &linked, id) {
            Some((story, path)) => insert_into_nodes(&mut roots, *story, path, page, add_in_section),
            None => add_in_section(&mut roots),
        }
    }
    // Where each later part of a table split across pages starts, in reading order: a part's row
    // spans stop where the next part starts.
    let mut parts = Parts::default();
    part_starts(doc, &roots, false, &mut parts);
    for later in parts.starts.values_mut() {
        later.pop_front();
    }
    parts.seen.clear();
    let mut tree = TagTree::new().with_lang(doc.styles.default_chr.lang.clone());
    for group in into_tag_groups(doc, roots, false, &mut parts) {
        tree.push(group);
    }
    tree
}

/// Add a paragraph or figure to its siblings. A list item's pictures, and its text continued on
/// a later page (which has no label), go in the item when nothing else was read in between.
fn add_entry(nodes: &mut Vec<StructNode>, e: TagEntry) {
    if let Some(StructNode::Item(item)) = nodes.last_mut()
        && e.label.is_empty()
        && e.source.as_ref() == Some(&item.source)
    {
        item.body.extend(e.children);
        return;
    }
    nodes.push(match (e.list, e.source) {
        (Some(list), Some(source)) => StructNode::Item(ItemNode { source, list, label: e.label, body: e.children }),
        _ => StructNode::Leaf(TagGroup::with_children(e.kind, e.children)),
    });
}

/// The parts of tables split across pages, met in reading order.
#[derive(Default)]
struct Parts {
    /// The first body row of each part of each table.
    starts: HashMap<(StoryRef, DocPath), VecDeque<usize>>,
    /// Tables met so far: one met again is a later part, whose header rows are repeated.
    seen: HashSet<(StoryRef, DocPath)>,
}

/// `copy`: inside a repeated header row, drawn whole again on a later page, so not a part.
fn part_starts(doc: &Document, nodes: &[StructNode], copy: bool, parts: &mut Parts) {
    for node in nodes {
        let t = match node {
            StructNode::Leaf(_) | StructNode::Item(_) => continue,
            StructNode::TextBox { children, .. } => {
                part_starts(doc, children, copy, parts);
                continue;
            }
            StructNode::Table(t) => t,
        };
        let key = (t.story, t.path.clone());
        let later = !parts.seen.insert(key.clone());
        // A part starts at its first body row: header rows repeat at the top of each page.
        let header_rows = doc.table(t.story, &t.path).map_or(0, |dt| dt.rows.iter().take_while(|r| r.props.header).count());
        if !copy {
            let first = t.rows.iter().map(|r| r.index).find(|&i| i >= header_rows).or_else(|| t.rows.first().map(|r| r.index)).unwrap_or(0);
            parts.starts.entry(key).or_default().push_back(first);
        }
        for r in &t.rows {
            let copy = copy || (later && r.index < header_rows);
            for c in &r.cells {
                part_starts(doc, &c.children, copy, parts);
            }
        }
    }
}

/// Run `add` on the children of the cell holding `path` (`nodes` itself outside tables), making
/// the tables, rows and cells on the way.
fn insert_into_nodes(mut nodes: &mut Vec<StructNode>, story: StoryRef, path: &DocPath, page: usize, add: impl FnOnce(&mut Vec<StructNode>)) {
    let mut k = 0usize;
    while k.saturating_add(3) < path.0.len() {
        let Some(prefix) = path.0.get(..=k) else { break };
        let Some(&row_raw) = path.0.get(k + 1) else { break };
        let Some(&cell_raw) = path.0.get(k + 2) else { break };
        let table_path = DocPath(prefix.to_vec());
        let row_idx = row_raw as usize;
        let cell_idx = cell_raw as usize;

        // Rows continued on a later page go in a table of their own when something was read
        // after the table's earlier rows (a footer or header link), so they are read after it,
        // as a continued paragraph is (#8928).
        let table_pos = nodes
            .iter()
            .rposition(|n| matches!(n, StructNode::Table(t) if t.story == story && t.path == table_path))
            .filter(|&pos| pos + 1 == nodes.len() || matches!(nodes.get(pos), Some(StructNode::Table(t)) if t.page == page));
        let table_pos = match table_pos {
            Some(pos) => pos,
            None => {
                nodes.push(StructNode::Table(TableNode { story, path: table_path, page, rows: Vec::new() }));
                nodes.len() - 1
            }
        };
        let Some(StructNode::Table(table)) = nodes.get_mut(table_pos) else { return };
        table.page = page;

        let row_pos = match table.rows.binary_search_by_key(&row_idx, |r| r.index) {
            Ok(pos) => pos,
            Err(pos) => {
                table.rows.insert(pos, RowNode { index: row_idx, cells: Vec::new() });
                pos
            }
        };
        let Some(row) = table.rows.get_mut(row_pos) else { return };

        let cell_pos = match row.cells.binary_search_by_key(&cell_idx, |c| c.index) {
            Ok(pos) => pos,
            Err(pos) => {
                row.cells.insert(pos, CellNode { index: cell_idx, children: Vec::new() });
                pos
            }
        };
        let Some(cell) = row.cells.get_mut(cell_pos) else { return };

        nodes = &mut cell.children;
        k = k.saturating_add(3);
    }
    add(nodes);
}

/// The list of `first` and the items after it, taken from `rest`: `L` > `LI` > `Lbl` + `LBody`. An
/// item of a deeper level starts a list in the body of the item before it.
fn list_group(first: ItemNode, rest: &mut Peekable<IntoIter<StructNode>>) -> TagGroup {
    fn close(item: ItemNode) -> Node {
        let parts = [TagGroup::with_children(Tag::Lbl, item.label), TagGroup::with_children(Tag::LBody, item.body)];
        // An item without text has no body, and one continued after other content has no label.
        let parts = parts.into_iter().filter(|g| !g.children.is_empty()).map(Node::Group).collect();
        Node::Group(TagGroup::with_children(Tag::LI, parts))
    }
    let (story, list) = (first.source.0, first.list);
    let goes_on = |n: &StructNode| matches!(n, StructNode::Item(i) if i.source.0 == story && (i.list.level > list.level || i.list == list));
    let mut items = Vec::new();
    let mut open = first;
    while let Some(StructNode::Item(next)) = rest.next_if(goes_on) {
        if next.list.level > list.level {
            open.body.push(Node::Group(list_group(next, rest)));
        } else {
            items.push(close(std::mem::replace(&mut open, next)));
        }
    }
    items.push(close(open));
    TagGroup::with_children(Tag::L(list.numbering), items)
}

fn into_tag_groups(doc: &Document, nodes: Vec<StructNode>, copy: bool, parts: &mut Parts) -> Vec<TagGroup> {
    let mut groups = Vec::with_capacity(nodes.len());
    let mut nodes = nodes.into_iter().peekable();
    while let Some(node) = nodes.next() {
        groups.push(into_tag_group(doc, node, &mut nodes, copy, parts));
    }
    groups
}

/// The element of `node`; a list also takes its other items from the siblings after it, `rest`.
/// `copy` as for [`part_starts`], which met the tables in this same order.
fn into_tag_group(doc: &Document, node: StructNode, rest: &mut Peekable<IntoIter<StructNode>>, copy: bool, parts: &mut Parts) -> TagGroup {
    match node {
        StructNode::Leaf(g) => g,
        StructNode::Item(item) => list_group(item, rest),
        StructNode::TextBox { children, .. } => {
            let children = into_tag_groups(doc, children, copy, parts).into_iter().map(Node::Group).collect();
            TagGroup::with_children(Tag::Section, children)
        }
        StructNode::Table(t) => {
            let doc_table = doc.table(t.story, &t.path);
            // Only the unbroken run of header rows at the top of the table are headers, as layout
            // counts them (`take_while(|r| r.props.header)`); a row marked as a header further down
            // is a body row, so its cells get TD and not TH.
            let header_rows = doc_table.map(|dt| dt.rows.iter().take_while(|r| r.props.header).count()).unwrap_or(0);
            // A table continued on a later page is split (`insert_into_nodes`): a row span stops
            // where the table's next part starts, but still reaches this part's last row, which the
            // next part holds too when that row breaks across the page.
            let key = (t.story, t.path.clone());
            let later = !parts.seen.insert(key.clone());
            let next = if copy { None } else { parts.starts.get_mut(&key).and_then(VecDeque::pop_front) };
            let until = next.map(|first| t.rows.last().map_or(first, |r| first.max(r.index.saturating_add(1))));
            let mut covered = HashMap::new();
            let row_nodes = t
                .rows
                .into_iter()
                .map(|r| {
                    let is_header = r.index < header_rows;
                    let room = until.map_or(u32::MAX, |u| u32::try_from(u.saturating_sub(r.index).max(1)).unwrap_or(u32::MAX));
                    let cx = RowContext { doc, table: doc_table, index: r.index, is_header, room, copy: copy || (later && is_header) };
                    let cell_nodes = build_row_cells(&cx, r, parts, &mut covered);
                    Node::Group(TagGroup::with_children(Tag::TR, cell_nodes))
                })
                .collect();
            TagGroup::with_children(Tag::Table, row_nodes)
        }
    }
}

struct RowContext<'a> {
    doc: &'a Document,
    table: Option<&'a wordcraft_doc::Table>,
    index: usize,
    is_header: bool,
    room: u32,
    copy: bool,
}

/// Build a row's `TH`/`TD` cells, filling empty cells for columns absent from this table part (such
/// as cells that stayed on an earlier page when a row breaks across pages) so later cells keep
/// their column positions.
fn build_row_cells(cx: &RowContext<'_>, r: RowNode, parts: &mut Parts, covered: &mut HashMap<usize, usize>) -> Vec<Node> {
    let Some(dr) = cx.table.and_then(|dt| dt.rows.get(cx.index)) else {
        return r.cells.into_iter().map(|c| build_cell_node(cx, c.index, None, c.children, None, parts, covered)).collect();
    };
    let mut present = r.cells.into_iter().peekable();
    let mut cell_nodes = Vec::with_capacity(dr.cells.len());
    let mut grid_col = dr.first_grid();
    for (ci, dc) in dr.cells.iter().enumerate() {
        let span = dc.span();
        if let Some(c) = present.next_if(|c| c.index == ci) {
            cell_nodes.push(build_cell_node(cx, ci, Some(dc), c.children, Some(grid_col), parts, covered));
        } else {
            let is_covered = dc.props.vmerge == wordcraft_doc::props::VMerge::Continue
                && (grid_col..grid_col.saturating_add(span)).all(|g| covered.get(&g).is_some_and(|&end| cx.index < end));
            if !is_covered {
                cell_nodes.push(build_cell_node(cx, ci, Some(dc), Vec::new(), Some(grid_col), parts, covered));
            }
        }
        grid_col = grid_col.saturating_add(span);
    }
    for c in present {
        cell_nodes.push(build_cell_node(cx, c.index, None, c.children, None, parts, covered));
    }
    cell_nodes
}

fn build_cell_node(
    cx: &RowContext<'_>,
    ci: usize,
    doc_cell: Option<&wordcraft_doc::Cell>,
    children: Vec<StructNode>,
    grid_col: Option<usize>,
    parts: &mut Parts,
    covered: &mut HashMap<usize, usize>,
) -> Node {
    let span = doc_cell.map_or(1, wordcraft_doc::Cell::span);
    let col_span = doc_cell.and_then(|_| NonZeroU32::new(span as u32)).filter(|n| n.get() > 1);
    let row_span = cx.table.and_then(|dt| cell_row_span(dt, cx.index, ci)).map(|n| n.min(cx.room)).and_then(NonZeroU32::new).filter(|n| n.get() > 1);
    if let (Some(g0), Some(rs)) = (grid_col, row_span) {
        let end = cx.index.saturating_add(rs.get() as usize);
        for g in g0..g0.saturating_add(span) {
            covered.entry(g).and_modify(|e| *e = (*e).max(end)).or_insert(end);
        }
    }
    let tag: TagKind = if cx.is_header {
        Tag::TH(TableHeaderScope::Column).with_col_span(col_span).with_row_span(row_span).into()
    } else {
        Tag::TD.with_col_span(col_span).with_row_span(row_span).into()
    };
    let children = into_tag_groups(cx.doc, children, cx.copy, parts).into_iter().map(Node::Group).collect();
    Node::Group(TagGroup::with_children(tag, children))
}

fn cell_row_span(table: &wordcraft_doc::Table, row_idx: usize, cell_idx: usize) -> Option<u32> {
    let row = table.rows.get(row_idx)?;
    let cell = row.cells.get(cell_idx)?;
    if cell.props.vmerge != wordcraft_doc::props::VMerge::Restart {
        return None;
    }
    let grid_col = row.first_grid().saturating_add(row.cells.get(..cell_idx)?.iter().map(wordcraft_doc::Cell::span).sum::<usize>());
    let mut span = 1u32;
    for next_row in table.rows.get(row_idx.saturating_add(1)..)? {
        let mut g = next_row.first_grid();
        let mut matched = false;
        for nc in &next_row.cells {
            if g == grid_col && nc.props.vmerge == wordcraft_doc::props::VMerge::Continue {
                matched = true;
                break;
            }
            g = g.saturating_add(nc.span());
            if g > grid_col {
                break;
            }
        }
        if matched {
            span = span.saturating_add(1);
        } else {
            break;
        }
    }
    (span > 1).then_some(span)
}

#[cfg(test)]
mod holds_tests {
    use super::{Draw, holds_text};

    /// A rotated shape with no text isn't the paragraph's text; a turned text box's lines are.
    #[test]
    fn only_a_rotation_holding_text_holds_text() {
        let turned = |items| Draw::Rotated { cx: 0.0, cy: 0.0, spin: Default::default(), items };
        let text = Draw::Turned { x: 0.0, y: 0.0, turn: Default::default(), items: Vec::new() };
        assert!(!holds_text(&turned(Vec::new())));
        assert!(!holds_text(&turned(vec![turned(Vec::new())])));
        assert!(holds_text(&turned(vec![text.clone()])));
        assert!(holds_text(&turned(vec![Draw::Clip { rect: Default::default(), items: vec![turned(vec![text])] }])));
    }
}
