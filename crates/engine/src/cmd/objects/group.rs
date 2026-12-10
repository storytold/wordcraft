use super::arrange::{MAX_OFFSET, is_unclamped_view, move_object, unalign, unaligned_v_rel};
use super::select::{FROZEN, INK_GROUP, holds_ink, min_size, movable_story, object_ref, object_selection, picked_objects, selected, shown_members};
use super::{CmdError, CmdResult, Float, InlineObject, Pos, Selection, Session, Spin, StoryRef, Value, Wrap, json, sel_result};
use wordcraft_doc::para::Anchor;

/// Add objects to the selection (Shift+click): the first one is selected if no object is yet;
/// one already selected is taken out again.
pub(super) fn add_object(s: &mut Session, v: &Value) -> CmdResult {
    let mut items: Vec<Value> = match v.get("objects").and_then(Value::as_array) {
        Some(a) => a.iter().take(1000).cloned().collect(),
        None => Vec::new(),
    };
    if let Some(p) = v.get("pos") {
        items.push(p.clone());
    }
    if let Some(i) = v.get("index") {
        items.push(i.clone());
    }
    if items.is_empty() {
        return Err(CmdError::Params("`pos`, `index` or `objects` required".into()));
    }
    for it in &items {
        let pos = object_ref(s, it)?;
        match object_selection(s).map(|(p, _)| p) {
            None => {
                s.also_selected.clear();
                s.sel = Selection { anchor: pos.clone(), focus: Pos { off: pos.off + wordcraft_doc::para::OBJ.len_utf8(), ..pos } };
            }
            Some(first) if first == pos => {}
            Some(_) => {
                if let Some(i) = s.also_selected.iter().position(|p| *p == pos) {
                    s.also_selected.remove(i);
                } else {
                    s.also_selected.push(pos);
                }
            }
        }
    }
    Ok(json!({"selected": picked_objects(s).iter().map(crate::cmd::pos_json).collect::<Vec<_>>()}))
}

