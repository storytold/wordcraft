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
        ..
    } = source;

    let mut graphics = GraphicCache::new();
    let mut document = wordcraft_doc::Document::new();
    document.body = blocks_from_shared(body, &mut graphics)?;
    document.last_section = convert(last_section)?;
    document.parts = parts.into_iter().map(|(id, part)| Ok((id, part_value_from_shared(part, &mut graphics)?))).collect::<Result<_, DocxError>>()?;
    document.styles = Arc::new(convert((*styles).clone())?);
    document.numbering = Arc::new(convert((*numbering).clone())?);
    document.comments = convert(comments)?;
    document.revisions = convert(revisions)?;
    // The shared model keeps an omitted `compatibilityMode` as `None` (Word 2007 rules); the app model has no `None`.
    let compat_mode = settings.effective_compat_mode();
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
    // The chat and the ribbon the file brought, out of the kept parts and into the model.
    take_modelled_parts(&mut document);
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
    document.styles = Arc::new(convert_ref(source.styles.as_ref())?);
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

    // The ribbon and the chat, from the model into the parts `craft-docx` carries verbatim.
    push_modelled_parts(source, &mut document)?;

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

/// `craft-docx`'s bookkeeping in `Document::passthrough`: the parts it carries verbatim with
/// their content types and relationships, `P\tpart\ttype` and `R\tpart\tid\ttype\ttarget\tI|E`
/// lines (its `EmbeddedManifest`).
const EMBEDDED_PARTS: &str = "wordcraft:embedded.parts";

/// The parts the model holds out of the kept ones: the document chat and the ribbon are parsed
/// into the model and taken out of `passthrough`, so a save writes the model's copy rather than
/// the file's bytes twice over. A chat that doesn't parse is dropped with a warning (the
/// document opens all the same); a ribbon richer than tabs, groups and macro buttons — one with
/// relationships of its own — stays kept, and its buttons are still found through
/// [`crate::custom_ui::parse_buttons`].
fn take_modelled_parts(doc: &mut wordcraft_doc::Document) {
    let Some(roots) = doc.passthrough.get(crate::custom_ui::UNMODELLED_ROOTS).cloned() else { return };
    let mut chat: Option<String> = None;
    let mut ribbons: Vec<String> = Vec::new();
    let mut seen_ribbons = std::collections::HashSet::new();
    for line in String::from_utf8_lossy(&roots).lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if let ["P", kind, target] = f.as_slice() {
            if *kind == wordcraft_doc::chat::RELATIONSHIP {
                chat = Some((*target).to_string());
            } else if crate::custom_ui::is_ribbon_rel(kind) && seen_ribbons.insert((*target).to_string()) {
                ribbons.push((*target).to_string());
            }
        }
    }
    let manifest = doc.passthrough.get(EMBEDDED_PARTS).cloned();
    let custom_xml = doc.passthrough.get("wordcraft:customXml.roots").cloned();
    // Objects read from the file keep their own relationship targets in `Embedded.refs`, outside
    // the package manifests: a kept part they name must stay available for their markup to write.
    let mut object_refs = std::collections::HashSet::new();
    doc.embedded_objects(&mut |embedded| {
        for r in &embedded.refs {
            if !r.external {
                object_refs.insert(r.target.clone());
            }
        }
    });
    let referenced_elsewhere = |part: &str, ribbon_rel: bool| {
        if object_refs.contains(part) {
            return true;
        }
        let manifest_hit = manifest.as_deref().is_some_and(|m| {
            String::from_utf8_lossy(m).lines().any(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                // Every kept embedded relationship is rewritten by the package writer; none of
                // them is replaced by the modelled ribbon, so any targeting one keeps the part.
                f.len() >= 5 && f[0] == "R" && f[4] == part
            })
        });
        let roots_hit = String::from_utf8_lossy(&roots).lines().any(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() < 3 || f[2] != part || (f[0] != "P" && f[0] != "D") {
                return false;
            }
            if ribbon_rel {
                // Only the package-root ribbon relationship is replaced by the modelled
                // ribbon; a main-document relationship targeting it is shared.
                !(f[0] == "P" && crate::custom_ui::is_ribbon_rel(f[1]))
            } else {
                // The chat's own root relationship is a P/chat line; a D main-document
                // relationship or a same-type relationship from another part is shared.
                !(f[0] == "P" && f[1] == wordcraft_doc::chat::RELATIONSHIP)
            }
        });
        let custom_xml_hit = custom_xml.as_deref().is_some_and(|m| {
            String::from_utf8_lossy(m).lines().any(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                f.len() >= 3 && f[2] == part && (f[0] == "P" || f[0] == "D")
            })
        });
        manifest_hit || roots_hit || custom_xml_hit
    };
    // A part with relationships of its own (pictures etc.) can't be modelled without losing its
    // relationship tree.
    let own_rels = |part: &str| {
        manifest
            .as_deref()
            .is_some_and(|m| String::from_utf8_lossy(m).lines().any(|l| l.strip_prefix("R\t").and_then(|r| r.split('\t').next()) == Some(part)))
    };
    // The document chat (craft-collab `docs/chat.md`): modelled, never kept as a part as well.
    if let Some(target) = chat {
        if referenced_elsewhere(&target, false) || own_rels(&target) {
            log::info!("docx: keeping chat part {target} opaque: another relationship also targets it");
        } else {
            if let Some(bytes) = doc.passthrough.get(&target) {
                match wordcraft_doc::chat::Chat::from_part_bytes(bytes) {
                    Ok(chat) => doc.chat = Arc::new(chat),
                    Err(e) => log::warn!("docx: ignoring the chat part {target}: {e}"),
                }
            }
            drop_kept_part(doc, &target);
        }
    }
    if ribbons.is_empty() {
        return;
    }
    // The document's ribbon (tabs, groups, macro buttons), modelled when that is all it holds:
    // the Office 2010 part wins over the Office 2007 one. A part with relationships of its own
    // (pictures) isn't only tabs, groups and buttons.
    // A ribbon part targeted by any non-ribbon relationship elsewhere in the package cannot be
    // removed without losing that relationship: keep every ribbon in passthrough in that case.
    if ribbons.iter().any(|p| referenced_elsewhere(p, true)) {
        return;
    }
    let chosen = ribbons.iter().find(|t| doc.passthrough.get(t.as_str()).is_some_and(|b| crate::custom_ui::is_v14(b))).or_else(|| ribbons.first());
    let Some(chosen) = chosen else { return };
    if ribbons.iter().any(|p| own_rels(p)) {
        return;
    }
    let ribbon = match doc.passthrough.get(chosen.as_str()) {
        Some(bytes) => crate::custom_ui::parse_exact(bytes),
        None => return,
    };
    let Some(ribbon) = ribbon else { return };
    // Removing any other ribbon copy must not discard content the model cannot represent.
    if ribbons.iter().any(|part| part != chosen && doc.passthrough.get(part.as_str()).is_some_and(|b| crate::custom_ui::parse_exact(b).is_none())) {
        return;
    }
    if !ribbon.is_empty() {
        doc.ribbon = Some(ribbon);
    }
    if ribbons.len() > 1 {
        log::info!("docx: the ribbon's Office 2007 copy is replaced by its Office 2010 one on save");
    }
    for part in &ribbons {
        drop_kept_part(doc, part);
    }
}

