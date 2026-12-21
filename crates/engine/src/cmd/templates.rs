//! Tools › Templates and Add-ins: the template a document is attached to, updating the
//! document's styles from it, and the Organizer (copy styles from another document or template,
//! delete and rename styles in this one).
//!
//! The attached template is kept as the file gives it (`w:attachedTemplate`, ECMA-376 Part 1
//! §17.15.1.6), and "Automatically update document styles" is `w:linkStyles` (§17.15.1.56).
//! The template path comes from the document, so it is never read on its own (not on open
//! either): only an explicit `tools.updateStyles` or `tools.attachTemplate` with `update` reads it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::Document;
use wordcraft_doc::Block;
use wordcraft_doc::numbering::{AbstractNum, Num};
use wordcraft_doc::styles::{Style, StyleKind};

use super::para::touch_all;
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

/// Longest template path or style name list we take from params.
const MAX_PATH: usize = 32 * 1024;
/// Most styles one copy takes (with the styles they are based on).
const MAX_COPY: usize = 10_000;
/// Longest style name (Word's limit).
const MAX_NAME: usize = 253;

pub fn specs() -> Vec<CommandSpec> {
    const LOC: &str = "View › Templates › Templates and Add-ins";
    vec![
        CommandSpec::new("tools.templates", "Templates and Add-ins", "View › Templates", |s, _| Ok(state(s)))
            .params(r#"{} → {"template": path|null, "linkStyles": bool} (from the ribbon, the app shows the dialog)"#)
        .pure(),
        CommandSpec::new("tools.attachTemplate", "Attach Template", LOC, attach)
            .params(r#"{"path": string, "linkStyles"?: bool, "update"?: bool (update the styles from it now), "data"?: base64 (the template's bytes, for "update")}"#),
        CommandSpec::new("tools.detachTemplate", "Detach Template", LOC, |s, _| {
            s.doc.settings.attached_template = None;
            s.doc.settings.link_styles = false;
            Ok(state(s))
        }),
        CommandSpec::new("tools.linkStyles", "Automatically Update Document Styles", LOC, |s, v| {
            s.doc.settings.link_styles = p::bool(v, "value").unwrap_or(!s.doc.settings.link_styles);
            Ok(state(s))
        })
        .params(r#"{"value"?: bool (default: toggle)}"#),
        CommandSpec::new("tools.updateStyles", "Update Styles from Template", LOC, update_styles)
            .params(r#"{"path"?: string (default: the attached template), "data"?: base64 (the file's bytes; `path` then only names it)} → {"added", "replaced"}"#),
        CommandSpec::new("styles.organizer", "Organizer", "View › Templates › Organizer", organizer)
            .params(r#"{"path"?: string, "data"?: base64} → {"document": [style], "file"?: {"path", "styles": [style]}}"#)
            .pure(),
        CommandSpec::new("styles.copyFrom", "Copy Styles", "View › Templates › Organizer", copy_from)
            .params(r#"{"path": string, "data"?: base64, "styles": [name or id]} → {"added", "replaced", "skipped"}"#),
        CommandSpec::new("styles.copyTo", "Copy Styles to File", "View › Templates › Organizer", copy_to)
            .params(r#"{"path": string (a closed Word/OpenDocument file; `data` is not accepted), "styles": [name or id]} → {"added", "replaced", "skipped", "path"}"#)
            .pure(),
        CommandSpec::new("styles.rename", "Rename Style", "View › Templates › Organizer", rename)
            .params(r#"{"style": string (name or id; custom styles only), "name": string}"#),
    ]
}

fn state(s: &Session) -> Value {
    json!({"template": s.doc.settings.attached_template, "linkStyles": s.doc.settings.link_styles})
}

fn attach(s: &mut Session, v: &Value) -> CmdResult {
    let path = p::req_str(v, "path")?.trim();
    if path.is_empty() {
        return Err(CmdError::Params("`path` is empty".into()));
    }
    if path.len() > MAX_PATH {
        return Err(CmdError::Params("`path` is too long".into()));
    }
    let path = path.to_string();
    s.doc.settings.attached_template = Some(path.clone());
    if let Some(on) = p::bool(v, "linkStyles") {
        s.doc.settings.link_styles = on;
    }
    let mut out = state(s);
    if p::bool(v, "update").unwrap_or(false) {
        let mut params = json!({"path": path});
        if let (Some(d), Some(o)) = (p::str(v, "data"), params.as_object_mut()) {
            o.insert("data".into(), json!(d));
        }
        let r = update_styles(s, &params)?;
        if let Some(o) = out.as_object_mut() {
            o.insert("updated".into(), r);
        }
    }
    Ok(out)
}

/// Copy every style of the template (and its document defaults) into the document, replacing
/// styles of the same name.
fn update_styles(s: &mut Session, v: &Value) -> CmdResult {
    let attached = s.doc.settings.attached_template.clone();
    let path = p::str(v, "path").map(str::to_string).or(attached).ok_or_else(|| CmdError::Params("no template is attached; give `path`".into()))?;
    let base = s.path.clone();
    let src = load_other(&path, p::str(v, "data"), base.as_deref())?;
    let report = apply_template_styles(&mut s.doc, &src);
    touch_all(s);
    Ok(report)
}

/// What [`update_styles`] does to a document: all of `src`'s styles and its defaults.
pub fn apply_template_styles(doc: &mut Document, src: &Document) -> Value {
    Arc::make_mut(&mut doc.styles).default_chr = src.styles.default_chr.clone();
    Arc::make_mut(&mut doc.styles).default_para = src.styles.default_para.clone();
    let ids: Vec<String> = src.styles.styles.iter().map(|st| st.id.clone()).collect();
    copy_styles(doc, src, &ids)
}

fn organizer(s: &mut Session, v: &Value) -> CmdResult {
    let mut out = json!({"document": style_list(&s.doc)});
    if let Some(path) = p::str(v, "path") {
        let base = s.path.clone();
        let other = load_other(path, p::str(v, "data"), base.as_deref())?;
        if let Some(o) = out.as_object_mut() {
            o.insert("file".into(), json!({"path": path, "styles": style_list(&other)}));
        }
    }
    Ok(out)
}

/// A document's styles for the Organizer, by name: `[{id, name, type, builtIn}]`.
/// A linked style's character half folds into its paragraph half, as in Word's style lists and
/// Manage Styles: the `w:link` pair is shown once, not as "Heading 1" plus "Heading 1 Char".
pub fn style_list(doc: &Document) -> Value {
    let mut list: Vec<&Style> = doc.styles.styles.iter().filter(|st| !doc.styles.is_linked_character_twin(st)).collect();
    list.sort_by_cached_key(|st| st.name.to_lowercase());
    Value::Array(
        list.iter()
            .map(|st| {
                let kind = match st.kind {
                    StyleKind::Paragraph => "paragraph",
                    StyleKind::Character => "character",
                    StyleKind::Table => "table",
                    StyleKind::Numbering => "numbering",
                };
                json!({"id": st.id, "name": st.name, "type": kind, "builtIn": st.builtin})
            })
            .collect(),
    )
}

/// The Organizer sends either one style name or a list. Keep the whole list here: `copy_styles`
/// owns the `MAX_COPY` cap and reports every selected style it drops. Truncating in this layer made
/// a successful export silently omit the tail of the selection (#10125 review).
fn selected_style_names<'a>(v: &'a Value) -> Result<Vec<&'a str>, CmdError> {
    match v.get("styles") {
        Some(Value::Array(a)) => Ok(a.iter().filter_map(Value::as_str).collect()),
        Some(Value::String(one)) => Ok(vec![one.as_str()]),
        _ => Err(CmdError::Params("`styles` (list of style names or ids) is required".into())),
    }
}

fn copy_from(s: &mut Session, v: &Value) -> CmdResult {
    let path = p::req_str(v, "path")?;
    let names = selected_style_names(v)?;
    if names.is_empty() {
        return Err(CmdError::Params("`styles` is empty".into()));
    }
    let base = s.path.clone();
    let src = load_other(path, p::str(v, "data"), base.as_deref())?;
    let mut ids = Vec::new();
    for n in names {
        let st = src.styles.find(n).ok_or_else(|| CmdError::Params(format!("`{path}` has no style `{n}`")))?;
        ids.push(st.id.clone());
    }
    let report = copy_styles(&mut s.doc, &src, &ids);
    touch_all(s);
    Ok(report)
}

/// The Organizer's other direction: copy styles from this document into the file on the right.
/// The file is written in place; the current document is untouched and no undo step is recorded.
fn copy_to(s: &mut Session, v: &Value) -> CmdResult {
    let path = p::req_str(v, "path")?.to_string();
    let names = selected_style_names(v)?;
    if names.is_empty() {
        return Err(CmdError::Params("`styles` is empty".into()));
    }
    // The target is a file on disk: letting the caller supply bytes would replace that file with
    // unrelated content. This command never takes `data` (unlike the import directions).
    if p::str(v, "data").is_some() {
        return Err(CmdError::Params("`styles.copyTo` doesn't accept `data`: the target is always read from `path`".into()));
    }
    let base = s.path.clone();
    let file = local_path(&path, base.as_deref()).ok_or_else(|| CmdError::Failed(format!("`{path}` is not a local file")))?;
    // Only formats that keep style definitions and the document's content may be written; a
    // Markdown/HTML/text/... export would silently drop styles (and comments or image links).
    // Legacy .doc/.dot are read-only here: the writer has no output path for them, so accepting
    // them only lets copy_styles run and then fails at save with a misleading error.
    let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if !matches!(ext.as_str(), "docx" | "docm" | "dotx" | "dotm" | "odt" | "ott") {
        return Err(CmdError::Params(format!("`.{ext}` can't keep the document's styles; export to a Word or OpenDocument file")));
    }
    // Writing under an open document only looks like a success: its in-memory copy would overwrite
    // the exported styles on the next save. Refuse until the target is closed (the minimal safe
    // choice; reconciling another open document's styles here would need session-level coordination).
    if s.find_open(&file).is_some() {
        return Err(CmdError::Failed(format!("`{path}` is open: close it before exporting styles to it")));
    }
    // Remember how the destination looked before reading it. The checked save below refuses to
    // replace a file another program changed while the Organizer was open (#lost-update).
    // A missing stamp means `save_path_checked` would treat the destination as unchanged and
    // silently overwrite a file created by someone else while the Organizer was open. Refuse
    // the export instead of downgrading to an unchecked save.
    let stamp = crate::io::file_stamp(&file).ok_or_else(|| {
        CmdError::Failed(format!("`{path}` can't be checked for changes; refusing to overwrite it"))
    })?;
    let mut dst = load_other(&path, None, base.as_deref())?;
    // The target's protection, not the source's, decides: exporting styles *from* a protected
    // document is fine, but replacing a protected target's styles is not.
    if crate::cmd::protect::enforced(&dst) {
        return Err(CmdError::Disabled("the target document is protected: stop protection before exporting styles to it".into()));
    }
    let mut ids = Vec::new();
    for n in names {
        let st = s.doc.styles.find(n).ok_or_else(|| CmdError::Params(format!("this document has no style `{n}`")))?;
        ids.push(st.id.clone());
    }
    let mut report = copy_styles(&mut dst, &s.doc, &ids);
    // The ODF writer only writes styles used by paragraphs; report only those as added
    // (#10125 review). A style copied into the in-memory target but unused by any paragraph
    // is silently dropped by the writer, so it must not appear in the report.
    if matches!(ext.as_str(), "odt" | "ott") {
        let used = used_style_ids(&dst);
        if let Some(o) = report.as_object_mut() {
            if let Some(added) = o.get_mut("added").and_then(|a| a.as_array_mut()) {
                added.retain(|name| {
                    name.as_str().is_some_and(|n| {
                        dst.styles.styles.iter().any(|st| st.name == *n && used.contains(&st.id))
                    })
                });
            }
        }
    }
    save_target(&file, &dst, Some(stamp))?;
    if let Some(o) = report.as_object_mut() {
        o.insert("path".into(), json!(path));
    }
    Ok(report)
}

/// Write a style-export destination only if it still looks as it did when the Organizer read it.
fn save_target(file: &Path, dst: &Document, stamp: Option<crate::io::FileStamp>) -> Result<(), CmdError> {
    crate::io::save_path_checked(file, dst, None, &Default::default(), stamp)
        .map(|_| ())
        .map_err(CmdError::Failed)
}

fn rename(s: &mut Session, v: &Value) -> CmdResult {
    let which = p::req_str(v, "style")?;
    let name = p::req_str(v, "name")?.trim().to_string();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(CmdError::Params(format!("a style name has 1 to {MAX_NAME} characters")));
    }
    let st = s.doc.styles.find(which).cloned().ok_or_else(|| CmdError::Params(format!("no style `{which}`")))?;
    if st.builtin {
        return Err(CmdError::Failed(format!("`{}` is a built-in style and can't be renamed", st.name)));
    }
    if s.doc.styles.styles.iter().any(|o| o.id != st.id && o.name.eq_ignore_ascii_case(&name)) {
        return Err(CmdError::Failed(format!("a style named `{name}` already exists")));
    }
    if st.kind == StyleKind::Table {
        super::table_style::check_normal_table_name(s, &name, Some(&st.id))?;
    }
    if let Some(x) = Arc::make_mut(&mut s.doc.styles).get_mut(&st.id) {
        x.name = name.clone();
    }
    touch_all(s);
    Ok(json!({"id": st.id, "name": name}))
}

/// Read another document or template: from `data` (base64 bytes, `name` gives the format) or
/// from the file `name` names (a path or `file:` URL; relative to `base`'s folder).
fn load_other(name: &str, data: Option<&str>, base: Option<&Path>) -> Result<Document, CmdError> {
    if name.len() > MAX_PATH {
        return Err(CmdError::Params("`path` is too long".into()));
    }
    // With the bytes given nothing is read, so the name only gives the format: no path is
    // resolved, and a document on a share (or a `\\?\` path) can still use a relative name.
    let file = match data {
        Some(_) => PathBuf::from(name),
        None => local_path(name, base).ok_or_else(|| CmdError::Failed(format!("`{name}` is not a local file")))?,
    };
    let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if matches!(ext.as_str(), "" | "txt" | "text") {
        return Err(CmdError::Params(format!("`{name}` is not a document or template with styles")));
    }
    match data {
        Some(d) => {
            let bytes = super::insert::base64_decode(d).ok_or_else(|| CmdError::Params("bad base64".into()))?;
            crate::io::open_bytes(name, &bytes).map_err(CmdError::Failed)
        }
        None => crate::io::open_path(&file).map_err(CmdError::Failed),
    }
}

/// A template reference as a local path: a `file:` URL (percent-encoded) becomes a path, a
/// relative path is taken from `base`'s folder. Other URLs (`http:`…) are `None`.
pub fn local_path(target: &str, base: Option<&Path>) -> Option<PathBuf> {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    let path = if lower.starts_with("file:") {
        let rest = percent_decode(t.get(5..)?);
        let rest = match rest.strip_prefix("//") {
            // `file:///x` and `file://localhost/x` are local; `file://host/share/x` names another machine.
            Some(r) if r.starts_with('/') => r.to_string(),
            Some(r) if r.len() >= 10 && r.get(..10).is_some_and(|h| h.eq_ignore_ascii_case("localhost/")) => r.get(9..)?.to_string(),
            Some(_) => return None,
            None => rest,
        };
        // `file:///C:/x` → `C:/x`.
        let b = rest.as_bytes();
        if b.first() == Some(&b'/') && b.get(1).is_some_and(u8::is_ascii_alphabetic) && b.get(2) == Some(&b':') {
            rest.get(1..)?.to_string()
        } else {
            rest
        }
    } else if t.contains("://") {
        return None;
    } else {
        t.to_string()
    };
    // Never follow a template path to another machine: opening `\\host\share\T.dotx` (or `//host/…`) from a
    // hostile document would make Windows authenticate to that host and leak the user's NTLM credentials.
    if path.is_empty() || is_network_path(&path) {
        return None;
    }
    let p = PathBuf::from(&path);
    let p = match base.and_then(Path::parent) {
        Some(dir) if p.is_relative() && !is_windows_absolute(&path) => dir.join(p),
        _ => p,
    };
    // Checked again once joined: the document's own folder may be on another machine (#3698).
    (!is_network_path(&p.to_string_lossy())).then_some(p)
}

/// Does `p` name another machine or a device, whatever separators it mixes: `\\host\share`,
/// `//host`, `\\?\UNC\…`, `\\.\UNC\…`, other devices, and the NT namespace `\??\…`. The
/// verbatim, device and NT prefixes are local when a drive letter follows (`\\?\C:\…`,
/// `\\.\C:\…`, `\??\C:\…`, #3698). Purely lexical, so it is the same on every platform.
pub(crate) fn is_network_path(p: &str) -> bool {
    let sep = |c: Option<&u8>| matches!(c, Some(b'\\' | b'/'));
    let b = p.as_bytes();
    // `\\?\`, `\\.\` or `\??\`, then `X:` and the end or a separator.
    let prefix = sep(b.first())
        && sep(b.get(3))
        && match (b.get(1), b.get(2)) {
            (Some(b'?'), Some(b'?')) => true,
            (c, Some(b'?' | b'.')) => sep(c),
            _ => false,
        };
    let drive = b.get(4).is_some_and(u8::is_ascii_alphabetic) && b.get(5) == Some(&b':') && (b.len() == 6 || sep(b.get(6)));
    if prefix {
        return !drive;
    }
    sep(b.first()) && sep(b.get(1))
}

fn is_windows_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with("\\\\") || (b.first().is_some_and(u8::is_ascii_alphabetic) && b.get(1) == Some(&b':'))
}

fn percent_decode(s: &str) -> String {
    let hex = |c: u8| (c as char).to_digit(16).and_then(|d| u8::try_from(d).ok());
    let mut out = Vec::with_capacity(s.len());
    let mut it = s.bytes();
    while let Some(c) = it.next() {
        if c != b'%' {
            out.push(c);
            continue;
        }
        let rest = it.clone();
        match (it.next().and_then(hex), it.next().and_then(hex)) {
            (Some(h), Some(l)) => out.push((h << 4) | l),
            _ => {
                out.push(b'%');
                it = rest;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The style ids used by paragraphs and runs in `doc` (body and parts), including the
/// based-on dependencies of used custom styles: what an ODF export actually writes.
fn used_style_ids(doc: &Document) -> HashSet<String> {
    fn collect(b: &Block, used: &mut HashSet<String>) {
        match b {
            Block::Para(p) => {
                if let Some(s) = &p.props.style {
                    used.insert(s.clone());
                }
                for r in &p.runs {
                    if let Some(s) = &r.props.style {
                        used.insert(s.clone());
                    }
                }
            }
            Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        for cb in &cell.blocks {
                            collect(cb, used);
                        }
                    }
                }
            }
        }
    }
    let mut used: HashSet<String> = HashSet::new();
    for b in &doc.body {
        collect(b, &mut used);
    }
    for p in doc.parts.values() {
        for b in &p.blocks {
            collect(b, &mut used);
        }
    }
    // Based-on dependencies of used custom styles (the ODF writer writes these too).
    let mut todo: Vec<String> = used.iter().cloned().collect();
    while let Some(id) = todo.pop() {
        if let Some(st) = doc.styles.get(&id) {
            if let Some(b) = st.based_on.as_deref() {
                if used.insert(b.to_string()) {
                    todo.push(b.to_string());
                }
            }
        }
    }
    used
}

/// Copy styles `ids` of `src` into `doc`, Organizer-style: a style replaces the document's style
/// of the same name (and kind), or is added (under its own id when that is free). The styles they
/// are based on that the document lacks, their `next` styles and their linked halves, come too;
/// `based on`, `next` and `linked` are mapped to the document's ids, and lists a style numbers
/// with are copied.
/// Returns `{"added": [name], "replaced": [name], "skipped": [name]}`.
pub fn copy_styles(doc: &mut Document, src: &Document, ids: &[String]) -> Value {
    let sheet = &src.styles;
    let same_name = |doc: &Document, st: &Style| doc.styles.styles.iter().find(|d| d.name.eq_ignore_ascii_case(&st.name)).map(|d| d.id.clone());
    // A base (or a next style) can only be reused when the target's same-named style has the
    // source's kind: a character style must never become a paragraph style's base.
    let same_name_kind = |doc: &Document, st: &Style| {
        doc.styles.styles.iter().find(|d| d.name.eq_ignore_ascii_case(&st.name) && d.kind == st.kind).map(|d| d.id.clone())
    };
    // What to copy: the asked-for styles, their linked halves, missing bases and next styles.
    let mut want: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<String> = ids.iter().rev().cloned().collect();
    while let Some(id) = queue.pop() {
        if want.len() >= MAX_COPY {
            // The cap is checked after the pop. Put this id back so the skipped-reporting
            // loop below still sees it: it is in neither `want_set` nor `queue` otherwise,
            // and a dropped dependency would vanish from the report (#10125 post-push).
            queue.push(id);
            break;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(st) = sheet.get(&id) else { continue };
        want.push(id.clone());
        if let Some(l) = st.linked.as_deref()
            && sheet.get(l).is_some_and(|x| x.linked.as_deref() == Some(st.id.as_str()))
        {
            queue.push(l.to_string());
        }
        if let Some(b) = st.based_on.as_deref()
            && let Some(base) = sheet.get(b)
            && same_name_kind(doc, base).is_none()
        {
            queue.push(b.to_string());
        }
        if let Some(n) = st.next.as_deref()
            && let Some(next) = sheet.get(n)
            && same_name_kind(doc, next).is_none()
        {
            queue.push(n.to_string());
        }
    }
    // Ids in the document, in `src` order.
    let mut map: HashMap<String, String> = HashMap::new();
    let mut order: Vec<(String, String)> = Vec::new();
    let (mut added, mut replaced, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    // A selected style may have been dropped when the dependency traversal hit MAX_COPY.
    // It must still appear in the report; otherwise the command claims success while
    // silently ignoring part of the user's selection.
    let want_set: HashSet<String> = want.iter().cloned().collect();
    // One dedup set shared by both skipped-reporting loops. A selected id dropped at
    // MAX_COPY is reported by the first loop and can still be sitting in `queue` when
    // the traversal stops, so the second loop must not report it again (#10125 review).
    let mut reported: HashSet<String> = HashSet::new();
    for id in ids.iter() {
        if !want_set.contains(id.as_str()) && reported.insert(id.clone()) {
            if let Some(st) = sheet.get(id.as_str()) {
                skipped.push(st.name.clone());
            }
        }
    }
    // Dependencies queued before the copy limit stopped the traversal were never copied
    // either, so their formatting link would be cleared on resolution without any warning
    // (#10125 review); report them as skipped. Base and `next` are only queued when no
    // same-name/same-kind match exists, so a match here could only be a linked half. A linked
    // half resolves through the copied `map` only (never same_name_kind), so even with a
    // same-name/same-kind counterpart in the destination its link is dropped without a report
    // unless we report it here too (#10125 full review).
    for id in queue {
        if want_set.contains(&id) || !reported.insert(id.clone()) {
            continue;
        }
        if let Some(st) = sheet.get(&id) {
            skipped.push(st.name.clone());
        }
    }
    let want = want_set;
    // Remap revision indices in copied style changes: import the referenced revisions
    // from the source document so the copied para_change/chr_change rev indices point
    // at the right revisions in the target (#10125 review).
    let mut rev_map: HashMap<u32, u32> = HashMap::new();
    {
        let mut revs: Vec<u32> = Vec::new();
        for st in sheet.styles.iter().filter(|st| want.contains(&st.id)) {
            if let Some(c) = st.para_change.as_deref() {
                revs.push(c.rev);
            }
            if let Some(c) = st.chr_change.as_deref() {
                revs.push(c.rev);
            }
        }
        let mut seen_revs: HashSet<u32> = HashSet::new();
        for rev in revs {
            if !seen_revs.insert(rev) {
                continue;
            }
            if let Some(src_rev) = src.revisions.get(rev as usize) {
                let target_rev = doc.revisions.len() as u32;
                Arc::make_mut(&mut doc.revisions).push(src_rev.clone());
                rev_map.insert(rev, target_rev);
            }
        }
    }
    for st in sheet.styles.iter().filter(|st| want.contains(&st.id)) {
        // Prefer a same-name, same-kind destination. A same-name style of a different kind must
        // not hide a later compatible one: report a skip only when no same-kind match exists
        // (#10125 review, finding 4901291412).
        let target = match same_name_kind(doc, st) {
            Some(existing) => {
                replaced.push(st.name.clone());
                existing
            }
            None if same_name(doc, st).is_some() => {
                skipped.push(st.name.clone());
                continue;
            }
            None => {
                added.push(st.name.clone());
                if doc.styles.get(&st.id).is_none() { st.id.clone() } else { doc.styles.new_id(&st.name) }
            }
        };
        let builtin = doc.styles.get(&target).is_some_and(|d| d.builtin) || st.builtin;
        let mut st_copy = st.clone();
        if let Some(ref mut c) = st_copy.para_change {
            if let Some(&target_rev) = rev_map.get(&c.rev) {
                c.rev = target_rev;
            }
        }
        if let Some(ref mut c) = st_copy.chr_change {
            if let Some(&target_rev) = rev_map.get(&c.rev) {
                c.rev = target_rev;
            }
        }
        Arc::make_mut(&mut doc.styles).upsert(Style { id: target.clone(), builtin, ..st_copy });
        map.insert(st.id.clone(), target.clone());
        order.push((st.id.clone(), target));
    }
    // References to `src` ids → the document's ids (copied styles, or same-named ones).
    let resolve = |doc: &Document, map: &HashMap<String, String>, r: &str| -> Option<String> {
        // The dependency queue above only reuses a same-named style when its kind matches the
        // source dependency. Resolution must make the same choice, or a same-named character
        // style can steal a paragraph's `basedOn` and be cleared by the kind filter below.
        map.get(r).cloned().or_else(|| sheet.get(r).and_then(|dep| same_name_kind(doc, dep)))
    };
    let mut nums: HashMap<u32, u32> = HashMap::new();
    for (src_id, target) in order {
        let Some(st) = sheet.get(&src_id) else { continue };
        let based_on = st
            .based_on
            .as_deref()
            .and_then(|r| resolve(doc, &map, r))
            .filter(|b| *b != target && doc.styles.get(b).is_some_and(|d| d.kind == st.kind));
        let next = st
            .next
            .as_deref()
            .and_then(|r| resolve(doc, &map, r))
            .filter(|n| doc.styles.get(n).is_some_and(|d| d.kind == st.kind));
        let linked = st.linked.as_deref().and_then(|r| map.get(r).cloned());
        let numbering = st.para.numbering.map(|mut n| {
            if n.num != 0 {
                n.num = import_num(doc, src, n.num, &map, &mut nums).unwrap_or(0);
            }
            n
        });
        if let Some(d) = Arc::make_mut(&mut doc.styles).get_mut(&target) {
            d.based_on = based_on;
            d.next = next;
            d.linked = linked;
            d.para.numbering = numbering.filter(|n| n.num != 0 || st.para.numbering.is_some_and(|o| o.num == 0));
            if d.para.numbering.is_some() {
                d.numbering_from_base = false;
            }
        }
    }
    super::fmt_revisions::recompute_inherited_numbering(Arc::make_mut(&mut doc.styles));
    json!({"added": added, "replaced": replaced, "skipped": skipped})
}

/// Copy list `num` of `src` (and its abstract list) into `doc` under new ids; memoised in `done`.
fn import_num(doc: &mut Document, src: &Document, num: u32, map: &HashMap<String, String>, done: &mut HashMap<u32, u32>) -> Option<u32> {
    if let Some(n) = done.get(&num) {
        return Some(*n);
    }
    let n = src.numbering.nums.iter().find(|n| n.id == num)?;
    let abs = src.numbering.abstracts.iter().find(|a| a.id == n.abstract_id)?;
    // A destination can legally hold a list with id u32::MAX. Allocating max+1 overflows, which
    // used to drop this style's numbering yet still report it under added/replaced (#10125 full
    // review). free_id takes the lowest unused id instead, so the list is really copied. This is
    // shared by every style in `order`, including ones newly reached through `next`.
    let new_abs = wordcraft_doc::free_id(
        doc.numbering.abstracts.iter().map(|a| a.id).max(),
        doc.numbering.abstracts.iter().map(|a| a.id),
        0,
    )?;
    let new_num = wordcraft_doc::free_id(
        doc.numbering.nums.iter().map(|n| n.id).max(),
        doc.numbering.nums.iter().map(|n| n.id),
        1,
    )?;
    // Resolve a level's numbering style through the copied map, or through the source style's
    // name+kind. Never fall back to a coincident destination id: a source level can link a style
    // left outside the copy closure whose id happens to name an unrelated style in the
    // destination, which would attach numbering to the wrong style (#10125 post-push review).
    // The same resolution must apply to a Num's own level_overrides: those take precedence over
    // the abstract levels, so a stale source id there still wins and mis-associates the list.
    let remap_style = |style: &Option<String>| -> Option<String> {
        style.as_deref().and_then(|s| {
            map.get(s).cloned().or_else(|| {
                src.styles
                    .get(s)
                    .and_then(|src_style| doc.styles.styles.iter().find(|d| {
                        d.name.eq_ignore_ascii_case(&src_style.name) && d.kind == src_style.kind
                    }))
                    .map(|d| d.id.clone())
            })
        })
    };
    let mut levels = abs.levels.clone();
    for l in &mut levels {
        l.style = remap_style(&l.style);
    }
    let mut level_overrides = n.level_overrides.clone();
    for (_, l) in &mut level_overrides {
        l.style = remap_style(&l.style);
    }
    Arc::make_mut(&mut doc.numbering).abstracts.push(AbstractNum {
        id: new_abs,
        name: abs.name.clone(),
        levels,
        restart_after_section_break: abs.restart_after_section_break,
        ..Default::default()
    });
    Arc::make_mut(&mut doc.numbering).nums.push(Num { id: new_num, abstract_id: new_abs, level_overrides, ..n.clone() });
    done.insert(num, new_num);
    Some(new_num)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::numbering::ListKind;
    use wordcraft_doc::props::{CharProps, NumRef};

    #[test]
    fn organizer_list_folds_a_linked_character_twin() {
        let mut d = Document::new();
        let mut para = Style {
            id: "MyHead".into(),
            name: "My Head".into(),
            kind: StyleKind::Paragraph,
            ..Default::default()
        };
        para.linked = Some("MyHeadChar".into());
        let mut twin = Style {
            id: "MyHeadChar".into(),
            name: "My Head 字符".into(),
            kind: StyleKind::Character,
            ..Default::default()
        };
        twin.linked = Some("MyHead".into());
        Arc::make_mut(&mut d.styles).styles.extend([para, twin]);

        let listed = style_list(&d);
        let names: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|x| x["name"].as_str()).collect();
        assert!(names.contains(&"My Head"), "the paragraph half is listed: {names:?}");
        assert!(!names.contains(&"My Head 字符"), "Word folds the twin; the Organizer must too: {names:?}");
    }

    #[test]
    fn copying_styles_out_is_pure() {
        let spec = specs().into_iter().find(|s| s.id == "styles.copyTo").unwrap();
        assert!(!spec.mutates, "exporting styles must not be blocked by document protection");
    }

    #[test]
    fn style_export_refuses_a_target_without_a_stamp() {
        let dir = std::env::temp_dir().join(format!("wordcraft-templates-no-stamp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Missing.dotx");
        let mut s = Session::new(template());
        let err = s.run("styles.copyTo", &json!({"path": path.to_string_lossy(), "styles": ["Callout"]}))
            .unwrap_err().to_string();
        assert!(err.contains("checked for changes"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn style_export_reports_selections_dropped_by_the_copy_limit() {
        let mut src = Document::new();
        let mut ids = Vec::new();
        let roots = MAX_COPY / 2 + 1;
        for i in 0..roots {
            let root = format!("Bulk{i}");
            let next = format!("BulkNext{i}");
            Arc::make_mut(&mut src.styles).upsert(Style {
                id: root.clone(), name: root.clone(), kind: StyleKind::Paragraph,
                next: Some(next.clone()), ..Default::default()
            });
            Arc::make_mut(&mut src.styles).upsert(Style {
                id: next, name: format!("Bulk Next {i}"), kind: StyleKind::Paragraph,
                ..Default::default()
            });
            ids.push(root);
        }
        let mut dst = Document::new();
        let report = copy_styles(&mut dst, &src, &ids);
        let last = format!("Bulk{}", roots - 1);
        let skipped = report["skipped"].as_array().unwrap();
        assert!(skipped.iter().any(|n| n.as_str() == Some(last.as_str())), "{report}");
        // A root dropped at MAX_COPY is reported by the selected loop and can still be left in
        // `queue` for the dependency loop. It must appear exactly once in `skipped` (#10125
        // review): the two loops share one dedup set, so the export notice has no duplicates.
        let last_count = skipped.iter().filter(|n| n.as_str() == Some(last.as_str())).count();
        assert_eq!(last_count, 1, "a dropped selected style must be reported once: {report}");
        let mut seen = HashSet::new();
        for n in skipped {
            assert!(seen.insert(n.as_str()), "skipped must not repeat a style: {report}");
        }

        // The command layer must hand the full selection to copy_styles; otherwise the tail is
        // gone before the report above can mention it (#10125 review).
        let params = json!({"styles": (0..=MAX_COPY).map(|i| format!("Bulk{i}")).collect::<Vec<_>>()});
        assert_eq!(selected_style_names(&params).unwrap().len(), MAX_COPY + 1);
    }

    #[test]
    fn unique_selections_beyond_copy_limit_are_each_skipped_once() {
        // With MAX_COPY + 2 unique selected styles and no dependencies, the two styles beyond
        // the cap stay in `queue` after traversal stops. Both reporting loops see them, so the
        // shared dedup set must keep each name to a single `skipped` entry (#10125 post-push).
        let mut src = Document::new();
        let mut ids = Vec::new();
        for i in 0..MAX_COPY + 2 {
            let id = format!("Unique{i}");
            Arc::make_mut(&mut src.styles).upsert(Style {
                id: id.clone(), name: id.clone(), kind: StyleKind::Paragraph,
                ..Default::default()
            });
            ids.push(id);
        }
        let mut dst = Document::new();
        let report = copy_styles(&mut dst, &src, &ids);
        let skipped = report["skipped"].as_array().unwrap();
        assert_eq!(skipped.len(), 2, "exactly the two omitted styles must be reported: {skipped:?}");
        let mut seen = HashSet::new();
        for n in skipped {
            assert!(seen.insert(n.as_str()), "no duplicate in skipped: {skipped:?}");
        }
    }

    #[test]
    fn a_repeated_omitted_selection_is_reported_once() {
        // The selection itself can repeat an id that lands beyond MAX_COPY. The first loop must
        // gate on the dedup set, not just the `want_set` check, or the name is pushed twice
        // (#10125 post-push review).
        let mut src = Document::new();
        let mut ids = Vec::new();
        for i in 0..MAX_COPY {
            let id = format!("Root{i}");
            Arc::make_mut(&mut src.styles).upsert(Style {
                id: id.clone(), name: id.clone(), kind: StyleKind::Paragraph,
                ..Default::default()
            });
            ids.push(id);
        }
        // Two copies of the same omitted id, appended after the cap is filled.
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "Omitted".into(), name: "Omitted".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        ids.push("Omitted".into());
        ids.push("Omitted".into());
        let mut dst = Document::new();
        let report = copy_styles(&mut dst, &src, &ids);
        let skipped = report["skipped"].as_array().unwrap();
        let omitted = skipped.iter().filter(|n| n.as_str() == Some("Omitted")).count();
        assert_eq!(omitted, 1, "a repeated omitted id must be reported once: {skipped:?}");
    }

    #[test]
    fn a_dependency_popped_at_the_copy_limit_is_reported_as_skipped() {
        // Fill `want` to MAX_COPY with styles whose last one carries a `next` dependency. The
        // traversal pops that dependency only after the cap is reached; without re-queueing the
        // popped id it lands in neither `want_set` nor `queue` and vanishes from the report
        // (#10125 post-push review). The dependency must be listed in `skipped` exactly once.
        let mut src = Document::new();
        let mut ids = Vec::new();
        for i in 0..MAX_COPY - 1 {
            let id = format!("Fill{i}");
            Arc::make_mut(&mut src.styles).upsert(Style {
                id: id.clone(), name: id.clone(), kind: StyleKind::Paragraph,
                ..Default::default()
            });
            ids.push(id);
        }
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "LastRoot".into(), name: "LastRoot".into(), kind: StyleKind::Paragraph,
            next: Some("TailNext".into()), ..Default::default()
        });
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "TailNext".into(), name: "Tail Next".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        ids.push("LastRoot".into());
        let mut dst = Document::new();
        let report = copy_styles(&mut dst, &src, &ids);
        let skipped = report["skipped"].as_array().unwrap();
        let tail = skipped.iter().filter(|n| n.as_str() == Some("Tail Next")).count();
        assert_eq!(tail, 1, "the dependency popped at the cap must be reported once: {skipped:?}");
    }

    #[test]
    fn a_linked_half_dropped_at_the_copy_limit_is_reported_despite_a_same_named_twin() {
        // A paragraph P links a character style C; C is queued before MAX_COPY stops the
        // traversal, so C is never copied and P's link is cleared (linked resolves via the
        // copied map only). When the destination has a same-name/same-kind C, the old
        // same_name_kind check hid C from `skipped` entirely (#10125 full review). The omitted
        // linked half must be reported; the destination twin does not count as copied.
        let mut src = Document::new();
        let mut ids = Vec::new();
        for i in 0..MAX_COPY - 1 {
            let id = format!("Fill{i}");
            Arc::make_mut(&mut src.styles).upsert(Style {
                id: id.clone(), name: id.clone(), kind: StyleKind::Paragraph,
                ..Default::default()
            });
            ids.push(id);
        }
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "LinkedPara".into(), name: "Linked Para".into(), kind: StyleKind::Paragraph,
            linked: Some("CharHalf".into()), ..Default::default()
        });
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "CharHalf".into(), name: "Char Half".into(), kind: StyleKind::Character,
            linked: Some("LinkedPara".into()), ..Default::default()
        });
        ids.push("LinkedPara".into());
        let mut dst = Document::new();
        // A same-name, same-kind counterpart already exists in the destination.
        Arc::make_mut(&mut dst.styles).upsert(Style {
            id: "DstCharHalf".into(), name: "Char Half".into(), kind: StyleKind::Character,
            ..Default::default()
        });
        let report = copy_styles(&mut dst, &src, &ids);
        let skipped = report["skipped"].as_array().unwrap();
        assert_eq!(skipped.iter().filter(|n| n.as_str() == Some("Char Half")).count(), 1,
            "the linked half dropped at the cap must be reported once: {skipped:?}");
    }

    #[test]
    fn a_same_named_character_style_does_not_steal_a_paragraph_base() {
        let mut src = Document::new();
        {
            let styles = Arc::make_mut(&mut src.styles);
            styles.upsert(Style { id: "BaseP".into(), name: "Base".into(), kind: StyleKind::Paragraph, ..Default::default() });
            styles.upsert(Style {
                id: "ChildP".into(), name: "Child".into(), kind: StyleKind::Paragraph,
                based_on: Some("BaseP".into()), ..Default::default()
            });
        }
        let mut dst = Document::new();
        {
            let styles = Arc::make_mut(&mut dst.styles);
            // The wrong-kind twin comes first: any-kind lookup would choose it for `BaseP`.
            styles.upsert(Style {
                id: "BaseC".into(), name: "Base".into(), kind: StyleKind::Character, ..Default::default()
            });
            styles.upsert(Style {
                id: "BaseP".into(), name: "Base".into(), kind: StyleKind::Paragraph, ..Default::default()
            });
        }

        let report = copy_styles(&mut dst, &src, &["ChildP".to_string()]);
        let child = dst.styles.get("ChildP").expect("the child style was copied");
        assert_eq!(child.based_on.as_deref(), Some("BaseP"), "kind-aware lookup must skip the character twin: {report}");
    }

    #[test]
    fn a_same_kind_twin_is_replaced_even_after_a_wrong_kind_match() {
        // The destination holds a character "Memo" first and a paragraph "Memo" later. Exporting
        // a paragraph "Memo" must replace the paragraph twin, not skip because the first name
        // match had the wrong kind (#10125 finding 4901291412).
        let mut src = Document::new();
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "MemoP".into(), name: "Memo".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        let mut dst = Document::new();
        {
            let styles = Arc::make_mut(&mut dst.styles);
            styles.upsert(Style {
                id: "MemoC".into(), name: "Memo".into(), kind: StyleKind::Character,
                ..Default::default()
            });
            styles.upsert(Style {
                id: "MemoP".into(), name: "Memo".into(), kind: StyleKind::Paragraph,
                ..Default::default()
            });
        }
        let report = copy_styles(&mut dst, &src, &["MemoP".to_string()]);
        let replaced = report["replaced"].as_array().unwrap();
        let skipped = report["skipped"].as_array().unwrap();
        assert!(replaced.iter().any(|n| n.as_str() == Some("Memo")), "same-kind twin must be replaced: {report}");
        assert!(!skipped.iter().any(|n| n.as_str() == Some("Memo")), "a compatible twin must not be skipped: {report}");
    }

    #[test]
    fn style_export_refuses_to_replace_a_file_changed_after_it_was_read() {
        let path = save("copy-to-stamp", &Document::new());
        let stale = crate::io::file_stamp(&path);
        std::fs::write(&path, b"newer content from another program").unwrap();
        let err = save_target(&path, &template(), stale).unwrap_err().to_string();
        assert!(err.contains("changed or removed"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), b"newer content from another program", "the newer file was left alone");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A template built in code: a changed Heading 1, a custom "Callout" based on a custom
    /// "Box" (missing in the document) and a numbered "Steps" style.
    fn template() -> Document {
        let mut t = Document::new();
        if let Some(h) = Arc::make_mut(&mut t.styles).get_mut("Heading1") {
            h.chr.size = Some(31.0);
        }
        Arc::make_mut(&mut t.styles).upsert(Style {
            id: "Box".into(),
            name: "Box".into(),
            kind: StyleKind::Paragraph,
            based_on: Some("Normal".into()),
            ..Default::default()
        });
        Arc::make_mut(&mut t.styles).upsert(Style {
            id: "Callout".into(),
            name: "Callout".into(),
            kind: StyleKind::Paragraph,
            based_on: Some("Box".into()),
            chr: CharProps { italic: Some(true), ..Default::default() },
            ..Default::default()
        });
        let num = Arc::make_mut(&mut t.numbering).add_list(ListKind::Numbered);
        Arc::make_mut(&mut t.styles).upsert(Style {
            id: "Steps".into(),
            name: "Steps".into(),
            kind: StyleKind::Paragraph,
            para: wordcraft_doc::props::ParaProps { numbering: Some(NumRef { num, level: 0 }), ..Default::default() },
            ..Default::default()
        });
        t
    }

    fn save(name: &str, doc: &Document) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wordcraft-templates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Report.dotx");
        crate::io::save_path(&path, doc).unwrap();
        path
    }

    #[test]
    fn update_styles_from_template_is_one_undo_step() {
        let path = save("update", &template());
        let mut s = Session::new(Document::new());
        s.run("tools.attachTemplate", &json!({"path": path.to_string_lossy()})).unwrap();
        assert_eq!(s.doc.settings.attached_template.as_deref(), Some(path.to_string_lossy().as_ref()));
        let before = s.doc.styles.clone();
        let r = s.run("tools.updateStyles", &json!({})).unwrap();
        assert!(r["replaced"].as_array().unwrap().iter().any(|n| n == "heading 1" || n == "Heading 1"), "{r}");
        assert_eq!(s.doc.styles.get("Heading1").unwrap().chr.size, Some(31.0));
        let callout = s.doc.styles.get("Callout").unwrap();
        assert_eq!(callout.based_on.as_deref(), Some("Box"), "the missing base came along");
        let steps = s.doc.styles.get("Steps").unwrap().para.numbering.unwrap();
        assert!(s.doc.numbering.nums.iter().any(|n| n.id == steps.num), "the style's list was copied");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc.styles, before);
        // A missing template is an error, not a crash, and changes nothing.
        let err = s.run("tools.updateStyles", &json!({"path": "/nonexistent/x.dotx"}));
        assert!(err.is_err());
        assert_eq!(s.doc.styles, before);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn organizer_copies_renames_and_undoes() {
        let path = save("organizer", &template());
        let p = path.to_string_lossy().to_string();
        let mut s = Session::new(Document::new());
        let listed = s.run("styles.organizer", &json!({"path": p})).unwrap();
        assert!(listed["file"]["styles"].as_array().unwrap().iter().any(|x| x["name"] == "Callout"));
        let r = s.run("styles.copyFrom", &json!({"path": p, "styles": ["Callout"]})).unwrap();
        assert_eq!(r["added"], json!(["Box", "Callout"]));
        assert_eq!(s.doc.styles.get("Callout").unwrap().chr.italic, Some(true));
        s.run("styles.rename", &json!({"style": "Callout", "name": "Aside"})).unwrap();
        assert_eq!(s.doc.styles.find("Aside").map(|x| x.id.as_str()), Some("Callout"));
        assert!(s.run("styles.rename", &json!({"style": "Normal", "name": "Plain"})).is_err(), "built-in styles keep their names");
        assert!(s.run("styles.rename", &json!({"style": "Aside", "name": "Box"})).is_err(), "names stay unique");
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.doc.styles.find("Callout").is_some());
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.doc.styles.get("Callout").is_none() && s.doc.styles.get("Box").is_none());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// The template path comes from the document, so opening never reads it, even with
    /// "Automatically update document styles" on: only an explicit `tools.updateStyles` does.
    #[test]
    fn organizer_copies_styles_to_a_file() {
        // The Organizer's left column is this document; Export must be able to write a style
        // from there into the file shown on the right, not only import from right to left.
        let path = save("copy-to", &Document::new());
        let p = path.to_string_lossy().to_string();
        let mut s = Session::new(template());
        let r = s.run("styles.copyTo", &json!({"path": p, "styles": ["Callout"]})).unwrap();
        let added = r["added"].as_array().unwrap();
        assert!(added.iter().any(|n| n == "Callout"), "{r}");
        assert!(added.iter().any(|n| n == "Box"), "the missing base must come along: {r}");

        let file = crate::io::open_path(&path).unwrap();
        assert_eq!(file.styles.get("Callout").unwrap().chr.italic, Some(true));
        assert_eq!(file.styles.get("Callout").unwrap().based_on.as_deref(), Some("Box"));
        assert!(s.doc.styles.get("Callout").is_some(), "the current document is unchanged");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn opening_a_linked_document_never_reads_its_template() {
        let path = save("open", &template());
        let mut d = Document::new();
        d.settings.attached_template = Some("Report.dotx".into());
        d.settings.link_styles = true;
        let doc_path = path.with_file_name("Letter.docx");
        crate::io::save_path(&doc_path, &d).unwrap();
        let mut s = Session::new(Document::new());
        s.run("file.open", &json!({"path": doc_path.to_string_lossy()})).unwrap();
        assert_eq!(s.doc.settings.attached_template.as_deref(), Some("Report.dotx"), "the reference is kept");
        assert!(s.doc.settings.link_styles);
        assert_ne!(s.doc.styles.get("Heading1").unwrap().chr.size, Some(31.0), "the template's styles were not read");
        assert!(s.doc.styles.get("Callout").is_none());
        assert!(!s.dirty);
        // The user's explicit update reads it (relative to the document's folder).
        s.run("tools.updateStyles", &json!({})).unwrap();
        assert_eq!(s.doc.styles.get("Heading1").unwrap().chr.size, Some(31.0));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Ultrareview of #3698: with the template's bytes given (`data`) nothing is read from a path,
    /// so a document opened from a share or a `\\?\` path can still attach, update and organise
    /// styles from a template named relative to it. Without the bytes, the share is never read.
    #[test]
    fn template_bytes_need_no_local_path() {
        let data = crate::cmd::insert::base64_encode(&wordcraft_docx::write(&template()).unwrap());
        for doc_path in ["//fileserver/share/Letter.docx", "//?/C:/docs/Letter.docx"] {
            let mut s = Session::new(Document::new());
            s.path = Some(PathBuf::from(doc_path));
            s.run("tools.attachTemplate", &json!({"path": "Report.dotx", "data": data, "update": true})).unwrap();
            assert_eq!(s.doc.styles.get("Heading1").unwrap().chr.size, Some(31.0), "{doc_path}");
            s.run("tools.updateStyles", &json!({"path": "Report.dotx", "data": data})).unwrap();
            let listed = s.run("styles.organizer", &json!({"path": "Report.dotx", "data": data})).unwrap();
            assert!(listed["file"]["styles"].as_array().unwrap().iter().any(|x| x["name"] == "Callout"), "{doc_path}");
            s.run("styles.copyFrom", &json!({"path": "Report.dotx", "data": data, "styles": ["Callout"]})).unwrap();
            assert!(s.doc.styles.get("Callout").is_some(), "{doc_path}");
        }
        let mut s = Session::new(Document::new());
        s.path = Some(PathBuf::from("//fileserver/share/Letter.docx"));
        let err = s.run("tools.updateStyles", &json!({"path": "Report.dotx"})).unwrap_err().to_string();
        assert!(err.contains("not a local file"), "{err}");
    }

    #[test]
    fn template_references_become_local_paths() {
        assert_eq!(local_path("file:///C:/Users/A%20B/T.dotx", None), Some(PathBuf::from("C:/Users/A B/T.dotx")));
        assert_eq!(local_path("file:///home/a/T.dotx", None), Some(PathBuf::from("/home/a/T.dotx")));
        assert_eq!(local_path("https://example.com/T.dotx", None), None);
        assert_eq!(local_path("T.dotx", Some(Path::new("/docs/Letter.docx"))), Some(PathBuf::from("/docs/T.dotx")));
        assert_eq!(local_path("file://localhost/home/a/T.dotx", None), Some(PathBuf::from("/home/a/T.dotx")));
        // A hostile document must not send us to another machine (NTLM credential leak over SMB on Windows).
        for remote in [
            "\\\\evil.example\\share\\T.dotx",
            "//evil.example/share/T.dotx",
            "\\\\?\\UNC\\evil.example\\share\\T.dotx",
            "file://evil.example/share/T.dotx",
            "file:////evil.example/share/T.dotx",
            "FILE://Evil.Example/T.dotx",
            // The NT namespace (#3698), with any separators.
            "\\??\\UNC\\evil.example\\share\\T.dotx",
            "/??/UNC/evil.example/share/T.dotx",
            "\\??/UNC\\evil.example/share/T.dotx",
            "\\??\\GLOBALROOT\\Device\\Mup\\evil.example\\share\\T.dotx",
            "\\\\.\\UNC\\evil.example\\share\\T.dotx",
        ] {
            assert_eq!(local_path(remote, Some(Path::new("/docs/Letter.docx"))), None, "{remote}");
            assert_eq!(local_path(remote, None), None, "{remote} without a folder");
        }
        // A relative reference from a document whose folder is on another machine (#3698).
        assert_eq!(local_path("T.dotx", Some(Path::new("//evil.example/share/Letter.docx"))), None);
        assert_eq!(local_path("file:T.dotx", Some(Path::new("//evil.example/share/Letter.docx"))), None);
        // A drive in the NT namespace is local.
        assert!(!is_network_path("\\??\\C:\\Templates\\T.dotx"));
        assert!(!is_network_path("\\??\\C:"));
        assert!(is_network_path("\\??\\C:evil"));
        // Verbatim and device paths with a drive are local; with `UNC` or anything else they aren't.
        for local in ["\\\\?\\C:\\Templates\\T.dotx", "\\\\.\\C:\\Templates\\T.dotx", "//?/C:/Templates/T.dotx", "\\\\?\\C:"] {
            assert!(!is_network_path(local), "{local}");
        }
        for remote in
            ["\\\\?\\UNC\\host\\share\\T.dotx", "//./UNC/host/share/T.dotx", "\\\\host\\share\\T.dotx", "\\\\?\\C:evil", "\\\\.\\PhysicalDrive0"]
        {
            assert!(is_network_path(remote), "{remote}");
        }
        assert_eq!(local_path("T.dotx", Some(Path::new("//?/C:/docs/Letter.docx"))), Some(PathBuf::from("//?/C:/docs/T.dotx")));
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }

    #[test]
    fn copy_to_refuses_data_open_target_and_lossy_formats() {
        let path = save("copy-to-guards", &Document::new());
        let p = path.to_string_lossy().to_string();
        let mut s = Session::new(template());
        let data = crate::cmd::insert::base64_encode(&wordcraft_docx::write(&template()).unwrap());
        let e = s.run("styles.copyTo", &json!({"path": p, "styles": ["Callout"], "data": data})).unwrap_err().to_string();
        assert!(e.contains("doesn't accept `data`"), "{e}");
        let md = path.with_extension("md");
        let e = s.run("styles.copyTo", &json!({"path": md.to_string_lossy(), "styles": ["Callout"]})).unwrap_err().to_string();
        assert!(e.contains("can't keep"), "{e}");
        s.run("file.open", &json!({"path": p})).unwrap();
        assert!(s.find_open(&path).is_some());
        let e = s.run("styles.copyTo", &json!({"path": p, "styles": ["Callout"]})).unwrap_err().to_string();
        assert!(e.contains("is open"), "{e}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn copy_to_refuses_protected_target_but_allows_protected_source() {
        let mut protected = Document::new();
        protected.settings.protection = Some("readOnly".into());
        let target = save("copy-to-protected-target", &protected);
        let mut s = Session::new(template());
        let e = s.run("styles.copyTo", &json!({"path": target.to_string_lossy(), "styles": ["Callout"]})).unwrap_err().to_string();
        assert!(e.contains("protected"), "{e}");

        let mut source = template();
        source.settings.protection = Some("readOnly".into());
        let out = save("copy-to-protected-source", &Document::new());
        let mut s = Session::new(source);
        s.run("styles.copyTo", &json!({"path": out.to_string_lossy(), "styles": ["Callout"]})).unwrap();
        assert!(crate::io::open_path(&out).unwrap().styles.get("Callout").is_some());
        let _ = std::fs::remove_dir_all(target.parent().unwrap());
        let _ = std::fs::remove_dir_all(out.parent().unwrap());
    }

    #[test]
    fn numbering_level_style_never_binds_by_a_coincident_destination_id() {
        // A numbered style's list level can link a style left outside the copy closure. If the
        // destination happens to hold an unrelated style with the same id, resolving by id alone
        // attaches the numbering to the wrong style (#10125 post-push review). Resolution must go
        // through the source style's name+kind and clear the link when no counterpart exists.
        let mut src = Document::new();
        // "Third" lives in src but is NOT a dependency of "Lead" (no based_on/next/linked).
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "Third".into(), name: "Source Heading".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        let num = Arc::make_mut(&mut src.numbering).add_list(ListKind::Numbered);
        {
            let numbering = Arc::make_mut(&mut src.numbering);
            let abs_id = numbering.nums.iter().find(|n| n.id == num).unwrap().abstract_id;
            numbering.abstracts.iter_mut().find(|a| a.id == abs_id).unwrap().levels[0].style = Some("Third".into());
        }
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "Lead".into(), name: "Lead".into(), kind: StyleKind::Paragraph,
            para: wordcraft_doc::props::ParaProps { numbering: Some(NumRef { num, level: 0 }), ..Default::default() },
            ..Default::default()
        });

        let mut dst = Document::new();
        // The destination has a same-id style with a different name: a coincident id must not win.
        Arc::make_mut(&mut dst.styles).upsert(Style {
            id: "Third".into(), name: "Target Aside".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        copy_styles(&mut dst, &src, &["Lead".to_string()]);

        let steps_num = dst.styles.get("Lead").unwrap().para.numbering.unwrap().num;
        let abs_id = dst.numbering.nums.iter().find(|n| n.id == steps_num).unwrap().abstract_id;
        let linked = dst.numbering.abstracts.iter().find(|a| a.id == abs_id).unwrap().levels[0].style.clone();
        assert_ne!(linked.as_deref(), Some("Third"), "the coincident destination id must not be used: {linked:?}");
        assert!(linked.is_none(), "a source style with no same-name/kind counterpart must clear the link: {linked:?}");

        // When the destination DOES hold a same-name+kind counterpart, resolve to it.
        let mut dst2 = Document::new();
        Arc::make_mut(&mut dst2.styles).upsert(Style {
            id: "OtherId".into(), name: "Source Heading".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        copy_styles(&mut dst2, &src, &["Lead".to_string()]);
        let steps_num = dst2.styles.get("Lead").unwrap().para.numbering.unwrap().num;
        let abs_id = dst2.numbering.nums.iter().find(|n| n.id == steps_num).unwrap().abstract_id;
        let linked = dst2.numbering.abstracts.iter().find(|a| a.id == abs_id).unwrap().levels[0].style.clone();
        assert_eq!(linked.as_deref(), Some("OtherId"), "resolve through source name+kind: {linked:?}");
    }

    #[test]
    fn numbering_level_override_style_is_remapped_like_abstract_levels() {
        // A Num's own `level_overrides` take precedence over the abstract levels. Their style
        // links must be resolved through the copied map (or source name+kind) exactly like the
        // abstract levels: a retained source id can coincidentally name an unrelated destination
        // style and mis-associate the list (#10125 post-push review).
        let mut src = Document::new();
        // "Third" lives in src but is NOT a dependency of "Lead".
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "Third".into(), name: "Source Heading".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        let num = Arc::make_mut(&mut src.numbering).add_list(ListKind::Numbered);
        {
            let numbering = Arc::make_mut(&mut src.numbering);
            let n = numbering.nums.iter_mut().find(|n| n.id == num).unwrap();
            n.level_overrides = vec![(0, wordcraft_doc::numbering::Level {
                style: Some("Third".into()), ..Default::default()
            })];
        }
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "Lead".into(), name: "Lead".into(), kind: StyleKind::Paragraph,
            para: wordcraft_doc::props::ParaProps { numbering: Some(NumRef { num, level: 0 }), ..Default::default() },
            ..Default::default()
        });

        // Destination holds a same-id "Third" with a different name: a coincident id must not win.
        let mut dst = Document::new();
        Arc::make_mut(&mut dst.styles).upsert(Style {
            id: "Third".into(), name: "Target Aside".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        copy_styles(&mut dst, &src, &["Lead".to_string()]);
        let steps_num = dst.styles.get("Lead").unwrap().para.numbering.unwrap().num;
        let override_style = dst.numbering.nums.iter().find(|n| n.id == steps_num).unwrap()
            .level_overrides.iter().find(|(l, _)| *l == 0).unwrap().1.style.clone();
        assert_eq!(override_style, None, "a coincident destination id must not bind the override: {override_style:?}");

        // When the destination DOES hold a same-name+kind counterpart, resolve to it.
        let mut dst2 = Document::new();
        Arc::make_mut(&mut dst2.styles).upsert(Style {
            id: "OtherId".into(), name: "Source Heading".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        copy_styles(&mut dst2, &src, &["Lead".to_string()]);
        let steps_num = dst2.styles.get("Lead").unwrap().para.numbering.unwrap().num;
        let override_style = dst2.numbering.nums.iter().find(|n| n.id == steps_num).unwrap()
            .level_overrides.iter().find(|(l, _)| *l == 0).unwrap().1.style.clone();
        assert_eq!(override_style.as_deref(), Some("OtherId"), "override must resolve through source name+kind: {override_style:?}");
    }

    #[test]
    fn import_num_keeps_restart_after_section_break() {
        let mut src = template();
        let num = src.styles.get("Steps").unwrap().para.numbering.unwrap().num;
        let abs = src.numbering.nums.iter().find(|n| n.id == num).unwrap().abstract_id;
        Arc::make_mut(&mut src.numbering).abstracts.iter_mut().find(|a| a.id == abs).unwrap().restart_after_section_break = true;
        let mut doc = Document::new();
        let ids = vec![src.styles.find("Steps").unwrap().id.clone()];
        copy_styles(&mut doc, &src, &ids);
        assert!(doc.numbering.abstracts.iter().any(|a| a.restart_after_section_break));
    }

    #[test]
    fn numbered_style_import_survives_a_destination_list_at_u32_max() {
        // A destination may hold a list with id u32::MAX (the pinned DOCX reader accepts it).
        // Allocating max+1 overflows and used to drop the copied style's numbering while still
        // reporting it under added (#10125 full review). The list must be copied under a free id.
        let src = template();
        let mut doc = Document::new();
        {
            let n = Arc::make_mut(&mut doc.numbering);
            n.abstracts.push(AbstractNum { id: u32::MAX, ..Default::default() });
            n.nums.push(Num { id: u32::MAX, abstract_id: u32::MAX, ..Default::default() });
        }
        let ids = vec![src.styles.find("Steps").unwrap().id.clone()];
        let report = copy_styles(&mut doc, &src, &ids);
        let copied = doc.styles.get("Steps").unwrap().para.numbering.unwrap();
        assert_ne!(copied.num, 0, "numbering must survive: {report}");
        assert!(doc.numbering.nums.iter().any(|n| n.id == copied.num && n.id != u32::MAX),
            "copied list must use a free id, not overwrite the high one");
        assert!(doc.numbering.abstracts.iter().any(|a| a.id != u32::MAX), "abstract copied under a free id");
    }

    #[test]
    fn numbered_style_reached_through_next_also_survives_u32_max() {
        // The same free-id handling must apply to a numbered style pulled in only through `next`,
        // not just the directly selected one (#10125 full review).
        let mut src = Document::new();
        let num = Arc::make_mut(&mut src.numbering).add_list(ListKind::Numbered);
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "Head".into(), name: "Head".into(), kind: StyleKind::Paragraph,
            next: Some("TailNum".into()), ..Default::default()
        });
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "TailNum".into(), name: "Tail".into(), kind: StyleKind::Paragraph,
            para: wordcraft_doc::props::ParaProps { numbering: Some(NumRef { num, level: 0 }), ..Default::default() },
            ..Default::default()
        });
        let mut doc = Document::new();
        {
            let n = Arc::make_mut(&mut doc.numbering);
            n.abstracts.push(AbstractNum { id: u32::MAX, ..Default::default() });
            n.nums.push(Num { id: u32::MAX, abstract_id: u32::MAX, ..Default::default() });
        }
        copy_styles(&mut doc, &src, &["Head".to_string()]);
        let tail = doc.styles.get("TailNum").unwrap().para.numbering.unwrap();
        assert_ne!(tail.num, 0, "next-reached numbered style must keep its numbering");
        assert!(doc.numbering.nums.iter().any(|n| n.id == tail.num && n.id != u32::MAX));
    }

    #[test]
    fn free_id_allocation_skips_high_ids_and_never_returns_zero_num() {
        // The import relies on free_id when max+1 overflows: abstracts [0, u32::MAX] and nums
        // [1, u32::MAX] must yield unused ids, and concrete num ids must stay >= 1 (0 means no
        // list). Guards the exact inputs questioned in the local review (#10125).
        assert_eq!(wordcraft_doc::free_id(Some(u32::MAX), [0u32, u32::MAX].into_iter(), 0), Some(1));
        assert_eq!(wordcraft_doc::free_id(Some(u32::MAX), [1u32, u32::MAX].into_iter(), 1), Some(2));
        // free_id sorts internally, so the [u32::MAX, fresh] order left by a first import is safe.
        assert_eq!(wordcraft_doc::free_id(Some(u32::MAX), [u32::MAX, 0u32].into_iter(), 0), Some(1));
        assert_eq!(wordcraft_doc::free_id(Some(u32::MAX), [u32::MAX, 1u32].into_iter(), 1), Some(2));
    }

    #[test]
    fn two_numbered_styles_into_a_high_id_destination_get_distinct_lists() {
        // The second import sees ids left unsorted by the first ([u32::MAX, fresh]); both styles
        // must keep distinct, non-zero numbering (#10125 local review question).
        let mut src = Document::new();
        for (id, name) in [("First", "First"), ("Second", "Second")] {
            let num = Arc::make_mut(&mut src.numbering).add_list(ListKind::Numbered);
            Arc::make_mut(&mut src.styles).upsert(Style {
                id: id.into(), name: name.into(), kind: StyleKind::Paragraph,
                para: wordcraft_doc::props::ParaProps { numbering: Some(NumRef { num, level: 0 }), ..Default::default() },
                ..Default::default()
            });
        }
        let mut doc = Document::new();
        {
            let n = Arc::make_mut(&mut doc.numbering);
            n.abstracts.push(AbstractNum { id: u32::MAX, ..Default::default() });
            n.nums.push(Num { id: u32::MAX, abstract_id: u32::MAX, ..Default::default() });
        }
        copy_styles(&mut doc, &src, &["First".to_string(), "Second".to_string()]);
        let a = doc.styles.get("First").unwrap().para.numbering.unwrap().num;
        let b = doc.styles.get("Second").unwrap().para.numbering.unwrap().num;
        assert_ne!(a, 0); assert_ne!(b, 0);
        assert_ne!(a, b, "two styles must not share one list id");
        assert!(a != u32::MAX && b != u32::MAX);
    }

    #[test]
    fn based_on_does_not_reuse_a_different_kind() {
        let mut src = Document::new();
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "BaseP".into(),
            name: "Base".into(),
            kind: StyleKind::Paragraph,
            ..Default::default()
        });
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "P".into(),
            name: "P".into(),
            kind: StyleKind::Paragraph,
            based_on: Some("BaseP".into()),
            ..Default::default()
        });
        let mut doc = Document::new();
        Arc::make_mut(&mut doc.styles).upsert(Style {
            id: "BaseC".into(),
            name: "Base".into(),
            kind: StyleKind::Character,
            ..Default::default()
        });
        let report = copy_styles(&mut doc, &src, &["P".into()]);
        assert!(report["skipped"].as_array().unwrap().iter().any(|n| n == "Base"), "{report}");
        assert_eq!(doc.styles.get("P").unwrap().based_on.as_deref(), None);
    }

    #[test]
    fn next_style_missing_in_target_is_copied() {
        let mut src = Document::new();
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "Tail".into(),
            name: "Tail".into(),
            kind: StyleKind::Paragraph,
            ..Default::default()
        });
        Arc::make_mut(&mut src.styles).upsert(Style {
            id: "Lead".into(),
            name: "Lead".into(),
            kind: StyleKind::Paragraph,
            next: Some("Tail".into()),
            ..Default::default()
        });
        let mut doc = Document::new();
        copy_styles(&mut doc, &src, &["Lead".into()]);
        let tail = doc.styles.find("Tail").expect("the missing next style came along").id.clone();
        assert_eq!(doc.styles.get("Lead").unwrap().next.as_deref(), Some(tail.as_str()));
    }
}
