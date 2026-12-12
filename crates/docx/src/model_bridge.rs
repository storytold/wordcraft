//! Bounded conversion between craft-wordmodel and WordCraft's document model.

use std::collections::HashMap;
use std::sync::Arc;

use craft_docx::DocxError;
use serde::Serialize;
use serde::de::DeserializeOwned;

pub(crate) fn convert<T, U>(value: T) -> Result<U, DocxError>
where
    T: Serialize,
    U: DeserializeOwned,
{
    let bytes = serde_json::to_vec(&value).map_err(|error| DocxError::Xml(format!("shared model conversion: {error}")))?;
    drop(value);
    serde_json::from_slice(&bytes).map_err(|error| DocxError::Xml(format!("shared model conversion: {error}")))
}

pub(crate) fn convert_ref<T, U>(value: &T) -> Result<U, DocxError>
where
    T: Serialize + ?Sized,
    U: DeserializeOwned,
{
    let bytes = serde_json::to_vec(value).map_err(|error| DocxError::Xml(format!("shared model conversion: {error}")))?;
    serde_json::from_slice(&bytes).map_err(|error| DocxError::Xml(format!("shared model conversion: {error}")))
}

fn migrate_change_slot<T>(
    style_slot: &mut Option<Box<wordcraft_doc::props::PropChange<T>>>,
    prop_slot: &mut Option<Box<wordcraft_doc::props::PropChange<T>>>,
) {
    if style_slot.is_none() {
        *style_slot = prop_slot.take();
    } else {
        *prop_slot = None;
    }
}

fn styles_from_shared(styles: craft_wordmodel::styles::StyleSheet) -> Result<wordcraft_doc::styles::StyleSheet, DocxError> {
    let mut sheet: wordcraft_doc::styles::StyleSheet = convert(styles)?;
    for st in &mut sheet.styles {
        migrate_change_slot(&mut st.para_change, &mut st.para.fmt_change);
        migrate_change_slot(&mut st.chr_change, &mut st.chr.fmt_change);
    }
    Ok(sheet)
}

fn styles_to_shared(styles: &wordcraft_doc::styles::StyleSheet) -> Result<craft_wordmodel::styles::StyleSheet, DocxError> {
    let mut sheet: craft_wordmodel::styles::StyleSheet = convert_ref(styles)?;
    for st in &mut sheet.styles {
        if st.para_change.is_none() && st.para.fmt_change.is_some() {
            st.para_change = st.para.fmt_change.clone();
        }
        if st.chr_change.is_none() && st.chr.fmt_change.is_some() {
            st.chr_change = st.chr.fmt_change.clone();
        }
    }
    Ok(sheet)
}

// ---------------------------------------------------------------------------
// From Shared Model -> WordCraft Document
// ---------------------------------------------------------------------------

type GraphicCache = HashMap<usize, Arc<wordcraft_doc::graphic::Graphic>>;

fn blocks_from_shared(source: craft_wordmodel::Blocks, graphics: &mut GraphicCache) -> Result<wordcraft_doc::Blocks, DocxError> {
    source
        .into_iter()
        .map(|block| {
            let block = Arc::try_unwrap(block).unwrap_or_else(|shared| (*shared).clone());
            block_value_from_shared(block, graphics).map(Arc::new)
        })
        .collect()
}

fn block_value_from_shared(source: craft_wordmodel::Block, graphics: &mut GraphicCache) -> Result<wordcraft_doc::Block, DocxError> {
    match source {
        craft_wordmodel::Block::Para(paragraph) => paragraph_value_from_shared(paragraph, graphics).map(wordcraft_doc::Block::Para),
        craft_wordmodel::Block::Table(table) => table_value_from_shared(table, graphics).map(wordcraft_doc::Block::Table),
    }
}

fn paragraph_value_from_shared(
    source: craft_wordmodel::para::Paragraph,
    graphics: &mut GraphicCache,
) -> Result<wordcraft_doc::para::Paragraph, DocxError> {
    let craft_wordmodel::para::Paragraph { text, runs, props, mark, objects, section, .. } = source;
    let mut paragraph = wordcraft_doc::para::Paragraph::new();
    paragraph.text = text;
    paragraph.runs =
        runs.into_iter().map(|run| Ok(wordcraft_doc::para::Run { len: run.len, props: convert(run.props)? })).collect::<Result<_, DocxError>>()?;
    paragraph.props = convert(props)?;
    paragraph.mark = convert(mark)?;
    paragraph.objects = objects.into_iter().map(|o| object_value_from_shared(o, graphics)).collect::<Result<_, _>>()?;
    paragraph.section = section.map(|section| convert(*section).map(Box::new)).transpose()?;
    Ok(paragraph)
}