/// Take a part out of the kept ones: its bytes, its line in the unmodelled-roots manifest and
/// its lines in the embedded manifest, so nothing writes it back.
fn drop_kept_part(doc: &mut wordcraft_doc::Document, part: &str) {
    let _ = doc.passthrough.remove(part);
    let roots = crate::custom_ui::UNMODELLED_ROOTS;
    if let Some(text) = doc.passthrough.get(roots).map(|v| String::from_utf8_lossy(v).into_owned()) {
        let kept: String = text.lines().filter(|l| l.split('\t').nth(2) != Some(part)).map(|l| format!("{l}\n")).collect();
        put_manifest_text(doc, roots, kept);
    }
    if let Some(text) = doc.passthrough.get(EMBEDDED_PARTS).map(|v| String::from_utf8_lossy(v).into_owned()) {
        let kept: String = text.lines().filter(|l| l.split('\t').nth(1) != Some(part)).map(|l| format!("{l}\n")).collect();
        put_manifest_text(doc, EMBEDDED_PARTS, kept);
    }
}

/// `text` back into `passthrough` under `key`; nothing left of it means the key goes too.
fn put_manifest_text(doc: &mut wordcraft_doc::Document, key: &str, text: String) {
    if text.is_empty() {
        let _ = doc.passthrough.remove(key);
    } else {
        doc.passthrough.insert(key.to_string(), Arc::new(text.into_bytes()));
    }
}

/// The parts written from the model rather than kept: the document's ribbon and its chat, handed
/// to `craft-docx` as it carries a kept part (bytes, content type, package relationship), so its
/// writer writes them with the package.
fn push_modelled_parts(source: &wordcraft_doc::Document, document: &mut craft_wordmodel::Document) -> Result<(), DocxError> {
    // The document's ribbon, unless the file kept a richer one of its own (both would clash).
    if let Some(r) = source.ribbon.as_ref().filter(|r| !r.is_empty() && !crate::custom_ui::has_kept_ribbon(source)) {
        let part = crate::custom_ui::PART_CUSTOM_UI14;
        if part_taken(document, part) {
            return Err(DocxError::Xml(format!("{part} is taken by a kept part; the document's ribbon can't be saved")));
        } else {
            keep_modelled_part(document, part, crate::custom_ui::write(r).into_bytes(), "application/xml", crate::custom_ui::REL_CUSTOM_UI14)?;
        }
    }
    // The document chat (craft-collab `docs/chat.md`); an empty chat writes no part.
    if !source.chat.is_empty() {
        let part = wordcraft_doc::chat::PART_NAME;
        if part_taken(document, part) {
            return Err(DocxError::Xml(format!("{part} is taken by a kept part; the chat can't be saved")));
        } else {
            let bytes = source.chat.to_part_bytes();
            if bytes.len() > wordcraft_doc::chat::MAX_PART_BYTES {
                return Err(DocxError::Xml(format!("the chat is larger than {} MiB and can't be saved", wordcraft_doc::chat::MAX_PART_BYTES >> 20)));
            }
            keep_modelled_part(document, part, bytes, wordcraft_doc::chat::CONTENT_TYPE, wordcraft_doc::chat::RELATIONSHIP)?;
        }
    }
    Ok(())
}

