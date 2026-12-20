use super::{
    Block, CharProps, CmdError, CmdResult, Float, InlineObject, Paragraph, PartKind, Path, Pos, Rgb, Selection, Session, ShapeKind, StoryRef, Table,
    Value, Wrap, delete_selection, json, p, para_block, sel_result,
};

/// Insert a block after the caret's paragraph (splitting it if the caret is mid-paragraph).
fn insert_block_at_caret(s: &mut Session, block: Block) -> Result<Path, CmdError> {
    let at = delete_selection(s)?;
    let len = s.doc.para_at(&at).map(|p| p.len()).unwrap_or(0);
    let insert_at = if at.off == 0 {
        at.path.clone()
    } else {
        let new = s.doc.split_paragraph(&at)?;
        if at.off >= len { at.path.with_last(at.path.last() + 1) } else { new.path }
    };
    s.doc.insert_block(at.story, &insert_at, block)?;
    // Word keeps a paragraph after a table.
    let next = insert_at.with_last(insert_at.last() + 1);
    if s.doc.block(at.story, &next).is_none() {
        s.doc.insert_block(at.story, &next, Block::Para(Paragraph::new()))?;
    }
    // An empty paragraph we inserted before? Remove if the table took its place at the start.
    Ok(insert_at)
}

/// Most rows an inserted table has. The table model holds more, but an inserted table starts
/// small: the command that inserts one clamps to this, so the others read it rather than
/// repeating the number.
pub const MAX_TABLE_ROWS: usize = 1_000;

/// The width a new table's columns share, as in Word (#6303): the text width of the section the
/// caret is in, or in a section set in columns, the width of the caret's column. Headers,
/// footers and notes take their section's text width.
fn table_width_at_caret(s: &mut Session) -> f32 {
    let sect = crate::cmd::page::sect(s);
    let boxes = sect.column_boxes();
    let Some(&(_, first)) = boxes.first().filter(|_| boxes.len() > 1 && s.sel.focus.story == StoryRef::Body) else {
        return sect.text_width();
    };
    if boxes.iter().all(|(_, w)| (w - first).abs() < 0.01) {
        return first;
    }
    // Unequal columns: the one the caret is laid out in (the first when it isn't laid out). The
    // caret's lines start at their column's left edge whatever their direction; the caret's own x
    // can't tell touching columns apart, as the start of one column is the end of the other.
    let focus = s.sel.focus.clone();
    // Draft, Web, Outline and Read views lay the text out in one column, so the columns are read
    // from a print-view layout of the document, whatever the view.
    let l = if !s.view.read_mode && s.view.mode == wordcraft_layout::ViewMode::Print { s.layout() } else { s.output_layout_of(&s.doc, false, false) };
    let Some((caret, page)) = l.caret(&focus).and_then(|c| Some((c, l.pages.get(c.page)?))) else { return first };
    let lines_x = page.items.iter().find_map(|it| match it {
        wordcraft_layout::Placed::Lines { story: StoryRef::Body, path, para, l0, l1, x, .. }
            if *path == focus.path && (*l0..*l1).contains(&para.line_of(focus.off)) =>
        {
            Some(*x)
        }
        _ => None,
    });
    let x = lines_x.unwrap_or(caret.x) - page.body.x;
    // The column with the rightmost left edge at or before x. `column_boxes` is in reading order,
    // which in a right-to-left section runs leftwards, so pick by edge, not by position in it.
    boxes.iter().filter(|(cx, _)| x >= cx - 0.5).max_by(|a, b| a.0.total_cmp(&b.0)).map_or(first, |(_, w)| *w)
}