fn object_value_from_shared(
    source: craft_wordmodel::para::InlineObject,
    graphics: &mut GraphicCache,
) -> Result<wordcraft_doc::para::InlineObject, DocxError> {
    use craft_wordmodel::para::InlineObject as Source;
    use wordcraft_doc::para::InlineObject as Target;

    match source {
        Source::Image { media, w, h, alt, float, crop, fx, ole } => Ok(Target::Image {
            media,
            w,
            h,
            alt,
            float: convert(float)?,
            crop,
            fx: convert(fx)?,
            ole: ole.map(|o| convert(Arc::try_unwrap(o).unwrap_or_else(|s| (*s).clone())).map(Arc::new)).transpose()?,
        }),
        Source::Graphic { w, h, alt, float, graphic } => {
            let key = Arc::as_ptr(&graphic) as usize;
            let graphic = if let Some(cached) = graphics.get(&key) {
                Arc::clone(cached)
            } else {
                let converted: Arc<wordcraft_doc::graphic::Graphic> = Arc::new(convert(Arc::try_unwrap(graphic).unwrap_or_else(|s| (*s).clone()))?);
                graphics.insert(key, Arc::clone(&converted));
                converted
            };
            Ok(Target::Graphic { w, h, alt, float: convert(float)?, graphic })
        }
        Source::Group { w, h, float, ch_w, ch_h, children, canvas } => Ok(Target::Group {
            w,
            h,
            float: convert(float)?,
            ch_w,
            ch_h,
            children: group_children_from_shared(children, graphics)?,
            canvas: canvas.map(convert).transpose()?,
        }),
        other => convert(other),
    }
}

/// A group's members. The shared reader keeps a hyperlinked nested group whole; WordCraft's
/// text box, layout and edit code looks one level deep, so lift its members into this group
/// (their offsets composed, scaled from the nested group's child space), as the reader does for
/// an unlinked one. The nested group's own link is dropped.
// lean: nested groups are flattened until WordCraft supports them (follow-up issue).
fn group_children_from_shared(
    children: Vec<craft_wordmodel::para::GroupChild>,
    graphics: &mut GraphicCache,
) -> Result<Vec<wordcraft_doc::para::GroupChild>, DocxError> {
    let mut out = Vec::with_capacity(children.len());
    for c in children {
        let (x, y) = (c.x, c.y);
        match object_value_from_shared(c.obj, graphics)? {
            wordcraft_doc::para::InlineObject::Group { w, h, ch_w, ch_h, children, .. } => {
                let (kx, ky) = (if ch_w > 0.0 { w / ch_w } else { 1.0 }, if ch_h > 0.0 { h / ch_h } else { 1.0 });
                // `children` is already flat: the recursion converted the nested group first.
                out.extend(children.into_iter().map(|m| wordcraft_doc::para::GroupChild { x: x + m.x * kx, y: y + m.y * ky, obj: m.obj }));
            }
            obj => out.push(wordcraft_doc::para::GroupChild { x, y, obj }),
        }
    }
    Ok(out)
}

fn table_value_from_shared(source: craft_wordmodel::table::Table, graphics: &mut GraphicCache) -> Result<wordcraft_doc::table::Table, DocxError> {
    Ok(wordcraft_doc::table::Table {
        props: convert(source.props)?,
        grid: source.grid,
        rows: source.rows.into_iter().map(|r| row_value_from_shared(r, graphics)).collect::<Result<_, _>>()?,
        controls: convert(source.controls)?,
    })
}

fn row_value_from_shared(source: craft_wordmodel::table::Row, graphics: &mut GraphicCache) -> Result<wordcraft_doc::table::Row, DocxError> {
    Ok(wordcraft_doc::table::Row {
        props: convert(source.props)?,
        cells: source.cells.into_iter().map(|c| cell_value_from_shared(c, graphics)).collect::<Result<_, _>>()?,
        controls: convert(source.controls)?,
    })
}

fn cell_value_from_shared(source: craft_wordmodel::table::Cell, graphics: &mut GraphicCache) -> Result<wordcraft_doc::table::Cell, DocxError> {
    Ok(wordcraft_doc::table::Cell {
        props: convert(source.props)?,
        blocks: blocks_from_shared(source.blocks, graphics)?,
        controls: convert(source.controls)?,
    })
}

fn part_value_from_shared(source: craft_wordmodel::Part, graphics: &mut GraphicCache) -> Result<wordcraft_doc::Part, DocxError> {
    Ok(wordcraft_doc::Part { kind: convert(source.kind)?, blocks: blocks_from_shared(source.blocks, graphics)?, body: convert(source.body)? })
}

fn glossary_value_from_shared(
    source: craft_wordmodel::BuildingBlock,
    graphics: &mut GraphicCache,
) -> Result<wordcraft_doc::BuildingBlock, DocxError> {
    Ok(wordcraft_doc::BuildingBlock {
        name: source.name,
        gallery: source.gallery,
        category: source.category,
        description: source.description,
        guid: source.guid,
        style: source.style,
        types: source.types,
        behaviors: source.behaviors,
        blocks: blocks_from_shared(source.blocks, graphics)?,
    })
}