/// Whether some kept part already goes by `part` (part names are case-insensitive).
fn part_taken(document: &craft_wordmodel::Document, part: &str) -> bool {
    document.passthrough.keys().any(|k| k.eq_ignore_ascii_case(part))
}

/// One modelled part as `craft-docx` carries a kept one: its bytes, its content type in the
/// embedded manifest, and the package relationship that reaches it in the unmodelled-roots one.
fn keep_modelled_part(
    document: &mut craft_wordmodel::Document,
    part: &str,
    bytes: Vec<u8>,
    content_type: &str,
    relationship: &str,
) -> Result<(), DocxError> {
    let relationships: usize = [crate::custom_ui::UNMODELLED_ROOTS, "wordcraft:customXml.roots"]
        .iter()
        .filter_map(|key| document.passthrough.get(*key))
        .map(|v| String::from_utf8_lossy(v).lines().filter(|line| line.starts_with("P\t")).count())
        .sum();
    if relationships >= 1024 {
        return Err(DocxError::Xml(format!(
            "the writer would omit {part}: the root-relationship manifest already has {relationships} package relationships (limit 1024)"
        )));
    }
    document.passthrough.insert(part.to_string(), Arc::new(bytes));
    push_manifest_line(document, EMBEDDED_PARTS, &format!("P\t{part}\t{content_type}"))?;
    push_manifest_line(document, crate::custom_ui::UNMODELLED_ROOTS, &format!("P\t{relationship}\t{part}"))?;
    Ok(())
}

/// `line` into the manifest kept under `key`, once.
fn push_manifest_line(document: &mut craft_wordmodel::Document, key: &str, line: &str) -> Result<(), DocxError> {
    let mut text = document.passthrough.get(key).map(|v| String::from_utf8_lossy(v).into_owned()).unwrap_or_default();
    let needs_newline = !text.is_empty() && !text.ends_with('\n');
    if text.len().saturating_add(usize::from(needs_newline)).saturating_add(line.len()).saturating_add(1) > 64 << 20 {
        return Err(DocxError::Xml(format!("the {key} manifest would exceed 64 MiB; can't add {line}")));
    }
    if !text.lines().any(|l| l == line) {
        if needs_newline {
            text.push('\n');
        }
        text.push_str(line);
        text.push('\n');
    }
    document.passthrough.insert(key.to_string(), Arc::new(text.into_bytes()));
    Ok(())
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

    /// An embedded object's own relationship target keeps a ribbon part opaque even when no
    /// package manifest names it: the object's original markup still needs those bytes.
    #[test]
    fn an_embedded_ref_keeps_its_targeted_ribbon_part_opaque() {
        let ribbon = r#"<?xml version="1.0" encoding="UTF-8"?><customUI xmlns="http://schemas.microsoft.com/office/2009/07/customui"><ribbon><tabs><tab id="t" label="T"><group id="g" label="G"><button id="b" label="B" onAction="Module1.Go"/></group></tab></tabs></ribbon></customUI>"#;
        let mut doc = wordcraft_doc::Document::new();
        let roots = format!("P\t{}\tcustomUI/original.xml\n", crate::custom_ui::REL_CUSTOM_UI14);
        doc.passthrough.insert(crate::custom_ui::UNMODELLED_ROOTS.into(), Arc::new(roots.into_bytes()));
        doc.passthrough.insert("customUI/original.xml".into(), Arc::new(ribbon.as_bytes().to_vec()));
        let embedded = wordcraft_doc::graphic::Embedded {
            xml: "<w:object/>".into(),
            refs: vec![wordcraft_doc::graphic::EmbeddedRef {
                id: "rId7".into(),
                kind: "http://schemas.openxmlformats.org/officeDocument/2006/relationships/package".into(),
                target: "customUI/original.xml".into(),
                external: false,
            }],
        };
        let mut p = wordcraft_doc::Paragraph::new();
        p.insert_object(
            0,
            wordcraft_doc::InlineObject::Image {
                media: "word/media/ole.bin".into(),
                w: 10.0,
                h: 10.0,
                alt: String::new(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: Some(Arc::new(embedded)),
            },
            &wordcraft_doc::props::CharProps::default(),
        )
        .unwrap();
        doc.body = vec![wordcraft_doc::para_block(p)];
        take_modelled_parts(&mut doc);
        assert!(doc.ribbon.is_none(), "the embedded object still needs the ribbon part");
        assert!(doc.passthrough.contains_key("customUI/original.xml"));
        assert!(crate::custom_ui::has_kept_ribbon(&doc));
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
}
