//! An explicit text edit without navigating the reader to it (#10857).

use super::{CmdError, CmdResult, Pos, Selection, Session, Value, p, sel_result, type_text};
use wordcraft_doc::para::OBJ;

/// Never clamp an invalid destination or default a malformed offset to the start.
fn endpoint(v: &Value) -> Result<Pos, CmdError> {
    let invalid = || CmdError::Params("expected a position with a paragraph path and a UTF-8 byte offset".into());
    if let Some(block) = v.get("block") {
        p::only_keys(v, &["block", "off"])?;
        let block = block.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(invalid)?;
        let off = v["off"].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(invalid)?;
        return Ok(Pos::body(block as usize, off));
    }
    p::only_keys(v, &["story", "path", "off"])?;
    let pos: Pos = serde_json::from_value(v.clone()).map_err(|_| invalid())?;
    if pos.path.0.is_empty() {
        return Err(invalid());
    }
    Ok(pos)
}

pub(super) fn replace(s: &mut Session, v: &Value) -> CmdResult {
    p::only_keys(v, &["anchor", "focus", "text"])?;
    let target = Selection { anchor: endpoint(&v["anchor"])?, focus: endpoint(&v["focus"])? };
    let (a, b) = target.ordered();
    let text = p::req_str(v, "text")?;
    if a.story != b.story || a.path != b.path || text.contains(['\r', '\u{2029}', OBJ]) {
        return Err(CmdError::Params("replaceRange takes text within one paragraph".into()));
    }
    let para = s.doc.para_at(&a).ok_or_else(|| CmdError::Params("no such paragraph".into()))?;
    let selected = para.text.get(a.off..b.off).ok_or_else(|| CmdError::Params("invalid UTF-8 byte range".into()))?;
    if selected.contains(OBJ) || s.doc.control_at(&a).is_some_and(|c| c.control.showing_placeholder) {
        return Err(CmdError::Params("the range must not replace objects or control placeholders".into()));
    }
    let tail = para.len() - b.off;
    // Use normal typing for formatting, controls and revisions. The reader's pending formatting
    // belongs to their own caret. Session::run rolls the edit and selection back on failure.
    let mut reader = std::mem::replace(&mut s.sel, target);
    let pending = s.pending.take();
    let carried = s.pending_at.take();
    let goal = s.goal_x;
    let edit = type_text(s, text);
    s.goal_x = goal;
    edit?;
    let inserted = &s.sel.focus;
    if inserted.story != a.story || inserted.path != a.path || inserted.off.checked_sub(a.off) != Some(text.len()) {
        return Err(CmdError::Disabled("typing would move outside the requested range".into()));
    }
    // A tracked deletion may keep some or all of the old bytes. Measure where the unchanged
    // suffix starts, then move both ends independently so backwards selections stay backwards.
    let end =
        s.doc.para_at(&a).and_then(|p| p.len().checked_sub(tail)).ok_or_else(|| CmdError::Failed("paragraph changed outside the range".into()))?;
    let adjust = |pos: &mut Pos, left: bool| {
        if pos.story != a.story || pos.path != a.path || pos.off < a.off {
            return;
        }
        if pos.off == a.off {
            // Text inserted at the leading edge stays outside the reader's selection.
            if a == b && left {
                pos.off = end;
            }
        } else if pos.off >= b.off {
            pos.off = end.saturating_add(pos.off - b.off);
        } else {
            pos.off = if left { a.off } else { inserted.off };
        }
    };
    let forward = reader.anchor < reader.focus;
    let backward = reader.focus < reader.anchor;
    adjust(&mut reader.anchor, forward);
    adjust(&mut reader.focus, backward);
    s.sel = reader;
    s.pending = pending;
    s.pending_at = carried.map(|_| s.sel.focus.clone());
    sel_result(s)
}