fn note_separators_from_shared(
    source: craft_wordmodel::NoteSeparators,
    graphics: &mut GraphicCache,
) -> Result<wordcraft_doc::NoteSeparators, DocxError> {
    let craft_wordmodel::NoteSeparators { separator, continuation_separator, continuation_notice } = source;
    let mut blocks = |b: Option<craft_wordmodel::Blocks>| b.map(|b| blocks_from_shared(b, graphics)).transpose();
    Ok(wordcraft_doc::NoteSeparators {
        separator: blocks(separator)?,
        continuation_separator: blocks(continuation_separator)?,
        continuation_notice: blocks(continuation_notice)?,
    })
}

fn missing_pictures_from_shared(source: craft_wordmodel::MissingPictures) -> Result<wordcraft_doc::MissingPictures, DocxError> {
    let mut target = wordcraft_doc::MissingPictures::default();
    target.truncated = source.truncated;
    target.total = source.total;
    target.main = source.main;
    target.part_names = source.part_names;
    target.media_parts = source.media_parts;
    for item in source.list {
        target.list.push(convert(item)?);
    }
    Ok(target)
}

// ---------------------------------------------------------------------------
// The markup kept from the file a document was opened from (`Document::kept`)
// ---------------------------------------------------------------------------

/// How deep [`wc_para_revs`] and [`shared_para_revs`] follow tables in tables (the same limit as
/// the kept markup's own walk, so both sides list the same paragraphs).
const MAX_REV_DEPTH: usize = 16;

fn wc_paras(blocks: &wordcraft_doc::Blocks, depth: usize, out: &mut Vec<u64>) {
    for block in blocks {
        match &**block {
            wordcraft_doc::Block::Para(p) => out.push(p.rev),
            wordcraft_doc::Block::Table(t) if depth < MAX_REV_DEPTH => {
                for row in &t.rows {
                    for cell in &row.cells {
                        wc_paras(&cell.blocks, depth + 1, out);
                    }
                }
            }
            wordcraft_doc::Block::Table(_) => {}
        }
    }
}

fn shared_paras(blocks: &craft_wordmodel::Blocks, depth: usize, out: &mut Vec<u64>) {
    for block in blocks {
        match &**block {
            craft_wordmodel::Block::Para(p) => out.push(p.rev),
            craft_wordmodel::Block::Table(t) if depth < MAX_REV_DEPTH => {
                for row in &t.rows {
                    for cell in &row.cells {
                        shared_paras(&cell.blocks, depth + 1, out);
                    }
                }
            }
            craft_wordmodel::Block::Table(_) => {}
        }
    }
}

/// The `rev` of every paragraph of the body and then of the parts.
fn wc_para_revs(doc: &wordcraft_doc::Document) -> Vec<u64> {
    let mut out = Vec::new();
    wc_paras(&doc.body, 0, &mut out);
    for part in doc.parts.values() {
        wc_paras(&part.blocks, 0, &mut out);
    }
    out
}

fn shared_para_revs(doc: &craft_wordmodel::Document) -> Vec<u64> {
    let mut out = Vec::new();
    shared_paras(&doc.body, 0, &mut out);
    for part in doc.parts.values() {
        shared_paras(&part.blocks, 0, &mut out);
    }
    out
}

/// Old paragraph `rev` to new, for two lists of the same paragraphs in the same order.
fn rev_map(from: Vec<u64>, to: Vec<u64>) -> HashMap<u64, u64> {
    from.into_iter().zip(to).collect()
}

// `rev` is not copied (a paragraph gets a fresh one wherever it is made), so the wrappers kept
// for paragraphs that have twins (`twin_wraps`, keyed by fingerprint and `rev`) follow them to
// their new revs. The two `Kept` types are the same type in two crates: every field is copied,
// named in full, so a field added to one of them stops this from compiling.
macro_rules! convert_kept {
    ($name:ident, $from:ident, $to:ident) => {
        fn $name(source: &$from::kept::Kept, revs: &HashMap<u64, u64>) -> $to::kept::Kept {
            let Some(x) = source.get() else { return Default::default() };
            let $from::kept::KeptXml {
                format,
                paras,
                tables,
                pending_tables,
                wraps,
                pending_wraps,
                twin_wraps,
                table_wraps,
                pending_table_wraps,
                indexes,
                pending_indexes,
                groups,
                pending_groups,
                story_fps,
                comment_fps,
                defs,
                pending,
                bytes,
                order,
                files,
                style_prints,
                style_ids,
                pages_fp,
                section_masters,
            } = x.clone();
            $to::kept::Kept::new($to::kept::KeptXml {
                format,
                paras,
                tables,
                pending_tables,
                wraps,
                pending_wraps,
                twin_wraps: twin_wraps.into_iter().filter_map(|((fp, rev), w)| revs.get(&rev).map(|new| ((fp, *new), w))).collect(),
                table_wraps,
                pending_table_wraps,
                indexes,
                pending_indexes,
                groups,
                pending_groups,
                story_fps,
                comment_fps,
                defs,
                pending,
                bytes,
                order,
                files,
                style_prints,
                style_ids,
                pages_fp,
                section_masters,
            })
        }
    };
}