pub(super) fn table(s: &mut Session, v: &Value) -> CmdResult {
    let rows = p::u64(v, "rows").unwrap_or(2).clamp(1, MAX_TABLE_ROWS as u64) as usize;
    let cols = p::u64(v, "cols").unwrap_or(2).clamp(1, 63) as usize;
    let style = match p::str(v, "style") {
        Some(st) => Some(s.doc.styles.find(st).map(|x| x.id.clone()).ok_or_else(|| CmdError::Params(format!("no table style `{st}`")))?),
        None => None,
    };
    // Like Word, a table inserted in a right-to-left paragraph is a right-to-left table (#2634):
    // its first cell stands at the right, so Tab, which follows reading order, moves leftwards.
    let bidi = s.doc.para_at(&s.sel.focus).is_some_and(|p| s.doc.styles.resolve_para(&p.props).bidi);
    // The font, size and language of the text the table replaces, read before deleting it.
    let typing = s.typing_props();
    // The table replaces the selection: sized for where it goes once the selection is deleted, as
    // a selection across a section break leaves one section's properties.
    delete_selection(s)?;
    // A new revision, so the caret's column is read from the document after the deletion, not
    // from pages laid out before it.
    s.touch();
    let mut t = Table::new(rows, cols, table_width_at_caret(s));
    if style.is_some() {
        t.props.style = style;
    }
    if bidi {
        t.props.bidi_visual = true;
    }
    format_cell_marks(&mut t, &typing);
    let story = s.sel.focus.story;
    let path = insert_block_at_caret(s, Block::Table(t))?;
    let mut first = path.0.clone();
    first.extend([0, 0, 0]);
    s.sel = Selection::caret(Pos { story, path: Path(first), off: 0 });
    Ok(json!({"table": path.0}))
}

/// Text subsequently typed in each new cell takes its paragraph mark's formatting. Carry the
/// caret's direct font and size (#11536), and its proofing languages and no-proof flag (#6013).
/// Unset properties remain inherited, so the document and table styles can still supply them.
fn format_cell_marks(t: &mut Table, at: &CharProps) {
    for cell in t.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
        for b in &mut cell.blocks {
            if let Block::Para(p) = std::sync::Arc::make_mut(b) {
                let mark = &mut p.mark;
                for (to, from) in [
                    (&mut mark.font, &at.font),
                    (&mut mark.font_cs, &at.font_cs),
                    (&mut mark.font_ea, &at.font_ea),
                    (&mut mark.lang, &at.lang),
                    (&mut mark.lang_ea, &at.lang_ea),
                    (&mut mark.lang_bidi, &at.lang_bidi),
                ] {
                    if from.is_some() {
                        to.clone_from(from);
                    }
                }
                if at.font_ea.is_some() || at.font_ea_theme.is_some() {
                    mark.font_ea_theme = at.font_ea_theme;
                }
                if at.size.is_some() {
                    mark.size = at.size;
                }
                if at.size_cs.is_some() {
                    mark.size_cs = at.size_cs;
                }
                if at.no_proof.is_some() {
                    mark.no_proof = at.no_proof;
                }
            }
        }
    }
}

/// Minimal base64 (standard alphabet, padding optional, whitespace ignored).
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    decode_capped(s, usize::MAX)
}
/// [`base64_decode`], refusing past `max` decoded bytes: the output check runs per byte, so an
/// input far past the limit is refused before the whole of it is held. `None` is bad data;
/// `Some(None)` decoded fine but past the limit; `Some(Some(..))` is within it.
pub fn base64_decode_bounded(s: &str, max: usize) -> Option<Option<Vec<u8>>> {
    decode_capped(s, max).map(|b| (b.len() <= max).then_some(b))
}
fn decode_capped(s: &str, max: usize) -> Option<Vec<u8>> {
    fn valid(c: u8) -> bool {
        matches!(c, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'-' | b'/' | b'_' | b'=' | b' ' | b'\n' | b'\r' | b'\t')
    }
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut n = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((buf >> n) as u8);
            buf &= (1 << n) - 1;
            if out.len() > max {
                // Past the limit: the rest is only scanned for bad data, not held.
                return if s.bytes().all(valid) {
                    out.truncate(max + 1);
                    Some(out)
                } else {
                    None
                };
            }
        }
    }
    Some(out)
}

pub use craft_mime::transfer::base64 as base64_encode;

pub(crate) fn picture(s: &mut Session, v: &Value) -> CmdResult {
    let bytes = if let Some(d) = p::str(v, "data") {
        base64_decode(d).ok_or_else(|| CmdError::Params("bad base64 data".into()))?
    } else if let Some(path) = p::str(v, "path") {
        crate::io::read_file(path).map_err(CmdError::Failed)?
    } else {
        s.push_ui_request(json!({"open": "insertPicture"}));
        return sel_result(s);
    };
    place_picture(s, bytes, p::f32(v, "width"), p::str(v, "alt").unwrap_or(""))
}

