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
    check_from_automation(path)?;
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
pub fn style_list(doc: &Document) -> Value {
    let mut list: Vec<&Style> = doc.styles.styles.iter().collect();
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

fn copy_from(s: &mut Session, v: &Value) -> CmdResult {
    let path = p::req_str(v, "path")?;
    let names: Vec<&str> = match v.get("styles") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).take(MAX_COPY).collect(),
        Some(Value::String(one)) => vec![one.as_str()],
        _ => return Err(CmdError::Params("`styles` (list of style names) is required".into())),
    };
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

/// Refuse `path` as the template a document is attached to when automation gives it
/// ([`crate::automation`]) and it isn't a file on this computer: a network or device path in any
/// spelling [`local_path`] and [`is_network_path`] know (`\\host\share`, `//host`, `\\?\UNC\…`,
/// `\??\UNC\…`, `file://host/…`), or a URL. The path is written into the saved file as an external
/// relationship, and Word fetches the attached template when it opens the document: from
/// another machine, the recipient's computer connects there and can send it their NTLM
/// credentials (#6101). The person at the keyboard may still attach one, as in Word.
///
/// A path holding a character a file can't carry is refused too, as written or percent-encoded:
/// the writer drops such a character, so `\0\\host\share` would be saved as `\\host\share`.
pub(crate) fn check_from_automation(path: &str) -> Result<(), CmdError> {
    let path = path.trim();
    if crate::automation::active() && !local_for_automation(path) {
        return Err(CmdError::Failed(format!(
            "automation path rejected: the attached template must be a file on this computer, not a network or device path or a URL: {path}"
        )));
    }
    Ok(())
}

/// Refuse a document whose bytes automation gave (`file.open` with `data`) when it is attached to
/// a template that isn't a file on this computer, by the rules of [`check_from_automation`]:
/// saving it would write that reference for Word to fetch, as attaching one would (#6101). A
/// document opened from a file by its path keeps its template, as in Word: the person has that
/// file, and documents attached to a template on a share are common.
pub(crate) fn check_opened_from_automation(doc: &Document) -> Result<(), CmdError> {
    match doc.settings.attached_template.as_deref().map(str::trim) {
        Some(t) if crate::automation::active() && !local_for_automation(t) => Err(CmdError::Failed(format!(
            "automation path rejected: the document given in `data` is attached to a template that isn't a file on this computer: {t}"
        ))),
        _ => Ok(()),
    }
}

/// Each open document's template before a command automation runs, for
/// [`after_run_from_automation`]; nothing when the command isn't automation's.
pub(crate) fn before_run_from_automation(s: &Session) -> Option<Vec<(u64, Option<String>)>> {
    crate::automation::active().then(|| s.attached_templates())
}

/// The check [`Session::run`](crate::Session::run) makes after every command automation runs,
/// whichever command it is (#6101 review): no open document may be left attached to a template
/// that isn't a file on this computer, by the rules of [`check_from_automation`], unless an open
/// document was attached to that template before the command, or the command read a file by its
/// path that is (a document opened by its path keeps its template, as in Word). `before` is from
/// [`before_run_from_automation`].
///
/// Undo, Redo and restoring a saved version only bring back what a document held before, which
/// this check let through when it got there, so they aren't held to it.
///
/// On refusal the documents that were open get their templates back and the command's `result`
/// becomes the refusal; the caller rolls back the rest of the command, and the documents it
/// opened close.
pub(crate) fn after_run_from_automation(s: &mut Session, id: &str, before: Option<Vec<(u64, Option<String>)>>, result: CmdResult) -> CmdResult {
    match before {
        Some(before) => match check_run_from_automation(s, id, &before) {
            Err(e) if result.is_ok() => Err(e),
            _ => result,
        },
        None => result,
    }
}