/// Group the selected objects (Layout › Arrange › Group): one floating group object, anchored
/// where the first of them was, in the box around them all; they keep their places and sizes.
/// A group among them is merged in (its members join the new group).
pub(super) fn group(s: &mut Session, _: &Value) -> CmdResult {
    use wordcraft_doc::para::GroupChild;
    let mut picks = picked_objects(s);
    if picks.len() < 2 {
        return Err(CmdError::Disabled("select two or more pictures or shapes first".into()));
    }
    picks.sort();
    let layout = s.layout();
    let mut found = Vec::new();
    let story = picks.first().cloned().map(|p| p.story).ok_or_else(|| CmdError::Failed("nothing to group".into()))?;
    if picks.iter().any(|p| p.story != story) {
        return Err(CmdError::Disabled("objects in different stories (body, header, footer) can't be grouped".into()));
    }
    for pos in &picks {
        if pos.path.depth() > 0 || !movable_story(s, pos.story) {
            return Err(CmdError::Disabled("only objects in the body text, headers and footers (not in tables) can be grouped".into()));
        }
        let obj = s.doc.para_at(pos).and_then(|p| p.object_at(pos.off)).cloned().ok_or_else(|| CmdError::Failed("object vanished".into()))?;
        if matches!(obj, InlineObject::Graphic { .. }) {
            return Err(CmdError::Disabled(FROZEN.into()));
        }
        if obj.is_canvas() {
            return Err(CmdError::Disabled("a drawing canvas can't be grouped".into()));
        }
        if !obj.is_floating() {
            return Err(CmdError::Disabled("objects in line with text can't be grouped: choose a text wrapping for them first".into()));
        }
        let hit = layout.object(pos, s.page_hint).ok_or_else(|| CmdError::Failed("the object isn't laid out".into()))?;
        found.push((obj, hit));
    }
    let page = found.first().map(|(_, h)| h.page).unwrap_or(0);
    if found.iter().any(|(_, h)| h.page != page) {
        return Err(CmdError::Disabled("objects on different pages can't be grouped".into()));
    }
    // The members as they show on the page: each one's unturned frame and turn (a group among
    // them gives its members, its turn taken into theirs).
    let mut shown: Vec<([f32; 4], Spin, &InlineObject)> = Vec::new();
    for (obj, hit) in &found {
        let r = hit.rect;
        match obj {
            InlineObject::Group { .. } => shown.extend(shown_members(obj, [r.x, r.y, r.w, r.h])),
            _ => shown.push(([r.x, r.y, r.w, r.h], hit.spin, obj)),
        }
    }
    // The group's box takes in what they cover, turned.
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for ([x, y, w, h], spin, _) in &shown {
        let b = spin.bounds(wordcraft_geom::Rect::new(*x, *y, *w, *h));
        (x0, y0) = (x0.min(b.x), y0.min(b.y));
        (x1, y1) = (x1.max(b.right()), y1.max(b.bottom()));
    }
    if shown.is_empty() {
        return Err(CmdError::Failed("nothing to group".into()));
    }
    // `shown` already has the members of any picked group merged in, so this counts the
    // flattened members. Readers stop at the cap and would drop the rest.
    if shown.len() > wordcraft_doc::para::MAX_GROUP_CHILDREN {
        return Err(CmdError::Disabled(format!("too many objects to group (at most {})", wordcraft_doc::para::MAX_GROUP_CHILDREN)));
    }
    let (w, h) = ((x1 - x0).clamp(1.0, MAX_OFFSET), (y1 - y0).clamp(1.0, MAX_OFFSET));
    // Each member keeps its turn: the group itself starts unturned.
    let children: Vec<GroupChild> = shown
        .into_iter()
        .map(|([x, y, cw, ch], spin, obj)| {
            let mut obj = obj.clone();
            obj.set_size(cw, ch);
            if let Some(f) = obj.float_mut() {
                // Each member keeps its own alt text.
                let alt = std::mem::take(&mut f.alt);
                *f = Float { alt, ..Float::default() };
                f.set_spin(spin);
            }
            GroupChild { x: x - x0, y: y - y0, obj }
        })
        .collect();
    // The group takes the first member's placement, not its size as a share of the page or a
    // margin (the group's box is the one around its members); its members keep their own alt text.
    let mut float = found
        .first()
        .and_then(|(o, _)| o.frame())
        .map(|(_, _, f)| Float { alt: Default::default(), rel_w: None, rel_h: None, ..f.clone() })
        .unwrap_or_default();
    float.set_spin(Spin::default());
    let grouped = InlineObject::Group { w, h, float, ch_w: w, ch_h: h, children, canvas: None };
    // Take the members out, last first so the earlier positions hold, and put the group where
    // the first one was.
    let len = wordcraft_doc::para::OBJ.len_utf8();
    for pos in picks.iter().rev() {
        s.doc.delete_range(pos, &Pos { off: pos.off + len, ..pos.clone() })?;
    }
    let first = picks.first().cloned().ok_or_else(|| CmdError::Failed("nothing to group".into()))?;
    let at = s.doc.clamp(&first);
    s.doc.insert_object(&at, grouped, &wordcraft_doc::CharProps::default())?;
    s.touch();
    let pos = move_object(s, at, Some(page as u64), x0, y0, (w, h))?;
    s.also_selected.clear();
    s.sel = Selection { anchor: pos.clone(), focus: Pos { off: pos.off + len, ..pos.clone() } };
    let o = s.doc.para_at(&pos).and_then(|p| p.object_at(pos.off)).cloned();
    Ok(json!({"object": serde_json::to_value(o).unwrap_or(Value::Null), "pos": crate::cmd::pos_json(&pos)}))
}

/// The displayed origin for a group whose explicit vertical anchor is subject to body clamping.
fn wrapping_group_origin(s: &mut Session, pos: &Pos, float: &Float) -> Option<(usize, f32, f32, f32)> {
    if is_unclamped_view(s)
        || pos.story != StoryRef::Body
        || pos.path.depth() != 0
        || !wordcraft_layout::clamps_body_para_float(s.doc.settings.compat_mode, unaligned_v_rel(float), float.wrap)
    {
        return None;
    }
    let layout = s.layout();
    let hit = layout.object(pos, s.page_hint)?;
    Some((hit.page, hit.rect.y, hit.origin.y, layout.pages.get(hit.page)?.body.y))
}