convert_kept!(kept_from_shared, craft_wordmodel, wordcraft_doc);
convert_kept!(kept_to_shared, wordcraft_doc, craft_wordmodel);

/// Converts the shared reader's model without copying the full document or its embedded media.
pub fn from_shared_model(mut source: craft_wordmodel::Document) -> Result<wordcraft_doc::Document, DocxError> {
    let mut fit_state = None;
    let fit_key = source.passthrough.keys().find(|k| k.eq_ignore_ascii_case(crate::fit::PART)).cloned();
    if let Some(key) = fit_key
        && let Some(xml_bytes) = source.passthrough.get(&key)
        && let Some(state) = crate::fit::read_from_bytes(xml_bytes)
    {
        fit_state = Some(state);
        source.passthrough.remove(&key);
    }

    // Paragraph revs are listed only when the kept markup has twin wrappers, which are keyed by them.
    let twins = source.kept.get().is_some_and(|x| !x.twin_wraps.is_empty());
    let old_revs = if twins { shared_para_revs(&source) } else { Vec::new() };
    let craft_wordmodel::Document {
        body,
        last_section,
        parts,
        styles,
        numbering,
        comments,
        revisions,
        settings,
        core,
        sources,
        custom_props,
        footnote_separators,
        endnote_separators,
        media,
        passthrough,
        glossary,
        missing_pictures,
        kept,
        ..
    } = source;

    let mut graphics = GraphicCache::new();
    let mut document = wordcraft_doc::Document::new();
    document.body = blocks_from_shared(body, &mut graphics)?;
    document.last_section = convert(last_section)?;
    document.parts = parts.into_iter().map(|(id, part)| Ok((id, part_value_from_shared(part, &mut graphics)?))).collect::<Result<_, DocxError>>()?;
    document.styles = Arc::new(styles_from_shared((*styles).clone())?);
    document.numbering = Arc::new(convert((*numbering).clone())?);
    document.comments = convert(comments)?;
    document.revisions = convert(revisions)?;
    // Shared settings omit the field when unset; app snapshots missing it default to the current mode.
    let compat_mode = settings.compat_mode;
    document.settings = convert(settings)?;
    document.settings.compat_mode = compat_mode;
    document.core = convert(core)?;
    document.sources = convert(sources)?;
    document.custom_props = convert(custom_props)?;
    document.footnote_separators = note_separators_from_shared(footnote_separators, &mut graphics)?;
    document.endnote_separators = note_separators_from_shared(endnote_separators, &mut graphics)?;
    document.media = media;
    document.passthrough = passthrough;
    document.glossary = glossary.into_iter().map(|g| glossary_value_from_shared(g, &mut graphics)).collect::<Result<_, _>>()?;
    document.missing_pictures = missing_pictures_from_shared(missing_pictures)?;
    document.fit_state = fit_state;
    document.kept = kept_from_shared(&kept, &rev_map(old_revs, if twins { wc_para_revs(&document) } else { Vec::new() }));
    Ok(document)
}

// ---------------------------------------------------------------------------
// To Shared Model (from WordCraft Document)
// ---------------------------------------------------------------------------

fn blocks_to_shared(source: &wordcraft_doc::Blocks) -> Result<craft_wordmodel::Blocks, DocxError> {
    source.iter().map(|block| block_value_to_shared(block).map(Arc::new)).collect()
}

fn block_value_to_shared(source: &wordcraft_doc::Block) -> Result<craft_wordmodel::Block, DocxError> {
    match source {
        wordcraft_doc::Block::Para(paragraph) => paragraph_value_to_shared(paragraph).map(craft_wordmodel::Block::Para),
        wordcraft_doc::Block::Table(table) => table_value_to_shared(table).map(craft_wordmodel::Block::Table),
    }
}

fn finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn sanitize_para_props(mut props: wordcraft_doc::ParaProps) -> wordcraft_doc::ParaProps {
    if let Some(ls) = &mut props.line_spacing {
        match ls {
            wordcraft_doc::props::LineSpacing::Multiple(v) => *v = finite(*v),
            wordcraft_doc::props::LineSpacing::Exactly(v) => *v = finite(*v),
            wordcraft_doc::props::LineSpacing::AtLeast(v) => *v = finite(*v),
        }
    }
    for field in [&mut props.indent_left, &mut props.indent_right, &mut props.indent_first, &mut props.space_before, &mut props.space_after] {
        if let Some(v) = field
            && !v.is_finite()
        {
            *v = 0.0;
        }
    }
    props
}