fn check_run_from_automation(s: &mut Session, id: &str, before: &[(u64, Option<String>)]) -> Result<(), CmdError> {
    if matches!(id, "edit.undo" | "edit.undoTo" | "edit.redo" | "file.versions") {
        return Ok(());
    }
    let allowed = |t: &str| local_for_automation(t.trim()) || before.iter().any(|(_, b)| b.as_deref() == Some(t)) || crate::automation::from_file(t);
    let added: Vec<(u64, String)> = s.attached_templates().into_iter().filter_map(|(doc, t)| t.filter(|t| !allowed(t)).map(|t| (doc, t))).collect();
    let Some((_, template)) = added.first() else { return Ok(()) };
    let e = CmdError::Failed(format!(
        "automation path rejected: {id} would attach a document to a template that isn't a file on this computer: {}",
        template.trim()
    ));
    for (doc, _) in &added {
        if let Some((_, had)) = before.iter().find(|(d, _)| d == doc) {
            s.put_back_attached_template(*doc, had.clone());
        }
    }
    Err(e)
}

/// Whether automation may make `path` (trimmed) a document's attached template: a file on this
/// computer both as written and percent-decoded, with no character the writer drops. The saved
/// relationship target is a URI, so a reader may decode `%5C%5Chost%5Cshare` (no `file:` scheme)
/// to `\\host\share`.
fn local_for_automation(path: &str) -> bool {
    let local = |t: &str| !has_url_scheme(t) && local_path(t, None).is_some();
    let decoded = percent_decode(path);
    !has_dropped_char(path) && local(path) && (decoded == path || local(decoded.trim()))
}

/// Whether `t` holds a control character or one of the two noncharacters XML leaves out
/// (U+FFFE, U+FFFF), as written or, in a `file:` URL, percent-encoded. The file writers drop
/// these noncharacters and every control but tab, line feed, carriage return and the C1 range;
/// those few are kept, but no template path has one either. What is checked must be what is
/// saved.
fn has_dropped_char(t: &str) -> bool {
    let dropped = |c: char| c.is_control() || matches!(c, '\u{FFFE}' | '\u{FFFF}');
    let file_url = t.get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"));
    t.chars().any(dropped) || (file_url && percent_decode(t).chars().any(dropped))
}