/// The media extension of an encoded image by its magic bytes, as the picture probe accepted it
/// (TIFF included when its compression is one the `image` crate decodes within limits).
pub(crate) fn image_ext(bytes: &[u8]) -> &'static str {
    match bytes.get(..4) {
        Some([0x89, b'P', b'N', b'G']) => "png",
        Some([0xFF, 0xD8, ..]) => "jpeg",
        Some([b'G', b'I', b'F', _]) => "gif",
        Some([b'R', b'I', b'F', b'F']) => "webp",
        Some([b'B', b'M', ..]) => "bmp",
        Some([b'I', b'I', 0x2A, 0x00]) | Some([b'M', b'M', 0x00, 0x2A]) => "tiff",
        _ => "png",
    }
}

/// Insert an encoded image at the selection as an inline picture, `width` points wide (default:
/// its natural size at 96 ppi), never wider than the text column. The caret ends after it, so a
/// script's next typing doesn't replace it (#965); Picture Format commands still act on it. The
/// app selects a picture the person inserts (`WordApp::run`).
fn place_picture(s: &mut Session, bytes: Vec<u8>, width: Option<f32>, alt: &str) -> CmdResult {
    if bytes.len() > 200 << 20 {
        return Err(CmdError::Failed("image is larger than 200 MB".into()));
    }
    // Natural size: pixels at 96 ppi, or a metafile's own frame (WMF, EMF: #802). A picture that
    // is never decoded (a TIFF with JPEG strips, #3645) isn't inserted.
    let (natural_w, natural_h, ext) = match wordcraft_geom::picture::probe(&bytes) {
        Ok(pic) => (pic.width as f32 * 0.75, pic.height as f32 * 0.75, image_ext(&bytes)),
        Err(wordcraft_geom::picture::Refusal::Unsupported(why)) => return Err(CmdError::Failed(why.into())),
        Err(_) => match wordcraft_render::metafile_size(&bytes) {
            Some(size) => size,
            None => return Err(CmdError::Failed("not a supported image (PNG, JPEG, GIF, WebP, BMP, TIFF, WMF, EMF)".into())),
        },
    };
    // Fitted to the room where it goes: the table cell, the column, its own section (#5428).
    let max_w = s.room_at(&s.sel.ordered().0);
    let key = s.doc.add_media(bytes, ext);
    let (mut w, mut h) = (natural_w, natural_h);
    if let Some(want) = width {
        // At most 22 inches, as for icons: a huge width made the height of a tall picture infinite.
        let k = want.clamp(4.0, 1584.0) / w.max(1.0);
        w *= k;
        h *= k;
    }
    if w > max_w {
        h *= max_w / w;
        w = max_w;
    }
    let obj = InlineObject::Image {
        media: key.clone(),
        w,
        h,
        alt: alt.to_string(),
        float: Float::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    // A selected Drawing Canvas takes it in.
    if let Some(i) = crate::cmd::canvas::add_member(s, obj.clone())? {
        return Ok(json!({"media": key, "canvasMember": i}));
    }
    let props = s.typing_props();
    let at = delete_selection(s)?;
    let end = s.doc.insert_object(&at, obj, &props)?;
    s.sel = Selection::caret(end);
    Ok(json!({"media": key, "width": w, "height": h}))
}

/// Insert › Icons: a library icon (original artwork drawn in code, `wordcraft_render::icon_lib`)
/// rendered to a PNG picture `size` points square (default 1 inch) in `color` (default black).
/// Without an `id` it lists the library (narrowed by `query` and `category`) and asks a front end
/// for its icon picker.
pub(super) fn icon(s: &mut Session, v: &Value) -> CmdResult {
    use wordcraft_render::icon_lib;
    let Some(id) = p::str(v, "id") else {
        let category = p::str(v, "category").and_then(icon_lib::Category::parse);
        let icons: Vec<Value> = icon_lib::search(p::str(v, "query").unwrap_or(""), category)
            .iter()
            .map(|i| json!({"id": i.id, "name": i.name, "category": i.category.name(), "keywords": i.keywords}))
            .collect();
        s.push_ui_request(json!({"open": "icons"}));
        return Ok(json!({"icons": icons}));
    };
    let icon = icon_lib::find(id).ok_or_else(|| CmdError::Params(format!("no icon {id:?} (insert.icon without an id lists them)")))?;
    let ink = match p::str(v, "color") {
        Some(c) => Rgb::parse(c).ok_or_else(|| CmdError::Params(format!("bad color {c:?}: use RRGGBB")))?,
        None => Rgb::BLACK,
    };
    let size = p::f32(v, "size").unwrap_or(72.0).clamp(4.0, 1584.0);
    // About 300 pixels per inch, so it prints sharply.
    let px = (size * 300.0 / 72.0).round().clamp(64.0, 1024.0) as u32;
    let png = icon_lib::render(icon, px, ink).to_png();
    if png.is_empty() {
        return Err(CmdError::Failed("couldn't draw the icon".into()));
    }
    let mut r = place_picture(s, png, Some(size), icon.name)?;
    r["icon"] = json!(icon.id);
    Ok(r)
}

pub(super) fn shape(s: &mut Session, v: &Value) -> CmdResult {
    let kind: ShapeKind =
        serde_json::from_value(v.get("kind").cloned().unwrap_or(json!("rectangle"))).map_err(|e| CmdError::Params(e.to_string()))?;
    let w = p::f32(v, "width").unwrap_or(108.0).clamp(4.0, 2000.0);
    let h =
        p::f32(v, "height").unwrap_or(if kind == ShapeKind::Line { 1.0 } else { 72.0 }).clamp(if kind.is_connector() { 0.0 } else { 1.0 }, 2000.0);
    let fill = match p::str(v, "fill") {
        Some(c) => Rgb::parse(c),
        None if kind.is_open() => None,
        None => Some(Rgb(0x15, 0x60, 0x82)),
    };
    // Arrowheads on lines and connectors.
    let (arrow_start, arrow_end) = match p::str(v, "arrow") {
        Some("end") => (false, true),
        Some("start") => (true, false),
        Some("both") => (true, true),
        Some("none") | None => (false, false),
        Some(x) => return Err(CmdError::Params(format!("`arrow`: none, start, end or both, not `{x}`"))),
    };
    let extra = wordcraft_doc::connector::ShapeExtra { arrow_start, arrow_end, ..Default::default() };
    // Connectors float in front of the text, so they can be glued to floating shapes.
    let float = if kind.is_connector() {
        Float { wrap: Wrap::InFrontOfText, ..Default::default() }
    } else {
        Float { wrap: Wrap::Inline, ..Default::default() }
    };
    let stroke = p::str(v, "stroke").and_then(Rgb::parse).or(Some(Rgb(0x0E, 0x40, 0x5A)));
    let obj = InlineObject::Shape {
        kind,
        w,
        h,
        fill: fill.map(wordcraft_doc::fill::Fill::solid),
        stroke,
        stroke_width: 1.0,
        float,
        story: None,
        freeform: None,
        effects: Default::default(),
        extra,
    };
    // A selected Drawing Canvas takes it in (and stays selected for the next one).
    if crate::cmd::canvas::add_member(s, obj.clone())?.is_some() {
        return sel_result(s);
    }
    // Word draws a new shape beside what is selected and never deletes it: the shape just
    // inserted (which is selected) stays, and so does selected text (#2019). It goes after the
    // selection and becomes the selection. (A picture does replace the selection, as in Word.)
    let props = s.typing_props();
    let (_, at) = s.sel.ordered();
    let end = s.doc.insert_object(&at, obj, &props)?;
    s.sel = Selection { anchor: at, focus: end };
    sel_result(s)
}

pub(super) fn text_box(s: &mut Session, v: &Value) -> CmdResult {
    let text = p::str(v, "text").unwrap_or("").to_string();
    let w = p::f32(v, "width").unwrap_or(144.0).clamp(18.0, 2000.0);
    let h = p::f32(v, "height").unwrap_or(72.0).clamp(18.0, 2000.0);
    let id = s.doc.try_add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text(&text, CharProps::default()))])?;
    let obj = InlineObject::Shape {
        kind: ShapeKind::TextBox,
        w,
        h,
        fill: Some(wordcraft_doc::fill::Fill::solid(Rgb::WHITE)),
        stroke: Some(Rgb::BLACK),
        stroke_width: 0.75,
        float: Float::default(),
        story: Some(id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    // A selected Drawing Canvas takes it in; otherwise it goes at the caret.
    if crate::cmd::canvas::add_member(s, obj.clone())?.is_none() {
        let props = s.typing_props();
        let at = delete_selection(s)?;
        s.doc.insert_object(&at, obj, &props)?;
    }
    // Like Word, type straight into the new box.
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Part(id)));
    Ok(json!({"story": id}))
}