fn sanitize_char_props(mut props: wordcraft_doc::CharProps) -> wordcraft_doc::CharProps {
    for field in [&mut props.size, &mut props.spacing] {
        if let Some(v) = field
            && !v.is_finite()
        {
            *v = 0.0;
        }
    }
    props
}

fn paragraph_value_to_shared(source: &wordcraft_doc::para::Paragraph) -> Result<craft_wordmodel::para::Paragraph, DocxError> {
    let mut paragraph = craft_wordmodel::para::Paragraph::new();
    paragraph.text = source.text.clone();
    paragraph.runs = source
        .runs
        .iter()
        .map(|run| Ok(craft_wordmodel::para::Run { len: run.len, props: convert(sanitize_char_props(run.props.clone()))? }))
        .collect::<Result<_, DocxError>>()?;
    paragraph.props = convert(sanitize_para_props(source.props.clone()))?;
    paragraph.mark = convert(sanitize_char_props(source.mark.clone()))?;
    paragraph.objects = source.objects.iter().map(object_value_to_shared).collect::<Result<_, _>>()?;
    paragraph.section = source.section.as_ref().map(|section| convert_ref(section.as_ref()).map(Box::new)).transpose()?;
    Ok(paragraph)
}

fn object_value_to_shared(source: &wordcraft_doc::para::InlineObject) -> Result<craft_wordmodel::para::InlineObject, DocxError> {
    use craft_wordmodel::para::InlineObject as Target;
    use wordcraft_doc::para::InlineObject as Source;

    match source {
        Source::Image { media, w, h, alt, float, crop, fx, ole } => Ok(Target::Image {
            media: media.clone(),
            w: finite(*w),
            h: finite(*h),
            alt: alt.clone(),
            float: convert_ref(float)?,
            crop: [finite(crop[0]), finite(crop[1]), finite(crop[2]), finite(crop[3])],
            fx: convert_ref(fx)?,
            ole: ole.as_ref().map(|o| convert_ref(o.as_ref()).map(Arc::new)).transpose()?,
        }),
        Source::Group { w, h, float, ch_w, ch_h, children, canvas } => Ok(Target::Group {
            w: *w,
            h: *h,
            float: convert_ref(float)?,
            ch_w: *ch_w,
            ch_h: *ch_h,
            children: children.iter().map(group_child_value_to_shared).collect::<Result<_, _>>()?,
            canvas: canvas.as_ref().map(convert_ref).transpose()?,
        }),
        other => convert_ref(other),
    }
}

fn group_child_value_to_shared(source: &wordcraft_doc::para::GroupChild) -> Result<craft_wordmodel::para::GroupChild, DocxError> {
    Ok(craft_wordmodel::para::GroupChild { link: None, x: source.x, y: source.y, obj: object_value_to_shared(&source.obj)? })
}

fn table_value_to_shared(source: &wordcraft_doc::table::Table) -> Result<craft_wordmodel::table::Table, DocxError> {
    Ok(craft_wordmodel::table::Table {
        props: convert_ref(&source.props)?,
        grid: source.grid.clone(),
        rows: source.rows.iter().map(row_value_to_shared).collect::<Result<_, _>>()?,
        controls: convert_ref(&source.controls)?,
    })
}

fn row_value_to_shared(source: &wordcraft_doc::table::Row) -> Result<craft_wordmodel::table::Row, DocxError> {
    Ok(craft_wordmodel::table::Row {
        props: convert_ref(&source.props)?,
        cells: source.cells.iter().map(cell_value_to_shared).collect::<Result<_, _>>()?,
        controls: convert_ref(&source.controls)?,
    })
}

fn cell_value_to_shared(source: &wordcraft_doc::table::Cell) -> Result<craft_wordmodel::table::Cell, DocxError> {
    Ok(craft_wordmodel::table::Cell {
        props: convert_ref(&source.props)?,
        blocks: blocks_to_shared(&source.blocks)?,
        controls: convert_ref(&source.controls)?,
    })
}

fn part_value_to_shared(source: &wordcraft_doc::Part) -> Result<craft_wordmodel::Part, DocxError> {
    Ok(craft_wordmodel::Part { kind: convert_ref(&source.kind)?, blocks: blocks_to_shared(&source.blocks)?, body: convert_ref(&source.body)? })
}

fn glossary_value_to_shared(source: &wordcraft_doc::BuildingBlock) -> Result<craft_wordmodel::BuildingBlock, DocxError> {
    Ok(craft_wordmodel::BuildingBlock {
        name: source.name.clone(),
        gallery: source.gallery.clone(),
        category: source.category.clone(),
        description: source.description.clone(),
        guid: source.guid.clone(),
        style: source.style.clone(),
        types: source.types.clone(),
        behaviors: source.behaviors.clone(),
        blocks: blocks_to_shared(&source.blocks)?,
    })
}