/// Whether `t` starts with a URL scheme other than `file:` (`https:`, also `http:\\host\…`
/// without the slashes [`local_path`] looks for). One letter before the colon is a drive.
fn has_url_scheme(t: &str) -> bool {
    let Some((scheme, _)) = t.split_once(':') else { return false };
    scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && !scheme.eq_ignore_ascii_case("file")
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

/// Copy styles `ids` of `src` into `doc`, Organizer-style: a style replaces the document's style
/// of the same name (and kind), or is added (under its own id when that is free). The styles they
/// are based on that the document lacks, and their linked halves, come too; `based on`, `next`
/// and `linked` are mapped to the document's ids, and lists a style numbers with are copied.
/// Returns `{"added": [name], "replaced": [name], "skipped": [name]}`.
pub fn copy_styles(doc: &mut Document, src: &Document, ids: &[String]) -> Value {
    let sheet = &src.styles;
    let same_name = |doc: &Document, st: &Style| doc.styles.styles.iter().find(|d| d.name.eq_ignore_ascii_case(&st.name)).map(|d| d.id.clone());
    // What to copy: the asked-for styles, their linked halves, and missing bases.
    let mut want: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<String> = ids.iter().rev().cloned().collect();
    while let Some(id) = queue.pop() {
        if want.len() >= MAX_COPY {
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
            && same_name(doc, base).is_none()
        {
            queue.push(b.to_string());
        }
    }
    // Ids in the document, in `src` order.
    let mut map: HashMap<String, String> = HashMap::new();
    let mut order: Vec<(String, String)> = Vec::new();
    let (mut added, mut replaced, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    let want: HashSet<String> = want.into_iter().collect();
    for st in sheet.styles.iter().filter(|st| want.contains(&st.id)) {
        let target = match same_name(doc, st) {
            Some(existing) => {
                if doc.styles.get(&existing).is_some_and(|d| d.kind != st.kind) {
                    skipped.push(st.name.clone());
                    continue;
                }
                replaced.push(st.name.clone());
                existing
            }
            None => {
                added.push(st.name.clone());
                if doc.styles.get(&st.id).is_none() { st.id.clone() } else { doc.styles.new_id(&st.name) }
            }
        };
        let builtin = doc.styles.get(&target).is_some_and(|d| d.builtin) || st.builtin;
        Arc::make_mut(&mut doc.styles).upsert(Style { id: target.clone(), builtin, ..st.clone() });
        map.insert(st.id.clone(), target.clone());
        order.push((st.id.clone(), target));
    }
    // References to `src` ids → the document's ids (copied styles, or same-named ones).
    let resolve = |doc: &Document, map: &HashMap<String, String>, r: &str| -> Option<String> {
        map.get(r).cloned().or_else(|| sheet.get(r).and_then(|st| same_name(doc, st)))
    };
    let mut nums: HashMap<u32, u32> = HashMap::new();
    for (src_id, target) in order {
        let Some(st) = sheet.get(&src_id) else { continue };
        let based_on = st.based_on.as_deref().and_then(|r| resolve(doc, &map, r)).filter(|b| *b != target);
        let next = st.next.as_deref().and_then(|r| resolve(doc, &map, r));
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
        }
    }
    json!({"added": added, "replaced": replaced, "skipped": skipped})
}

/// Copy list `num` of `src` (and its abstract list) into `doc` under new ids; memoised in `done`.
fn import_num(doc: &mut Document, src: &Document, num: u32, map: &HashMap<String, String>, done: &mut HashMap<u32, u32>) -> Option<u32> {
    if let Some(n) = done.get(&num) {
        return Some(*n);
    }
    let n = src.numbering.nums.iter().find(|n| n.id == num)?;
    let abs = src.numbering.abstracts.iter().find(|a| a.id == n.abstract_id)?;
    let new_abs = doc.numbering.abstracts.iter().map(|a| a.id).max().map_or(Some(0), |m| m.checked_add(1))?;
    let new_num = doc.numbering.nums.iter().map(|n| n.id).max().map_or(Some(1), |m| m.checked_add(1))?;
    let mut levels = abs.levels.clone();
    for l in &mut levels {
        l.style = l.style.as_deref().and_then(|s| map.get(s).cloned().or_else(|| doc.styles.get(s).map(|x| x.id.clone())));
    }
    Arc::make_mut(&mut doc.numbering).abstracts.push(AbstractNum { id: new_abs, name: abs.name.clone(), levels, ..Default::default() });
    Arc::make_mut(&mut doc.numbering).nums.push(Num { id: new_num, abstract_id: new_abs, ..n.clone() });
    done.insert(num, new_num);
    Some(new_num)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::numbering::ListKind;
    use wordcraft_doc::props::{CharProps, NumRef};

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

    /// Template references to another machine, in every spelling the path checks know.
    const REMOTE: [&str; 11] = [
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
    ];

    /// What automation may not attach either (#6101): more spellings of another machine (mixed
    /// and forward slashes, lower case, percent-encoded, padded), devices, and URLs (one without
    /// the slashes).
    const NOT_LOCAL: [&str; 13] = [
        "\\/evil.example/share/T.dotx",
        "//?/UNC/evil.example/share/T.dotx",
        "\\\\?\\unc\\evil.example\\share\\T.dotx",
        "file:%5C%5Cevil.example%5Cshare%5CT.dotx",
        "  \\\\evil.example\\share\\T.dotx ",
        "\\\\.\\pipe\\T",
        "\\\\.\\PhysicalDrive0",
        "https://evil.example/T.dotx",
        "HTTP:\\\\evil.example\\T.dotx",
        "webdav+x:evil.example/T.dotx",
        // No `file:` scheme, but the saved target is a URI, which a reader may percent-decode.
        "%5C%5Cevil.example%5Cshare%5CT.dotx",
        "%2f%2Fevil.example/share/T.dotx",
        "https%3A//evil.example/T.dotx",
    ];

    /// Templates on this computer, which automation may still attach.
    const LOCAL: [&str; 10] = [
        "Report.dotx",
        "My%20Templates/Report%5FA.dotx",
        "Templates/Report.dotx",
        "C:\\Templates\\Report.dotx",
        "/home/a/Templates/Report.dotx",
        "file:///C:/Templates/Report.dotx",
        "file://localhost/home/a/Report.dotx",
        "\\\\?\\C:\\Templates\\Report.dotx",
        "//?/C:/Templates/Report.dotx",
        "\\??\\C:\\Templates\\Report.dotx",
    ];

    /// #6101: automation (MCP, the control channel, `wordcraft-cli run`) can't attach a template
    /// that isn't on this computer, with `tools.attachTemplate` or `file.newFromTemplate` (with
    /// the template's bytes or without): nothing changes, nothing is read, and the saved file
    /// still names the template the document had.
    #[test]
    fn automation_cannot_attach_a_template_on_another_machine() {
        use crate::automation::from_automation;
        let data = crate::cmd::insert::base64_encode(&wordcraft_docx::write(&template()).unwrap());
        for remote in REMOTE.iter().chain(&NOT_LOCAL) {
            let mut s = Session::new(Document::new());
            s.run("tools.attachTemplate", &json!({"path": "Local.dotx"})).unwrap();
            let before = s.documents().len();
            for (id, params) in [
                ("tools.attachTemplate", json!({"path": remote, "linkStyles": true, "update": true, "data": data})),
                ("tools.attachTemplate", json!({"path": remote})),
                ("file.newFromTemplate", json!({"path": remote, "data": data})),
                // Refused before the path is read: not a read error.
                ("file.newFromTemplate", json!({"path": remote})),
            ] {
                let e = from_automation(|| s.run(id, &params)).unwrap_err().to_string();
                assert!(e.starts_with("automation path rejected: the attached template must be a file on this computer"), "{id} {remote}: {e}");
            }
            assert_eq!(s.documents().len(), before, "{remote}: no document from the template");
            assert_eq!(s.doc.settings.attached_template.as_deref(), Some("Local.dotx"), "{remote}");
            assert!(!s.doc.settings.link_styles, "{remote}");
            assert_ne!(s.doc.styles.get("Heading1").unwrap().chr.size, Some(31.0), "{remote}: styles not updated");
            let saved = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
            assert_eq!(saved.settings.attached_template.as_deref(), Some("Local.dotx"), "{remote}");
        }
    }

    /// #6101: automation may still attach a template on this computer, in any local spelling, and
    /// the person at the keyboard may attach one anywhere, as in Word.
    #[test]
    fn local_templates_from_automation_and_any_template_from_the_keyboard() {
        let data = crate::cmd::insert::base64_encode(&wordcraft_docx::write(&template()).unwrap());
        let cases = LOCAL.iter().map(|p| (*p, true)).chain(REMOTE.iter().chain(&NOT_LOCAL).map(|p| (*p, false)));
        for (path, automation) in cases {
            let run = |s: &mut Session, id: &str, v: Value| {
                if automation { crate::automation::from_automation(|| s.run(id, &v)) } else { s.run(id, &v) }
            };
            let mut s = Session::new(Document::new());
            run(&mut s, "tools.attachTemplate", json!({"path": path, "linkStyles": true})).unwrap();
            assert_eq!(s.doc.settings.attached_template.as_deref(), Some(path.trim()), "{path}");
            assert!(s.doc.settings.link_styles, "{path}");
            run(&mut s, "file.newFromTemplate", json!({"path": path, "data": data})).unwrap();
            assert_eq!(s.documents().len(), 2, "{path}");
            assert_eq!(s.doc.settings.attached_template.as_deref(), Some(path), "{path}");
            assert_eq!(s.doc.styles.get("Heading1").unwrap().chr.size, Some(31.0), "{path}: the template's content");
        }
    }

    /// #6101: a character a file can't carry is dropped when the document is saved, so a path
    /// that hides another machine behind one would be saved as that machine's. Automation can't
    /// attach a path holding one, as written or percent-encoded in a `file:` URL; a `%` in a
    /// plain file name is only a `%`.
    #[test]
    fn automation_cannot_hide_a_remote_template_behind_a_dropped_character() {
        use crate::automation::from_automation;
        let hidden = "\u{0}\\\\evil.example\\share\\T.dotx";
        // From the keyboard it goes in, and the saved file names the other machine.
        let mut s = Session::new(Document::new());
        s.run("tools.attachTemplate", &json!({"path": hidden})).unwrap();
        let saved = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        assert_eq!(saved.settings.attached_template.as_deref(), Some("\\\\evil.example\\share\\T.dotx"));

        let data = crate::cmd::insert::base64_encode(&wordcraft_docx::write(&template()).unwrap());
        for path in [
            hidden,
            "file:\u{0}//evil.example/share/T.dotx",
            "\\\u{1}\\evil.example\\share\\T.dotx",
            "/\u{FFFE}/evil.example/share/T.dotx",
            "\u{FFFF}file://evil.example/share/T.dotx",
            "file:%00//evil.example/share/T.dotx",
            "FILE:%0a//evil.example/share/T.dotx",
            "ht\ttps://evil.example/T.dotx",
            "Templates\u{7f}\\Report.dotx",
        ] {
            let mut s = Session::new(Document::new());
            for (id, params) in [
                ("tools.attachTemplate", json!({"path": path})),
                ("file.newFromTemplate", json!({"path": path, "data": data})),
                ("file.newFromTemplate", json!({"path": path})),
            ] {
                let e = from_automation(|| s.run(id, &params)).unwrap_err().to_string();
                assert!(e.starts_with("automation path rejected: the attached template must be a file on this computer"), "{id} {path:?}: {e}");
            }
            assert_eq!((s.documents().len(), s.doc.settings.attached_template.as_deref()), (1, None), "{path:?}");
        }
        // Not a URL: the name has a `%` in it, and the file is on this computer.
        let mut s = Session::new(Document::new());
        from_automation(|| s.run("tools.attachTemplate", &json!({"path": "C:\\Templates\\100%09 done.dotx"}))).unwrap();
        assert_eq!(s.doc.settings.attached_template.as_deref(), Some("C:\\Templates\\100%09 done.dotx"));
    }

    /// A document attached to `template`, as the bytes of a `.json` and of a `.docx` file
    /// (base64), each with the name `file.open` reads it under.
    fn attached_bytes(template: &str) -> [(&'static str, String); 2] {
        let mut d = Document::new();
        d.settings.attached_template = Some(template.into());
        let encode = |name: &str| crate::cmd::insert::base64_encode(&crate::io::save_bytes(name, &d).unwrap());
        [("x.json", encode("x.json")), ("x.docx", encode("x.docx"))]
    }

    /// #6101 review: automation that gives a document's bytes (`file.open` with `data`) can't
    /// bring in a template on another machine, so it can't attach one in two calls (open, then
    /// save). Nothing opens and nothing changes. The same bytes from the person go in, a local
    /// template from automation goes in, and a file automation opens by its path keeps its
    /// template, as in Word.
    #[test]
    fn automation_cannot_open_bytes_attached_to_a_template_on_another_machine() {
        use crate::automation::from_automation;
        // The review's own steps: `Document` and `Settings` take any subset of their fields.
        let review = crate::cmd::insert::base64_encode(br#"{"settings":{"attachedTemplate":"\\\\evil.example\\share\\t.dotm"}}"#);
        let mut s = Session::new(Document::new());
        let e = from_automation(|| s.run("file.open", &json!({"path": "x.json", "data": review}))).unwrap_err().to_string();
        assert!(e.starts_with("automation path rejected: the document given in `data` is attached to a template"), "{e}");
        assert_eq!((s.documents().len(), s.doc.settings.attached_template.as_deref()), (1, None));
        s.run("file.open", &json!({"path": "x.json", "data": review})).unwrap();
        assert_eq!(s.doc.settings.attached_template.as_deref(), Some("\\\\evil.example\\share\\t.dotm"), "from the person it goes in");

        for remote in REMOTE.iter().chain(&NOT_LOCAL) {
            for (name, data) in attached_bytes(remote) {
                let mut s = Session::new(Document::new());
                let params = json!({"path": name, "data": data});
                let e = from_automation(|| s.run("file.open", &params)).unwrap_err().to_string();
                assert!(e.starts_with("automation path rejected"), "{name} {remote}: {e}");
                assert_eq!((s.documents().len(), s.doc.settings.attached_template.as_deref()), (1, None), "{name} {remote}");
                s.run("file.open", &params).unwrap();
                assert_eq!(s.doc.settings.attached_template.as_deref().map(str::trim), Some(remote.trim()), "{name} {remote}: from the person");
            }
        }
        for local in LOCAL {
            for (name, data) in attached_bytes(local) {
                let mut s = Session::new(Document::new());
                from_automation(|| s.run("file.open", &json!({"path": name, "data": data}))).unwrap();
                assert_eq!(s.doc.settings.attached_template.as_deref(), Some(local), "{name} {local}");
            }
        }
        // By its path: the file is the person's, and its template stays (#6101's "Not done").
        let mut d = Document::new();
        d.settings.attached_template = Some(REMOTE[0].into());
        let path = save("open-by-path", &d).with_file_name("Letter.docx");
        crate::io::save_path(&path, &d).unwrap();
        let mut s = Session::new(Document::new());
        from_automation(|| s.run("file.open", &json!({"path": path.to_string_lossy()}))).unwrap();
        assert_eq!(s.doc.settings.attached_template.as_deref(), Some(REMOTE[0]));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// #6101 review: no command, run by automation with a template on another machine in its
    /// params or in the bytes of a document it is given, leaves an open document attached to
    /// one. Every command in the registry is run, so one added later is held to it too. Files
    /// are confined to a scratch folder, as `hostile_file_params_never_panic` does.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn no_command_from_automation_attaches_a_template_on_another_machine() {
        let dir = std::env::temp_dir().join(format!("wordcraft-templates-registry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let roots = crate::file_access::AutomationRoots::new(Some(&dir), Some(&dir)).unwrap();
        let at = |name: &str| dir.join(name).to_string_lossy().into_owned();
        // A share is only ever in a document's bytes: as a value a command may take for a path,
        // the roots' check would look it up on the network. The spellings used as values name
        // no machine to a file system.
        let mut params = vec![];
        for (in_bytes, value) in
            [(REMOTE[0], "%5C%5Cevil.example%5Cshare%5CT.dotx"), ("file://evil.example/share/T.dotx", "https://evil.example/T.dotx")]
        {
            for (name, data) in attached_bytes(in_bytes) {
                params.push(json!({"path": at(name), "data": data}));
                params.push(json!({"path": value, "data": data, "template": value, "name": value, "value": value, "update": true}));
            }
        }
        let reg = crate::cmd::registry();
        for spec in reg.all() {
            for v in &params {
                let mut s = Session::new(Document::new());
                let _ = crate::automation::from_automation(|| crate::file_access::confine(roots.as_ref(), || s.run(spec.id, v)));
                for id in s.documents().iter().map(|d| d.id).collect::<Vec<_>>() {
                    s.activate(id).unwrap();
                    let t = s.doc.settings.attached_template.clone();
                    assert!(t.as_deref().is_none_or(local_for_automation), "{} with {v}: attached to {t:?}", spec.id);
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #6101 review: what `Session::run` checks after every command from automation holds a
    /// command with no check of its own, such as one added later. It can't attach the open
    /// document, mutating or not, nor a document it opens, to a template on another machine:
    /// it fails and nothing changes. A template an open document already has, and the template of
    /// a file read by its path, may stay; Undo brings a file's template back.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_command_without_a_check_of_its_own_cannot_attach_a_template_on_another_machine() {
        use crate::automation::from_automation;
        fn attach(s: &mut Session, v: &Value) -> CmdResult {
            s.doc.settings.attached_template = p::str(v, "path").map(String::from);
            Ok(Value::Null)
        }
        fn open(s: &mut Session, v: &Value) -> CmdResult {
            let mut d = Document::new();
            d.settings.attached_template = p::str(v, "path").map(String::from);
            s.add_document(d);
            Ok(Value::Null)
        }
        fn open_file(s: &mut Session, v: &Value) -> CmdResult {
            let d = crate::io::open_path(Path::new(p::req_str(v, "file")?)).map_err(CmdError::Failed)?;
            s.add_document(d);
            Ok(Value::Null)
        }
        let mut specs = crate::cmd::registry().all().to_vec();
        specs.extend([
            CommandSpec::new("test.attach", "Attach", "", attach),
            CommandSpec::new("test.attachUnmarked", "Attach", "", attach).pure(),
            CommandSpec::new("test.open", "Open", "", open),
            CommandSpec::new("test.openFile", "Open", "", open_file),
        ]);
        let registry = Arc::new(crate::Registry::new(specs));
        let session = || {
            let mut s = Session::new(Document::new());
            s.registry = registry.clone();
            s
        };
        for remote in REMOTE.iter().chain(&NOT_LOCAL) {
            let mut s = session();
            s.run("tools.attachTemplate", &json!({"path": "Local.dotx"})).unwrap();
            for id in ["test.attach", "test.attachUnmarked", "test.open"] {
                let e = from_automation(|| s.run(id, &json!({"path": remote}))).unwrap_err().to_string();
                assert!(e.starts_with(&format!("automation path rejected: {id} would attach a document to a template")), "{id} {remote}: {e}");
                assert_eq!((s.documents().len(), s.doc.settings.attached_template.as_deref()), (1, Some("Local.dotx")), "{id} {remote}");
            }
            // From the person it goes in; then an open document has it, and automation may too.
            s.run("test.attach", &json!({"path": remote})).unwrap();
            from_automation(|| s.run("test.open", &json!({"path": remote}))).unwrap();
            assert_eq!(s.doc.settings.attached_template.as_deref(), Some(*remote));
        }
        for local in LOCAL {
            let mut s = session();
            from_automation(|| s.run("test.attach", &json!({"path": local}))).unwrap();
            from_automation(|| s.run("test.open", &json!({"path": local}))).unwrap();
            assert_eq!((s.documents().len(), s.doc.settings.attached_template.as_deref()), (2, Some(local)));
        }
        // A file read by its path keeps its template, and Undo brings it back.
        let mut d = Document::new();
        d.settings.attached_template = Some(REMOTE[0].into());
        let path = save("unchecked-command", &d);
        let mut s = session();
        from_automation(|| s.run("test.openFile", &json!({"file": path.to_string_lossy()}))).unwrap();
        assert_eq!(s.doc.settings.attached_template.as_deref(), Some(REMOTE[0]));
        from_automation(|| s.run("tools.attachTemplate", &json!({"path": "Local.dotx"}))).unwrap();
        from_automation(|| s.run("edit.undo", &json!({}))).unwrap();
        assert_eq!(s.doc.settings.attached_template.as_deref(), Some(REMOTE[0]));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn template_references_become_local_paths() {
        assert_eq!(local_path("file:///C:/Users/A%20B/T.dotx", None), Some(PathBuf::from("C:/Users/A B/T.dotx")));
        assert_eq!(local_path("file:///home/a/T.dotx", None), Some(PathBuf::from("/home/a/T.dotx")));
        assert_eq!(local_path("https://example.com/T.dotx", None), None);
        assert_eq!(local_path("T.dotx", Some(Path::new("/docs/Letter.docx"))), Some(PathBuf::from("/docs/T.dotx")));
        assert_eq!(local_path("file://localhost/home/a/T.dotx", None), Some(PathBuf::from("/home/a/T.dotx")));
        // A hostile document must not send us to another machine (NTLM credential leak over SMB on Windows).
        for remote in REMOTE {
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
}