/// Split the selected group back into its pictures and shapes (Layout › Arrange › Ungroup), in
/// the places and sizes the group shows them, anchored where the group was. They stay
/// selected, so Group puts them back together.
pub(super) fn ungroup(s: &mut Session, _: &Value) -> CmdResult {
    let (pos, obj) = selected(s).ok_or_else(|| CmdError::Disabled("select a group first".into()))?;
    let InlineObject::Group { w, h, float, .. } = &obj else { return Err(CmdError::Disabled("select a group first".into())) };
    if holds_ink(&obj) {
        return Err(CmdError::Disabled(INK_GROUP.into()));
    }
    // Read where the group is displayed before unalign can clamp it to the body edge.
    // In line with text it is drawn at its own size, whatever share it holds.
    let was_inline = float.wrap == Wrap::Inline;
    let clamp_ctx = wrapping_group_origin(s, &pos, float);
    let shared = !was_inline && (float.rel_w.is_some() || float.rel_h.is_some());
    // Keep the displayed size and its page together: an alignment change can repaginate.
    let lay = shared.then(|| s.layout());
    let drawn = lay.as_ref().and_then(|lay| {
        let hit = lay.object(&pos, s.page_hint)?;
        Some((hit.rect.w, hit.rect.h, lay.pages.get(hit.page)?))
    });
    // Its offsets, explicit: the members are placed from the same anchor.
    let pos = if was_inline {
        if pos.path.depth() > 0 || !movable_story(s, pos.story) {
            return Err(CmdError::Disabled("only groups in the body text, headers and footers can be ungrouped in line with text".into()));
        }
        if float.rel_w.is_some() || float.rel_h.is_some() {
            // The temporary floating group must use the inline size when finding its anchor.
            super::select::edit_float(s, &pos, |f| (f.rel_w, f.rel_h) = (None, None))?;
        }
        let hit = s.layout().object(&pos, s.page_hint).ok_or_else(|| CmdError::Failed("the object isn't laid out".into()))?;
        move_object(s, pos, Some(hit.page as u64), hit.rect.x, hit.rect.y, (*w, *h))?
    } else {
        unalign(s, &pos, float)?;
        pos
    };
    let obj = s.doc.para_at(&pos).and_then(|p| p.object_at(pos.off)).cloned().ok_or_else(|| CmdError::Failed("object vanished".into()))?;
    let Some((w, h, float)) = obj.frame() else { return Err(CmdError::Failed("object vanished".into())) };
    let (w, h) = drawn.map_or((w, h), |(dw, dh, _)| (dw, dh));
    let group_share = (float.rel_w, float.rel_h);
    let float = Float { rel_w: None, rel_h: None, ..float.clone() };
    // What the group's share is of on each axis, as layout placed it on that page: in the
    // section its anchor is in (a header's or footer's goes with the page's), on the page that
    // section is laid out on in the view (as wide as the window in the continuous views, on its
    // side in a turned section).
    let anchor_block = (pos.story == wordcraft_doc::StoryRef::Body).then(|| pos.path.0.first().copied()).flatten();
    let si = anchor_block.and_then(|b| s.doc.sections().iter().position(|(end, _)| b as usize <= *end));
    let view = s.view_layout_options();
    let base_of = |share: Option<wordcraft_doc::para::RelSize>, across: bool| {
        let (r, (_, _, page)) = (share?, drawn?);
        Some(wordcraft_layout::share_base_on(&s.doc, page, si, &view, r.from, across))
    };
    let bases = (base_of(group_share.0, true), base_of(group_share.1, false));
    // A member drawn past the 4000 pt an object's own size stops at keeps the size it showed as a
    // share of what the group's share is of (its drawn length over that length); a smaller one
    // takes its size outright.
    let part = |share: Option<wordcraft_doc::para::RelSize>, member: f32, across: bool| {
        let r = share.filter(|_| member > MAX_OFFSET)?;
        let base = if across { bases.0 } else { bases.1 }?;
        (base > 0.0).then(|| wordcraft_doc::para::RelSize {
            pct: (f64::from(member) / f64::from(base) * 100_000.0).round().clamp(1.0, f64::from(u32::MAX)) as u32,
            ..r
        })
    };
    // Members above the body edge need page anchoring to stay where the group showed them.
    let clamp_ctx = if was_inline { wrapping_group_origin(s, &pos, &float) } else { clamp_ctx };
    // Each member where the group shows it: the group's turn moves its centre about the group's
    // centre and adds to its own turn.
    let members = shown_members(&obj, [0.0, 0.0, w, h]);
    if members.is_empty() {
        return Err(CmdError::Failed("the group is empty".into()));
    }
    let members = members.into_iter().map(|([x, y, cw, ch], spin, c)| {
        let mut c = c.clone();
        let (mw, mh) = (cw.max(min_size(&c)), ch.max(min_size(&c)));
        c.set_size(mw, mh);
        // Grown to its smallest size about its centre, so it stays centred where it was.
        let (x, y) = (x - (mw - cw) / 2.0, y - (mh - ch) / 2.0);
        let mut target = None;
        if let Some(f) = c.float_mut() {
            // Each member keeps its own alt text; the group's placement is shared out.
            let alt = std::mem::take(&mut f.alt);
            let (v_rel, fy) = match clamp_ctx {
                Some((_, group_y, _, page_top)) if group_y + y < page_top => (Anchor::Page, group_y + y),
                Some((_, group_y, origin_y, _)) => {
                    let y = group_y + y;
                    target = Some(y);
                    (float.v_rel, y - origin_y)
                }
                None => (float.v_rel, float.y + y),
            };
            *f = Float { v_rel, x: (float.x + x).clamp(-MAX_OFFSET, MAX_OFFSET), y: fy.clamp(-MAX_OFFSET, MAX_OFFSET), alt, ..float.clone() };
            f.set_spin(spin);
            (f.rel_w, f.rel_h) = (part(group_share.0, mw, true), part(group_share.1, mh, false));
        }
        (c, target)
    });
    let len = wordcraft_doc::para::OBJ.len_utf8();
    s.doc.delete_range(&pos, &Pos { off: pos.off + len, ..pos.clone() })?;
    let mut at = s.doc.clamp(&pos);
    let mut placed = Vec::new();
    for (m, target) in members {
        placed.push((at.clone(), target));
        at = s.doc.insert_object(&at, m, &wordcraft_doc::CharProps::default())?;
    }
    if let Some((page, _, origin_y, _)) = clamp_ctx
        && placed.iter().any(|(_, target)| target.is_some())
    {
        // The group may use the pushed first line as its origin, while a member that would
        // overlap that line uses the paragraph top instead. Correct only the members that moved.
        s.touch();
        let layout = s.layout();
        let para = s.doc.para_mut(pos.story, &pos.path)?;
        let mut changed = false;
        for (at, target) in &placed {
            if let Some(y) = target
                && let Some(hit) = layout.object(at, page)
                && hit.page == page
                && (hit.rect.y - y).abs() > 0.01
                && (hit.origin.y - origin_y).abs() > 0.01
                && let Some(f) = para.object_at_mut(at.off).and_then(InlineObject::float_mut)
            {
                f.y = (y - hit.origin.y).clamp(-MAX_OFFSET, MAX_OFFSET);
                changed = true;
            }
        }
        if changed {
            para.touch();
        }
    }
    let first = placed.first().map(|(at, _)| at.clone()).unwrap_or(pos);
    s.sel = Selection { anchor: first.clone(), focus: Pos { off: first.off + len, ..first } };
    s.also_selected = placed.into_iter().skip(1).map(|(at, _)| at).collect();
    sel_result(s)
}