fn missing_pictures_to_shared(source: &wordcraft_doc::MissingPictures) -> Result<craft_wordmodel::MissingPictures, DocxError> {
    let mut target = craft_wordmodel::MissingPictures::default();
    target.truncated = source.truncated;
    target.total = source.total;
    target.main = source.main.clone();
    target.part_names = source.part_names.clone();
    target.media_parts = source.media_parts.clone();
    for item in &source.list {
        target.list.push(convert_ref(item)?);
    }
    Ok(target)
}

/// Converts a WordCraft document to the shared model for serialization.
pub fn to_shared_model(source: &wordcraft_doc::Document) -> Result<craft_wordmodel::Document, DocxError> {
    let mut document = craft_wordmodel::Document::new();
    document.body = blocks_to_shared(&source.body)?;
    document.last_section = convert_ref(&source.last_section)?;
    document.parts = source.parts.iter().map(|(&id, part)| Ok((id, part_value_to_shared(part)?))).collect::<Result<_, DocxError>>()?;
    document.styles = Arc::new(styles_to_shared(source.styles.as_ref())?);
    document.numbering = Arc::new(convert_ref(source.numbering.as_ref())?);
    document.comments = convert_ref(&source.comments)?;
    document.revisions = convert_ref(&source.revisions)?;
    document.settings = convert_ref(&source.settings)?;
    document.core = convert_ref(&source.core)?;
    document.sources = convert_ref(&source.sources)?;
    document.custom_props = convert_ref(&source.custom_props)?;
    document.footnote_separators = convert_ref(&source.footnote_separators)?;
    document.endnote_separators = convert_ref(&source.endnote_separators)?;
    document.media = source.media.clone();
    document.passthrough = source.passthrough.clone();
    document.glossary = source.glossary.iter().map(glossary_value_to_shared).collect::<Result<_, _>>()?;
    document.missing_pictures = missing_pictures_to_shared(&source.missing_pictures)?;
    document.kept = kept_to_shared(
        &source.kept,
        &if source.kept.get().is_some_and(|x| !x.twin_wraps.is_empty()) {
            rev_map(wc_para_revs(source), shared_para_revs(&document))
        } else {
            HashMap::new()
        },
    );

    // Handle fit_state preservation through custom XML passthrough
    if let Some(fit) = &source.fit_state {
        let xml = crate::fit::write(fit)?;
        document.passthrough.insert(crate::fit::PART.into(), Arc::new(xml));
        const CUSTOM_XML_ROOTS: &str = "wordcraft:customXml.roots";
        const EMBEDDED_PARTS: &str = "wordcraft:embedded.parts";

        let manifest_entry = format!("P\t{}\tapplication/xml\n", crate::fit::PART);
        let manifest = match document.passthrough.get_mut(EMBEDDED_PARTS) {
            Some(existing) => {
                let mut text = String::from_utf8_lossy(existing).to_string();
                if !text.contains(crate::fit::PART) {
                    text.push_str(&manifest_entry);
                }
                Arc::new(text.into_bytes())
            }
            None => Arc::new(manifest_entry.into_bytes()),
        };
        document.passthrough.insert(EMBEDDED_PARTS.into(), manifest);

        let root_entry = format!("D\thttp://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml\t{}\n", crate::fit::PART);
        let roots = match document.passthrough.get_mut(CUSTOM_XML_ROOTS) {
            Some(existing) => {
                let mut text = String::from_utf8_lossy(existing).to_string();
                if !text.contains(crate::fit::PART) {
                    text.push_str(&root_entry);
                }
                Arc::new(text.into_bytes())
            }
            None => Arc::new(root_entry.into_bytes()),
        };
        document.passthrough.insert(CUSTOM_XML_ROOTS.into(), roots);
    }

    Ok(document)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_with(objects: Vec<craft_wordmodel::para::InlineObject>) -> craft_wordmodel::Document {
        let mut source = craft_wordmodel::Document::new();
        let mut para = craft_wordmodel::para::Paragraph::new();
        para.objects = objects;
        source.body = vec![Arc::new(craft_wordmodel::Block::Para(para))];
        source
    }

    fn objects(doc: &wordcraft_doc::Document) -> Vec<wordcraft_doc::para::InlineObject> {
        doc.body.first().and_then(|b| b.as_para()).map(|p| p.objects.clone()).unwrap_or_default()
    }

    fn chart_object(spec: craft_wordmodel::chart::ChartSpec) -> craft_wordmodel::para::InlineObject {
        let graphic = craft_wordmodel::graphic::Graphic { chart: Some(Arc::new(spec)), ..Default::default() };
        craft_wordmodel::para::InlineObject::Graphic { w: 100.0, h: 60.0, alt: String::new(), float: Default::default(), graphic: Arc::new(graphic) }
    }

    fn charts(doc: &wordcraft_doc::Document) -> Vec<Option<wordcraft_doc::chart::ChartSpec>> {
        objects(doc)
            .iter()
            .filter_map(|o| match o {
                wordcraft_doc::para::InlineObject::Graphic { graphic, .. } => Some(graphic.chart.as_deref().cloned()),
                _ => None,
            })
            .collect()
    }

    /// A picture frame shape opens as a frame and keeps its own border width.
    #[test]
    fn a_frame_shape_keeps_its_kind_and_border_width() {
        let shape = |kind| craft_wordmodel::para::InlineObject::Shape {
            kind,
            w: 40.0,
            h: 30.0,
            fill: None,
            stroke: None,
            stroke_width: 1.0,
            float: Default::default(),
            story: None,
            freeform: None,
            effects: Default::default(),
            extra: craft_wordmodel::connector::ShapeExtra { corner: Some(2604), ..Default::default() },
        };
        let doc = from_shared_model(doc_with(vec![shape(craft_wordmodel::para::ShapeKind::Frame)])).expect("from_shared_model");
        let found = objects(&doc);
        let [wordcraft_doc::para::InlineObject::Shape { kind, w, extra, .. }] = found.as_slice() else { panic!("{found:?}") };
        assert_eq!((*kind, *w, extra.corner), (wordcraft_doc::para::ShapeKind::Frame, 40.0, Some(2604)));
    }

    /// A chart's series formatting and axis settings survive the trip through this model, so
    /// saving writes the chart part the reader read.
    #[test]
    fn chart_formatting_survives_the_bridge() {
        use craft_wordmodel::chart::{ChartSpec, ChartType};
        let mut formatted = ChartSpec::sample(ChartType::Line);
        formatted.series[0].fill = Some(craft_wordmodel::props::Rgb(0x12, 0x34, 0x56));
        formatted.series[0].line_w = Some(2.5);
        formatted.series[1].smooth = true;
        formatted.series[1].markers = Some(true);
        formatted.series[2].labels = Some(true);
        formatted.series[2].fmt = Some("0.0".into());
        formatted.val_axis.title = Some("Sales".into());
        formatted.val_axis.min = Some(0.0);
        formatted.cat_axis.gridlines = true;
        let mut scatter_lines = ChartSpec::sample(ChartType::Scatter);
        scatter_lines.series[0].no_line = false;
        let all = [formatted, ChartSpec::sample(ChartType::Scatter), ChartSpec::sample(ChartType::Pie), scatter_lines];
        let doc = from_shared_model(doc_with(all.iter().cloned().map(chart_object).collect())).expect("from_shared_model");
        assert!(charts(&doc).iter().all(Option::is_some));
        let back = to_shared_model(&doc).expect("to_shared_model");
        let back: Vec<ChartSpec> = back
            .body
            .first()
            .and_then(|b| b.as_para())
            .map(|p| {
                p.objects
                    .iter()
                    .filter_map(|o| match o {
                        craft_wordmodel::para::InlineObject::Graphic { graphic, .. } => graphic.chart.as_deref().cloned(),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(back, all);
    }

    /// A scatter chart this model makes is written as markers without lines, the same part the
    /// shared model writes for its own new scatter chart.
    #[test]
    fn a_new_scatter_chart_is_written_without_lines() {
        let local = wordcraft_doc::chart::ChartSpec::sample(wordcraft_doc::chart::ChartType::Scatter);
        assert!(!local.series.is_empty() && local.series.iter().all(|s| s.no_line));
        assert_eq!(
            crate::chart_xml(&local),
            craft_docx::chart_xml(&craft_wordmodel::chart::ChartSpec::sample(craft_wordmodel::chart::ChartType::Scatter)).into_bytes()
        );
        for kind in wordcraft_doc::chart::ChartType::ALL {
            let local = wordcraft_doc::chart::ChartSpec::sample(kind);
            let shared: craft_wordmodel::chart::ChartSpec = convert_ref(&local).expect("convert");
            assert_eq!(shared, craft_wordmodel::chart::ChartSpec::sample(shared.kind), "{kind:?}");
        }
    }

    #[test]
    fn bridges_nested_stories_and_moves_media_both_directions() {
        let mut source = craft_wordmodel::Document::new();
        let long_text = "x".repeat(1 << 16);
        let mut body_para = craft_wordmodel::para::Paragraph::with_text(&long_text, Default::default());
        body_para.objects.push(craft_wordmodel::para::InlineObject::Group {
            w: 32.0,
            h: 24.0,
            float: Default::default(),
            ch_w: 64.0,
            ch_h: 48.0,
            children: vec![craft_wordmodel::para::GroupChild {
                link: None,
                x: 4.0,
                y: 6.0,
                obj: craft_wordmodel::para::InlineObject::Field {
                    instr: "PAGE".into(),
                    result: "7".into(),
                    locked: true,
                    dirty: false,
                    code: false,
                    form: String::new(),
                },
            }],
            canvas: None,
        });
        let cell = craft_wordmodel::table::Cell::with_text("nested cell");
        let table = craft_wordmodel::table::Table {
            rows: vec![craft_wordmodel::table::Row { cells: vec![cell], ..Default::default() }],
            ..Default::default()
        };
        source.body = vec![Arc::new(craft_wordmodel::Block::Para(body_para)), Arc::new(craft_wordmodel::Block::Table(table))];
        source.parts.insert(
            12,
            craft_wordmodel::Part {
                kind: craft_wordmodel::PartKind::TextBox,
                blocks: vec![craft_wordmodel::para_block(craft_wordmodel::para::Paragraph::with_text("part story", Default::default()))],
                ..Default::default()
            },
        );
        source.settings.compat_mode = Some(11);
        let image = Arc::new(vec![0x5a; 1 << 16]);
        source.media.insert("image1.png".into(), image.clone());

        let doc = from_shared_model(source).expect("from_shared_model");
        assert_eq!(doc.body.len(), 2);
        assert_eq!(doc.body[0].as_para().map(|p| p.text.as_str()), Some(long_text.as_str()));
        assert!(Arc::ptr_eq(doc.media.get("image1.png").expect("media"), &image));

        let back = to_shared_model(&doc).expect("to_shared_model");
        assert_eq!(back.body.len(), 2);
        assert_eq!(back.body[0].as_para().map(|p| p.text.as_str()), Some(long_text.as_str()));
        assert!(Arc::ptr_eq(back.media.get("image1.png").expect("media"), &image));
    }

    /// What a reader kept from the file (the page setup as read, the markup of a paragraph, the
    /// wrapper of one of two equal paragraphs, a style definition) goes through the bridge both
    /// ways, and still matches the document on either side of it.
    #[test]
    fn the_kept_markup_survives_the_bridge_both_ways() {
        use craft_wordmodel::kept::{KeptXml, fingerprint, pages_fingerprint};
        let (a, b) = (craft_wordmodel::para::Paragraph::new(), craft_wordmodel::para::Paragraph::new());
        let c = craft_wordmodel::para::Paragraph::with_text("Third line", Default::default());
        let (twin_fp, rev_a, rev_b, rev_c) = (fingerprint(&a), a.rev, b.rev, c.rev);
        let mut source = craft_wordmodel::Document::new();
        source.body = vec![craft_wordmodel::para_block(a), craft_wordmodel::para_block(b), craft_wordmodel::para_block(c)];
        let mut kept = KeptXml { format: "odt".into(), ..Default::default() };
        kept.twin_wraps.insert((twin_fp, rev_b), (vec![Arc::from(r#"<text:section text:name="Part A">"#)], 1));
        kept.keep_pending(rev_a, Arc::from("<text:p>first line</text:p>"));
        kept.keep_pending(rev_c, Arc::from("<text:p>Third line</text:p>"));
        kept.keep_def("auto:P7".into(), Arc::from("<style:style/>"));
        kept.style_prints.insert("auto:P7".into(), 41);
        kept.style_ids.insert("auto:P7".into(), "Quote".into());
        kept.section_masters = vec![Some("Wide".into())];
        source.kept = craft_wordmodel::kept::Kept::new(kept);
        source.seal_kept();
        let pages = pages_fingerprint(&source);
        if let Some(k) = source.kept.get_mut() {
            k.pages_fp = Some(pages);
        }

        let doc = from_shared_model(source).expect("from_shared_model");
        let k = doc.kept.of("odt").expect("the kept markup is still there");
        let para = |i: usize| doc.body[i].as_para().expect("paragraph");
        assert_eq!(k.para(para(2)).map(|x| &**x), Some("<text:p>Third line</text:p>"));
        assert!(k.pages_as_read(&doc), "the page setup is the one that was read");
        // The wrapper belongs to the second of the two equal paragraphs, not the first.
        assert!(k.wrap(para(1)).is_some() && k.wrap(para(0)).is_none());
        assert_eq!(k.section_masters, vec![Some("Wide".to_string())]);
        assert!(k.defs.contains_key("auto:P7") && k.order == ["auto:P7"]);
        assert_eq!((k.style_prints.get("auto:P7"), k.style_ids.get("auto:P7").map(String::as_str)), (Some(&41), Some("Quote")));

        let back = to_shared_model(&doc).expect("to_shared_model");
        let k = back.kept.of("odt").expect("the kept markup is still there");
        let para = |i: usize| back.body[i].as_para().expect("paragraph");
        assert_eq!(k.para(para(2)).map(|x| &**x), Some("<text:p>Third line</text:p>"));
        assert!(k.pages_as_read(&back));
        assert!(k.wrap(para(1)).is_some() && k.wrap(para(0)).is_none());
        assert_eq!(k.style_prints.get("auto:P7"), Some(&41));

        // A document that was not kept from anything stays so.
        assert!(to_shared_model(&wordcraft_doc::Document::new()).expect("to_shared_model").kept.get().is_none());
    }
}
