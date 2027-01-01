//! Treat the selected bitmap as a page-sized template for section margins.
use super::{CmdError, CmdResult, InlineObject, Session, StoryRef, Value, p, picture, selected};
use crate::cmd::page;
use image::GenericImageView;

pub(super) fn fit(s: &mut Session, v: &Value) -> CmdResult {
    p::only_keys(v, &["mode", "threshold", "apply"])?;
    let (alpha, default_threshold) = match p::req_str(v, "mode")? {
        "alpha" => (true, 0),
        "nearWhite" => (false, 245),
        _ => return Err(CmdError::Params("mode must be alpha or nearWhite".into())),
    };
    let threshold = match v.get("threshold") {
        None => default_threshold,
        Some(x) => {
            x.as_u64().and_then(|n| u8::try_from(n).ok()).ok_or_else(|| CmdError::Params("threshold must be an integer from 0 to 255".into()))?
        }
    };
    let all = match v.get("apply") {
        None => false,
        Some(x) if x == "section" => false,
        Some(x) if x == "document" => true,
        _ => return Err(CmdError::Params("apply must be section or document".into())),
    };
    let Some((pos, InlineObject::Image { media, .. })) = selected(s) else {
        return Err(CmdError::Disabled("select a picture first".into()));
    };
    let image = picture::decode_bitmap(s, &media)?;
    let clear = |[r, g, b, a]: [u8; 4]| {
        if alpha {
            a <= threshold
        } else {
            // Composite the darkest channel over white before comparing.
            u16::from(255 - r.min(g).min(b)) * u16::from(a) <= u16::from(255 - threshold) * 255
        }
    };
    let [mut left, top, mut right, bottom] =
        interior(&image, clear).ok_or_else(|| CmdError::Failed("The center of the picture is not clear".into()))?;
    drop(image);
    if s.doc.settings.mirror_margins {
        // Keep both facing pages inside the same opening.
        left = left.max(right);
        right = left;
    }
    let focus = match pos.story {
        StoryRef::Body => s.doc.section_index_of(pos.path.0.first().copied().unwrap_or_default() as usize),
        StoryRef::Part(id) => {
            let _ = s.layout();
            page::section_of_part(s, id)
        }
    };
    // Validate every target before changing the first one.
    let sections = s.doc.sections();
    let mut changes = Vec::new();
    for (i, &(end, section)) in sections.iter().enumerate() {
        if !all && i != focus {
            continue;
        }
        let (w, h) = (section.page_w, section.page_h);
        let margins = (top * h, bottom * h, left * w, right * w);
        if !page::margins_fit((w, h), margins, section.gutter) {
            return Err(CmdError::Params(format!("The picture leaves too little room for text in section {}", i + 1)));
        }
        changes.push((end, i + 1 == sections.len(), margins));
    }
    for (end, last, margins) in changes {
        // The break is already known. Looking up its section again for every
        // change would scan the whole body once per section.
        let section = if last {
            &mut s.doc.last_section
        } else {
            s.doc
                .para_mut(StoryRef::Body, &wordcraft_doc::Path::top(end))?
                .section
                .as_deref_mut()
                .ok_or_else(|| CmdError::Failed("Missing section break".into()))?
        };
        (section.margin_top, section.margin_bottom, section.margin_left, section.margin_right) = margins;
    }
    Ok(serde_json::to_value(s.doc.sections().get(focus).map(|(_, section)| section)).unwrap_or(Value::Null))
}

/// Largest clear rectangle containing the center, as fractions inset from each edge.
/// Scan along the shorter dimension to bound scratch space even for a very wide bitmap.
fn interior(image: &image::DynamicImage, clear: impl Fn([u8; 4]) -> bool) -> Option<[f32; 4]> {
    let (w, h) = image.dimensions();
    let (cols, rows) = (w.min(h), w.max(h));
    let mut heights = vec![0u32; cols as usize];
    let mut stack: Vec<(u32, u32)> = Vec::new();
    let mut best = None;
    let mut area = 0;
    for y in 0..rows {
        for (x, height) in heights.iter_mut().enumerate() {
            let (px, py) = if w > h { (y, x as u32) } else { (x as u32, y) };
            *height = if clear(image.get_pixel(px, py).0) { *height + 1 } else { 0 };
        }
        if y < rows / 2 {
            continue;
        }
        // Increasing heights of clear runs ending on this row. A shorter column
        // closes each taller run at its widest extent. The last zero flushes the row.
        for (x, height) in heights.iter().copied().chain([0]).enumerate() {
            let right = x as u32;
            let mut start = right;
            while let Some(&(left, tall)) = stack.last()
                && tall > height
            {
                stack.pop();
                start = left;
                let top = y + 1 - tall;
                let size = u64::from(right - left) * u64::from(tall);
                if size > area && left < cols.div_ceil(2) && right > cols / 2 && top < rows.div_ceil(2) {
                    area = size;
                    best = Some([left, top, cols - right, rows - y - 1]);
                }
            }
            if height > 0 && stack.last().is_none_or(|&(_, prev)| prev < height) {
                stack.push((start, height));
            }
        }
    }
    let [a, b, c, d] = best?;
    let [l, t, r, b] = if w > h { [b, a, d, c] } else { [a, b, c, d] };
    Some([l as f32 / w as f32, t as f32 / h as f32, r as f32 / w as f32, b as f32 / h as f32])
}
