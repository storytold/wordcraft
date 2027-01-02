//! File tab (Backstage): new, open, save, export, print, properties; document inspection.

use serde_json::{Value, json};
use wordcraft_doc::{Block, Document, StoryRef};

use super::{pos_json, sel_result};
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

/// Longest user name kept, in characters; longer names are cut, not refused.
/// `format` of the save commands for an `.xml` file: Word 2003 XML Document (WordprocessingML 2003).
pub const FORMAT_WORD_2003: &str = "wordml2003";
/// `format` for an `.xml` file as a Word XML Document (Flat OPC), the default.
pub const FORMAT_FLAT_OPC: &str = "flatopc";

pub const MAX_AUTHOR_CHARS: usize = 255;

/// The user name as it is stored: trimmed, stripped of control characters (they can't go into
/// the saved XML) and cut to [`MAX_AUTHOR_CHARS`]; a blank name is refused so revisions always
/// carry an author.
pub fn normalize_author(name: &str) -> Result<String, CmdError> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).take(MAX_AUTHOR_CHARS).collect();
    let name = name.trim();
    if name.is_empty() {
        return Err(CmdError::Params("`name` must not be blank".into()));
    }
    Ok(name.to_string())
}

/// Sets the user name that new tracked changes and comments are recorded under. The name is
/// normalised by [`normalize_author`].
/// A protected document refuses it: the name is the identity its exceptions are checked against.
pub(crate) fn set_author(s: &mut Session, v: &Value) -> CmdResult {
    super::protect::check_user_name(s)?;
    s.author = normalize_author(p::req_str(v, "name")?)?;
    let mut r = sel_result(s)?;
    if let Some(o) = r.as_object_mut() {
        o.insert("name".into(), json!(s.author));
    }
    Ok(r)
}

/// Rename the current file in its directory, or name a document before its first save.
fn rename(s: &mut Session, v: &Value) -> CmdResult {
    let name = p::req_str(v, "name")?.trim();
    if name.is_empty()
        || name.chars().count() > 200
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        || matches!(name, "." | "..")
    {
        return Err(CmdError::Params("Enter a valid document name (up to 200 characters, without path separators).".into()));
    }
    if let Some(path) = &s.path {
        let mut destination = path.with_file_name(name);
        // The field edits the stem; retain the original format, including macro/template files.
        // A name that already ends in that extension is taken as the whole file name, since a
        // script or an agent passes one ("renamed.docx" became "renamed.docx.docx", #2983). The
        // extension alone (".docx") is a stem, not a file name, so it still gets one.
        if let Some(ext) = path.extension() {
            let ext = ext.to_string_lossy();
            // Split at the name's own last dot rather than counting bytes back from its end: a
            // name whose characters are more than one byte each ("résumé.docm") would be cut
            // inside one of them, and slicing there panics (#3128 review).
            let given = name.rsplit_once('.').is_some_and(|(stem, suffix)| !stem.is_empty() && suffix.eq_ignore_ascii_case(ext.as_ref()));
            destination.set_file_name(if given { name.to_string() } else { format!("{name}.{ext}") });
        }
        if destination != *path {
            #[cfg(not(target_arch = "wasm32"))]
            {
                crate::io::rename_file(path, &destination).map_err(CmdError::Failed)?;
            }
            // Renamed, the file is the same one, with the same size and modified time: the stamp
            // taken when it was read or saved still says whether another program changed it.
            s.path = Some(destination);
            s.relayout();
        }
    } else {
        s.file_name = Some(name.to_string());
        s.relayout();
    }
    Ok(json!({"name": name, "path": s.path}))
}

/// Builds the file and document command table: rename, new, open, save, save as and encryption,
/// PDF/PNG/print output and print settings, close, properties and info, author and privacy
/// settings, and document inspection and text access. Recovery, compatibility, sharing, autosave,
/// `file.newFromTemplate` and `file.saveTemplate` are registered in [`super::tools::specs`].
pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("file.rename", "Rename Document", "File › Info", rename).params(r#"{"name": string (document name; its extension is kept, so the name may be given with or without it)}"#).pure(),
        CommandSpec::new("file.new", "New", "File", new).key("Mod+N").params(r#"{"template"?: "blank|sample|letter|resume|report"}"#).pure(),
        CommandSpec::new("file.open", "Open", "File", open)
            .key("Mod+O / Mod+F12 / Mod+Alt+F2")
            .params(r#"{"path": string, "data"?: base64 (the file's bytes; `path` then only names it), "password"?: string (for a password-protected Word or OpenDocument text file)}"#)
            .pure(),
        CommandSpec::new("file.save", "Save", "File", save)
            .key("Mod+S / Shift+F12 / Alt+Shift+F2")
            .params(r#"{"path"?: string (required with `copy`), "password"?: string (encrypt this and later saves with it, as file.encrypt does), "markup"?: bool (Print Markup for a PDF, PNG, HTML, Markdown or text copy: comments shown; default file.printMarkup), "format"?: "wordml2003" (an .xml file as a Word 2003 XML Document) | "flatopc" (as a Word XML Document, the default; saving over a Word 2003 XML file keeps that format), "strict"?: bool (a .pdf or .png only: refuse, writing nothing, if a character can't be drawn or a picture is missing; see file.strictReport), "metricFontNotices"?: bool (for a native PDF save, include the output's [core family, drawn family] pairs in the result), "copy"?: bool (write a copy at `path`, as File › Export does: the document keeps its own file, unsaved changes and save stamps; not with `password`), "flattenRadioControls"?: bool (a Word package copy only: a document with radio groups, which Word and RTF files cannot keep editable, is refused unless this and `copy` are both set; the copy then holds locked labels. An .xml or .rtf file is always refused), "ifUnchanged"?: bool (AutoSave: refuse, writing nothing, if the document's own file was changed or removed by another program since it was opened or saved here)}"#)
            .pure(),
        CommandSpec::new("file.saveAs", "Save As", "File", save_as).key(super::mac_or("F12 / Mod+Shift+S", "F12 / Alt+F2")).params(r#"{"path": string, "password"?: string, "markup"?: bool, "format"?: string (as file.save), "strict"?: bool (as file.save), "copy"?: bool (as file.save), "flattenRadioControls"?: bool (as file.save: needed with `copy` to save radio groups to a Word package as locked labels)}"#).pure(),
        // Pure: the password must not land in Repeat or a recorded macro, and it isn't an edit
        // to undo; it marks the document as changed itself.
        CommandSpec::new("file.encrypt", "Encrypt with Password", "File › Info › Protect Document", encrypt)
            .params(r#"{"password": string (Word packages and OpenDocument text files (.odt, .ott) are saved encrypted with it; a save in another format is refused, a `copy` is not) | null or "" (saved unencrypted)}"#)
            .pure(),
        CommandSpec::new("file.exportPdf", "Export PDF", "File › Export", |s, v| {
            // No path (the command search, say): the app asks where to save, as File › Export
            // does, instead of failing on the required parameter (#2313).
            let Some(path) = p::str(v, "path") else {
                s.push_ui_request(json!({"open": "exportPdf"}));
                return Ok(json!({"exported": false}));
            };
            let path = if path.to_ascii_lowercase().ends_with(".pdf") { path.to_string() } else { format!("{path}.pdf") };
            let opts = export_options(s, v);
            crate::io::save_path_with(std::path::Path::new(&path), &s.doc, None, &opts).map_err(CmdError::Failed)?;
            Ok(json!({"path": path, "markup": opts.markup}))
        })
        .params(r#"{"path": string, "markup"?: bool (Print Markup: tracked changes marked up and each page scaled down beside the comments in balloons; default file.printMarkup), "strict"?: bool (refuse, writing nothing, if a character can't be drawn or a picture is missing; see file.strictReport)}"#)
        .pure(),
        CommandSpec::new("file.exportPng", "Export Page as PNG", "File › Export", export_png)
            .params(r#"{"path": string, "page"?: n (1-based), "scale"?: px per pt, "markup"?: bool (the page with its comments in balloons beside it; default file.printMarkup), "strict"?: bool (refuse, writing nothing, if a character on the page can't be drawn or a picture is missing; see file.strictReport)}"#)
            .pure(),
        CommandSpec::new("file.strictReport", "Strict Export Report", "File › Export", strict_report)
            .params(r#"{"markup"?: bool (as file.exportPdf), "page"?: n (1-based: check that page of the page image file.exportPng writes; omit for every page of a PDF)} → {"schema": 1, "strict": "passed" | "failed", "missing_glyphs": [{"cp": "U+2D30", "count": n}], "missing_pictures": [{"part", "source_part": the story part it is in (word/header2.xml; background, body, header, footer, text box or "" where unknown), "reason": "missing_part" | "external_target" | "link_only" | "undecodable" | "unsupported_format"}], "truncated": bool (either list was cut at 256 entries), "total_missing_glyphs": n (distinct, past the cap too), "total_missing_pictures": n (past the cap too), "glyphs_truncated": bool, "pictures_truncated": bool}"#)
            .pure(),
        // A print setting, like Word's: not part of the document, so no undo step.
        CommandSpec::new("file.printMarkup", "Print Markup", "File › Print", |s, v| {
            s.prefs.print_markup = p::bool(v, "value").unwrap_or(!s.prefs.print_markup);
            Ok(json!({"value": s.prefs.print_markup}))
        })
        .params(r#"{"value"?: bool (omit to toggle)} — PDFs, prints and copies show comments (balloons beside each page; a list at the end of HTML, Markdown and text) and tracked changes"#)
        .pure(),
        CommandSpec::new("file.printPdf", "Print to PDF", "File › Print", crate::print::print_pdf_to_file)
            .params(
                r#"{"path": string, "pagesPerSheet"?: 1 | 2 | 4 | 6 | 9 | 16 | "booklet" | "bookletReverse", "range"?: "all" | "current" | "selection" (the pages the selection touches) | "custom", "pages"?: "1-3,5" (implies custom), "parity"?: "all" | "odd" | "even", "copies"?: 1-999, "collate"?: bool (default true), "paper"?: "none" | Layout › Size name | [width,height] in points (scale every page to this paper, centred; the document keeps its size), "compress"?: bool (default true: compress the PDF's content streams; false writes the same pages uncompressed, which is larger)"#,
            )
            .pure(),
        CommandSpec::new("file.print", "Print", "File", |s, _| {
            s.push_ui_request(json!({"open": "print"}));
            sel_result(s)
        })
        .key("Mod+P / Mod+Shift+F12 / Mod+F2 / Mod+Alt+I")
        .pure(),
        CommandSpec::new("file.close", "Close", "File", |s, _| {
            s.push_ui_request(json!({"close": true}));
            sel_result(s)
        })
        .key("Mod+W / Mod+F4")
        .params(r#"{"save"?: bool (desktop app's control channel and MCP bridge only: save the shown document, then close it; it does not apply to a background `doc`, which needs force or its own save first), "force"?: bool (desktop app's control channel and MCP bridge only: without save or force a document with unsaved changes is an error and stays open; with force the changes are discarded. Headless sessions never ask; file.closeDocument closes a document there)}"#)
        .pure(),
        CommandSpec::new("file.closeDocument", "Close Document", "Agents", close_document)
            .params(r#"{"id"?: n (an open document, see view.switchWindows; default the active one), "force"?: bool (discard unsaved changes; without it a document with unsaved changes is an error and stays open)} → {"closed": id, "active": id, "documents": [{"id", "title", "path", "dirty", "active"}]}; closing the last document leaves a new blank one"#)
            .pure(),
        CommandSpec::new("file.properties", "Properties", "File › Info", properties)
            .params(r#"{"title"?, "subject"?, "author"?, "keywords"?, "comments"?, "category"?, "custom"?: {name: string | {"value": string, "type"?: "text" | "number" | "date" | "yesno" (default text), "linkTarget"?: string | null} | null (removes)}}; a number is a whole number in i32 (stored vt:i4) or any other finite number (vt:r8), a date is YYYY-MM-DD or YYYY-MM-DDTHH:MM:SSZ (vt:filetime), yes/no is true/false/yes/no (vt:bool); text values and bookmark targets are at most 1 MiB; a string keeps an existing target, an object replaces it (omitted/null target unlinks)"#),
        CommandSpec::new("file.info", "Info", "File", info).pure(),
        CommandSpec::new("file.setAuthor", "User Name", "File › Options › General", set_author)
            .params(r#"{"name": string (author of new tracked changes and comments)}"#)
            .pure(),
        // Trust Center › Privacy Options: the document's `w:removePersonalInformation` and
        // `w:removeDateAndTime` settings, honoured when it is saved as .docx (#1062).
        // Changing them is a document change (undoable, refused on a protected document); reading
        // them is `file.privacy`, which changes nothing.
        CommandSpec::new("file.privacyOptions", "Privacy Options", "File › Options › Save", |s, v| {
            let personal = p::bool(v, "removePersonalInfo");
            let date_time = p::bool(v, "removeDateTime");
            if personal.is_none() && date_time.is_none() {
                return Err(CmdError::Params("give removePersonalInfo or removeDateTime (file.privacy reads them)".into()));
            }
            if let Some(on) = personal {
                s.doc.settings.remove_personal_info = on;
            }
            if let Some(on) = date_time {
                s.doc.settings.remove_date_time = on;
            }
            Ok(privacy(s))
        })
        .params(r#"{"removePersonalInfo"?: bool (save comment and revision authors as "Author", no creator or last-modified-by), "removeDateTime"?: bool (save comments and tracked changes without dates)} — at least one; the open document keeps its real names and dates"#),
        CommandSpec::new("file.privacy", "Privacy Settings", "File › Options › Save", |s, _| Ok(privacy(s)))
            .params(r#"{} → {"removePersonalInfo": bool, "removeDateTime": bool} (file.privacyOptions changes them)"#)
            .pure(),
        CommandSpec::new("document.inspect", "Inspect Document", "Agents", inspect).params(r#"{"text"?: bool}"#).pure(),
        CommandSpec::new("document.text", "Document Text", "Agents", |s, v| {
            let story = super::story_param(s, v);
            Ok(json!({"text": s.doc.final_text(story)}))
        })
        .pure(),
        CommandSpec::new("document.paragraph", "Paragraph Details", "Agents", paragraph)
            .params(
                r#"{"path": [n], "story"?: Story} → {"paragraph": Paragraph, "resolved": ResolvedPara, "revisionSpans"?: [{"start": byte, "end": byte, "ins"?: revision ID, "del"?: revision ID}]} — offsets are zero-based, half-open UTF-8 byte ranges in stored paragraph.text, including three bytes per inline object placeholder"#,
            )
            .pure(),
        CommandSpec::new("document.selection", "Selection", "Agents", |s, _| {
            let mut r = sel_result(s)?;
            if let Some(o) = r.as_object_mut() {
                o.insert("text".into(), json!(s.selected_text()));
                o.insert("format".into(), super::format::state(s));
            }
            Ok(r)
        })
        .pure(),
        CommandSpec::new("document.layout", "Layout Summary", "Agents", layout_summary).pure(),
        CommandSpec::new("document.setText", "Replace Document Text", "Agents", |s, v| {
            let text = p::req_str(v, "text")?;
            let d = Document::from_text(text);
            s.doc.body = d.body;
            // The body is new even though the document id stays: a live IME composition (or an
            // equation editing session at the same offset) belongs to the old content.
            s.note_body_replaced();
            s.math = None;
            s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Body));
            sel_result(s)
        })
        .params(r#"{"text": string}"#),
    ]
}

/// The document's privacy settings, as `file.privacy` and `file.privacyOptions` return them.
fn privacy(s: &Session) -> Value {
    json!({"removePersonalInfo": s.doc.settings.remove_personal_info, "removeDateTime": s.doc.settings.remove_date_time})
}

/// Open a new document beside the open ones and make it active: a blank one in the saved
/// proofing language, or the requested template.
fn new(s: &mut Session, v: &Value) -> CmdResult {
    let doc = match p::str(v, "template").unwrap_or("blank") {
        "sample" => crate::sample::sample_document(),
        "letter" => crate::sample::letter(),
        "resume" => crate::sample::resume(),
        "report" => crate::sample::report(),
        _ => s.normal_document(),
    };
    s.add_document(doc);
    sel_result(s)
}

/// Open a document, using the saved proofing default only for plain text and Markdown. A file
/// that is already open becomes the active document instead (`"alreadyOpen": true`). The file
/// replaces an untouched blank document; otherwise it opens beside the open documents.
/// Applies the opening-zoom preference only to the newly opened document.
fn open(s: &mut Session, v: &Value) -> CmdResult {
    let Some(path) = p::str(v, "path") else {
        s.push_ui_request(json!({"open": "openFile"}));
        return sel_result(s);
    };
    if p::str(v, "data").is_none()
        && let Some(id) = s.find_open(std::path::Path::new(path))
    {
        s.activate(id)?;
        return Ok(
            json!({"path": s.path, "paragraphs": s.doc.paragraph_count(), "words": s.word_count(), "encrypted": s.password.is_some(), "alreadyOpen": true, "id": id}),
        );
    }
    let password = p::str(v, "password");
    // How the file looks before it is read (none for bytes passed in): one another program
    // replaces while it is being read then no longer matches, and AutoSave leaves it (#7069).
    let disk_stamp = if p::str(v, "data").is_none() { crate::io::file_stamp(std::path::Path::new(path)) } else { None };
    // An empty file opens as a new blank document that saves back to it (#1384).
    let (doc, encrypted) = read_document(s, path, v)?;
    match s.used_because() {
        None => s.set_document(doc),
        Some(why) => {
            log::info!("file.open: opened beside document {}, not in its place: {why}", s.document_id());
            s.add_opened_document(doc);
        }
    }
    if !s.apply_document_zoom() && s.view.fit.is_empty() {
        // Plain text and DOCX saved at 100% have no zoom entry. Unless a fit mode is
        // active, open them at 100% regardless of the previous page layout.
        super::view::restore_zoom(s, wordcraft_doc::Zoom { percent: 100, fit: None });
    }
    s.path = Some(path.into());
    s.disk_stamp = disk_stamp;
    // A Markdown file's own text, for the view to show and Save to write back as it is.
    if super::md_source::is_markdown_file(std::path::Path::new(path)) {
        s.md_file = markdown_file_text(path, v);
    }
    // Like Word, a document opened with a password is saved with it again.
    if encrypted {
        s.password = password.map(crate::io::Password::new);
    }
    Ok(
        json!({"path": path, "paragraphs": s.doc.paragraph_count(), "words": s.word_count(), "encrypted": encrypted, "alreadyOpen": false, "id": s.document_id()}),
    )
}

/// A Markdown file's own text as `file.open` finds it: the bytes the caller hands over (base64 in
/// `data`, the same ones `read_document` decodes), else the head of the file at `path`.
/// `FileText::from_bytes` keeps it only when it can be written back as it is.
pub(crate) fn markdown_file_text(path: &str, v: &Value) -> super::md_source::FileText {
    if let Some(data) = p::str(v, "data") {
        // `read_document` has already refused a text it cannot decode.
        return super::insert::base64_decode(data).map(|bytes| super::md_source::FileText::from_bytes(&bytes)).unwrap_or_default();
    }
    // Without `data`, the file's own bytes; not reachable on the web, where a file only arrives
    // as `data`.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let max = u64::try_from(super::md_source::MAX_SOURCE_BYTES).unwrap_or(u64::MAX).saturating_add(1);
        match crate::io::read_file_head(path, max) {
            Ok(bytes) => super::md_source::FileText::from_bytes(&bytes),
            Err(_) => {
                // Neither the path nor the I/O error text: both can carry a filename.
                log::warn!("file.open: cannot read the head of the Markdown file");
                super::md_source::FileText::default()
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        super::md_source::FileText::default()
    }
}

/// The document the file at `path` holds (or its bytes, base64 in `data`, with `path` only
/// naming it), read with `password`, and whether it was encrypted: what `file.open` and
/// `file.newFromTemplate` read. An empty file (File Explorer's New › Microsoft Word Document makes
/// one) is a new blank document (#1384). Plain text and Markdown carry no language, so they are
/// in the editing language.
fn read_document(s: &mut Session, path: &str, v: &Value) -> Result<(Document, bool), CmdError> {
    let password = p::str(v, "password");
    let (mut doc, encrypted) = if let Some(data) = p::str(v, "data") {
        let bytes = super::insert::base64_decode(data).ok_or_else(|| CmdError::Params("bad base64".into()))?;
        if bytes.is_empty() {
            (s.normal_document(), false)
        } else {
            crate::io::open_bytes_in(path, &bytes, password, &s.region()).map_err(CmdError::Failed)?
        }
    } else if crate::io::is_empty_file(std::path::Path::new(path)) {
        (s.normal_document(), false)
    } else {
        crate::io::open_path_in(std::path::Path::new(path), password, &s.region()).map_err(CmdError::Failed)?
    };
    let ext = std::path::Path::new(path).extension().and_then(std::ffi::OsStr::to_str).unwrap_or("").to_ascii_lowercase();
    // They also take the Normal template's formatting (#4237).
    if matches!(ext.as_str(), "txt" | "text" | "md" | "markdown") {
        s.apply_normal_to_import(&mut doc);
    }
    Ok((doc, encrypted))
}

/// File › New from a template (#2852): a new, untitled document with the template's content,
/// attached to the template as in Word, read as `file.open` reads a file (`data`, `password`).
/// It opens beside the open documents, as `file.new` does. With `replaceBlank` an untouched blank
/// document gives way to it, as to a file `file.open` opens: that is how a template the platform
/// hands the app starts (#3433). The template is only read; the new document has no file, so
/// saving it asks where to write, and a protected template's password doesn't come along.
pub(crate) fn new_from_template(s: &mut Session, v: &Value) -> CmdResult {
    let path = p::req_str(v, "path")?;
    let (mut doc, _) = read_document(s, path, v)?;
    doc.settings.attached_template = Some(path.to_string());
    // A new document: not created when the template was. Saving stamps its creation date.
    doc.core.created.clear();
    super::references::refresh_template_fields(&mut doc);
    if p::bool(v, "replaceBlank") == Some(true) && s.used_because().is_none() {
        s.set_document(doc);
    } else {
        s.add_document(doc);
    }
    s.dirty = true;
    sel_result(s)
}

/// Close a document with no window to ask about it (agents, headless sessions).
fn close_document(s: &mut Session, v: &Value) -> CmdResult {
    let id = match v.get("id").filter(|x| !x.is_null()) {
        None => s.document_id(),
        Some(x) => x.as_u64().ok_or_else(|| CmdError::Params("`id` must be an open document's id".into()))?,
    };
    if !s.is_open(id) {
        return Err(CmdError::Params(format!("no open document has id {id}")));
    }
    let dirty = s.documents().iter().any(|d| d.id == id && d.dirty);
    if dirty && p::bool(v, "force") != Some(true) {
        return Err(CmdError::Failed("the document has unsaved changes: save it first, or pass \"force\": true to discard them".into()));
    }
    s.close_document(id)?;
    Ok(json!({"closed": id, "active": s.document_id(), "documents": s.documents()}))
}

/// File › Info › Protect Document › Encrypt with Password: the password Word packages and
/// OpenDocument text files (.odt, .ott) are saved with from now on, or none.
fn encrypt(s: &mut Session, v: &Value) -> CmdResult {
    let password = match v.get("password") {
        Some(Value::Null) => None,
        Some(Value::String(pw)) if pw.is_empty() => None,
        Some(Value::String(pw)) => {
            wordcraft_docx::check_password(pw).map_err(|e| CmdError::Params(e.to_string()))?;
            Some(crate::io::Password::new(pw))
        }
        _ => return Err(CmdError::Params("`password` must be a string, or null to remove the password".into())),
    };
    if password != s.password {
        if password.is_some() {
            s.clear_recovery_before_password()?;
        }
        s.password = password;
        // Counted, not only `dirty`: the password is part of what a save writes, so a save tells
        // whether it has it (#8349 review). Not a new text revision: other windows keep their selections.
        s.note_password_change();
    }
    Ok(json!({"encrypted": s.password.is_some()}))
}

/// Executes `file.save`: writes the document or text to disk, preserving exact file text for
/// unedited Markdown files, and updating session path and dirty state.
fn save(s: &mut Session, v: &Value) -> CmdResult {
    // A copy (File › Export, #6131) is written and nothing else: the document keeps its own file,
    // its unsaved changes and its save stamps, so the next Save still goes to the original.
    // It never falls back to the document's own file or opens the Save As picker (whose answer is
    // an ordinary save that adopts the file).
    let as_copy = p::bool(v, "copy") == Some(true);
    if as_copy && p::str(v, "path").is_none() {
        return Err(CmdError::Params("`copy` needs a `path`: the copy has to go somewhere".into()));
    }
    let path = match p::str(v, "path").map(std::path::PathBuf::from).or_else(|| s.path.clone()) {
        Some(p) => p,
        None => {
            s.push_ui_request(json!({"open": "saveAs"}));
            return Ok(json!({"saved": false}));
        }
    };
    check_strict_output(p::bool(v, "strict").unwrap_or(false), &path.to_string_lossy())?;
    let radio_warning = radio_export_warning(&s.doc, &path.to_string_lossy(), v).map_err(CmdError::Params)?;
    if radio_warning.is_some() {
        crate::file_access::check_write(&path.to_string_lossy()).map_err(CmdError::Params)?;
        if p::bool(v, "ifUnchanged") == Some(true) || s.path.as_deref().is_some_and(|open| radio_copy_is_open_file(open, &path)) {
            return Err(CmdError::Params("Export the radio choices to a separate file.".into()));
        }
    }
    // AutoSave (`ifUnchanged`) never writes over the document's own file once another program has
    // changed it since the document was read from it or last saved to it: that program's changes
    // would be lost without a word (#7069). Checked again just before the new bytes replace the
    // file (`unchanged`); first here, so a changed file costs no serializing. A save the user asks
    // for writes as before.
    let own_conditional = p::bool(v, "ifUnchanged") == Some(true) && s.path.as_deref() == Some(path.as_path());
    let unchanged = if own_conditional { s.disk_stamp } else { None };
    let name = || path.file_name().map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy()).to_string();
    // Without a record of how the file looked (it was missing a moment when it was read, say),
    // nothing says another program left it alone: no conditional write over it.
    if own_conditional && unchanged.is_none() {
        return Err(CmdError::Failed(format!("{} could not be checked against the file as it was opened or saved here", name())));
    }
    if let Some(stamp) = unchanged
        && crate::io::file_stamp(&path) != Some(stamp)
    {
        return Err(CmdError::Failed(format!("{} was changed or removed by another program after it was opened or saved here", name())));
    }
    if as_copy && v.get("password").is_some_and(|pw| !pw.is_null()) {
        return Err(CmdError::Params("`password` changes the document's own saves, so it can't come with `copy` (use file.encrypt)".into()));
    }
    if let Some(pw) = v.get("password").filter(|pw| !pw.is_null()) {
        let Some(pw) = pw.as_str().filter(|pw| !pw.is_empty()) else {
            return Err(CmdError::Params("`password` must be a non-empty string (file.encrypt removes a password)".into()));
        };
        if !crate::io::can_encrypt(&path.to_string_lossy()) {
            return Err(CmdError::Params(
                "only Word documents (.docx, .docm, .dotx, .dotm) and OpenDocument text files (.odt, .ott) can be saved with a password".into(),
            ));
        }
        wordcraft_docx::check_password(pw).map_err(|e| CmdError::Params(e.to_string()))?;
        s.clear_recovery_before_password()?;
        s.password = Some(crate::io::Password::new(pw));
    }
    if !as_copy {
        check_keeps_password(s, &name()).map_err(CmdError::Params)?;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut opts = export_options(s, v);
    match v.get("format").filter(|f| !f.is_null()) {
        None => {
            // Saving over a Word 2003 XML file (one opened as such, say) keeps its format.
            opts.word2003 = ext == "xml" && is_word_2003_file(&path);
        }
        Some(f) if matches!(f.as_str(), Some(FORMAT_WORD_2003 | FORMAT_FLAT_OPC)) && ext == "xml" => {}
        Some(_) => {
            return Err(CmdError::Params(format!("`format` is \"{FORMAT_WORD_2003}\" or \"{FORMAT_FLAT_OPC}\", and only for an .xml file")));
        }
    }
    // Keep the new save stamps only when the write succeeds and saves the active document.
    let before_stamp =
        (s.doc.settings.zoom, s.doc.core.last_modified_by.clone(), s.doc.core.created.clone(), s.doc.core.modified.clone(), s.doc.core.revision);
    s.stamp_save();
    let password = s.password.as_ref().map(crate::io::Password::as_str);
    // A header/footer just made and left empty isn't saved (#960).
    let copy = super::insert::saved_copy(s);
    // A Markdown file's own text goes back as it is while it still says what the document holds;
    // once it doesn't (an edit in the formatted view), the document is written out again.
    let exact = super::md_source::text_to_save(s, &path, opts.markup);
    let rewritten = exact.is_none() && !s.md_file.is_empty() && super::md_source::is_markdown_file(&path);
    let doc = copy.as_ref().unwrap_or(&s.doc);
    let mut metric_font_notices = None;
    let encrypted = password.is_some() && crate::io::can_encrypt(&path.to_string_lossy());
    // A save in a format that doesn't keep everything (plain text, Markdown, a page image) is a
    // copy, except over the document's own file: a note.txt opened and saved is saved (#2376).
    // A Markdown file saved as another one loses nothing its own save wouldn't: it moves there.
    let own_file = s.path.as_deref() == Some(path.as_path());
    let markdown_to_markdown = super::md_source::is_markdown_file(&path) && s.path.as_deref().is_some_and(super::md_source::is_markdown_file);
    let saves_document =
        own_file || markdown_to_markdown || ["docx", "docm", "dotx", "dotm", "odt", "ott", "fodt", "rtf", "json", "xml"].contains(&ext.as_str());
    #[cfg(not(target_arch = "wasm32"))]
    let recovery_root = s.recovery_root().map(std::path::Path::to_path_buf);
    #[cfg(not(target_arch = "wasm32"))]
    let allow_in_place = allow_in_place_save(as_copy, encrypted, saves_document, &ext, recovery_root.is_some());
    #[cfg(target_arch = "wasm32")]
    let allow_in_place = false;
    #[cfg(not(target_arch = "wasm32"))]
    let target = crate::io::DocumentSaveTarget { allow_in_place, recovery_root: recovery_root.as_deref() };
    #[cfg(not(target_arch = "wasm32"))]
    let recovery_events_before = crate::io::recovery_record_events();
    #[cfg(not(target_arch = "wasm32"))]
    let written = match &exact {
        Some(text) => crate::io::save_text_path_checked_for_document(&path, text, unchanged, target),
        None if p::bool(v, "metricFontNotices") == Some(true) && path.to_string_lossy().to_ascii_lowercase().ends_with(".pdf") => {
            crate::io::save_pdf_with_font_notices(&path, doc, &opts, unchanged).map(|(stamp, notices)| {
                metric_font_notices = Some(notices);
                stamp
            })
        }
        None => crate::io::save_path_checked_for_document(&path, doc, password, &opts, unchanged, target),
    };
    #[cfg(not(target_arch = "wasm32"))]
    if recovery_root.is_some() && (written.is_err() || crate::io::recovery_record_events() != recovery_events_before) {
        // Rescan only when the save kept or registered a recovery record, or failed.
        s.request_recovery_refresh();
    }
    #[cfg(target_arch = "wasm32")]
    let written = match &exact {
        Some(text) => crate::io::save_text_path_checked_for_document(&path, text, unchanged, allow_in_place),
        None if p::bool(v, "metricFontNotices") == Some(true) && path.to_string_lossy().to_ascii_lowercase().ends_with(".pdf") => {
            crate::io::save_pdf_with_font_notices(&path, doc, &opts, unchanged).map(|(stamp, notices)| {
                metric_font_notices = Some(notices);
                stamp
            })
        }
        None => crate::io::save_path_checked_for_document(&path, doc, password, &opts, unchanged, allow_in_place),
    };
    if written.is_err() || as_copy || !saves_document {
        (s.doc.settings.zoom, s.doc.core.last_modified_by, s.doc.core.created, s.doc.core.modified, s.doc.core.revision) = before_stamp;
    }
    let stamp = written.map_err(CmdError::Failed)?;
    let mut result = json!({"saved": true, "path": path.to_string_lossy(), "encrypted": encrypted});
    if let Some(warning) = radio_warning {
        result["warning"] = json!(warning);
    }
    if let Some(notices) = metric_font_notices {
        result["metricFontNotices"] = json!(notices);
    }
    if as_copy {
        // A copy over the document's own file is the file now: what AutoSave checks against.
        if s.path.as_deref() == Some(path.as_path()) {
            s.disk_stamp = Some(stamp);
        }
        result["copy"] = json!(true);
        return Ok(result);
    }
    if saves_document {
        s.path = Some(path.clone());
        // The file this save wrote, not whatever is there by the time it is looked at again.
        s.disk_stamp = Some(stamp);
        s.dirty = false;
        s.relayout();
        // What the file holds now.
        s.md_file = super::md_source::FileText::saved(exact.filter(|_| super::md_source::is_markdown_file(&path)));
    }
    result["rewritten"] = json!(rewritten);
    Ok(result)
}

/// Does `path` hold a Word 2003 XML Document already (so a plain save keeps that format)?
#[cfg(not(target_arch = "wasm32"))]
fn is_word_2003_file(path: &std::path::Path) -> bool {
    // The root element and its namespaces come first.
    let Ok(head) = crate::io::read_file_head(&path.to_string_lossy(), 64 * 1024) else { return false };
    wordcraft_docx::sniff_xml(&head) == wordcraft_docx::XmlKind::WordMl2003
}

#[cfg(target_arch = "wasm32")]
fn is_word_2003_file(_path: &std::path::Path) -> bool {
    false
}

/// Backed-up in-place fallback is only enabled for ordinary unencrypted document saves when a
/// recovery store is active so headless CLI/MCP runs never write profile backups implicitly.
#[cfg(not(target_arch = "wasm32"))]
fn allow_in_place_save(as_copy: bool, encrypted: bool, saves_document: bool, ext: &str, has_recovery: bool) -> bool {
    !as_copy && !encrypted && saves_document && ext != "pdf" && has_recovery
}

fn save_as(s: &mut Session, v: &Value) -> CmdResult {
    if p::str(v, "path").is_none() {
        s.push_ui_request(json!({"open": "saveAs"}));
        return Ok(json!({"saved": false}));
    }
    save(s, v)
}

fn radio_copy_is_open_file(open: &std::path::Path, output: &std::path::Path) -> bool {
    if open == output {
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let (Ok(open), Ok(output)) = (open.canonicalize(), output.canonicalize()) {
        return open == output;
    }
    false
}

/// Guard a radio conversion before either the native or browser save mutates session state.
pub fn radio_export_warning(doc: &wordcraft_doc::Document, name: &str, params: &Value) -> Result<Option<&'static str>, String> {
    // The writer's reading of the name, so a file named only `.rtf` or `.xml` is refused as it is written.
    let ext = crate::io::ext_of(name);
    let word_package = crate::io::is_word_package(&ext);
    // RTF has no radio groups either, and a save to it adopts the RTF file as the document's own
    // (#11444): refused like an .xml file, so the loss is never taken for a save.
    if !(word_package || matches!(ext.as_str(), "xml" | "rtf")) || !doc.has_radio_controls() {
        return Ok(None);
    }
    if !word_package || p::bool(params, "copy") != Some(true) || p::bool(params, "flattenRadioControls") != Some(true) {
        let advice = if word_package {
            "Save as ODT, or use File › Export to make a Word copy with locked radio choices (automation: set `copy` and `flattenRadioControls`)."
                .to_string()
        } else {
            format!(
                "Save as ODT, or use File › Export to make a .docx copy with locked radio choices instead (automation: set `copy` and `flattenRadioControls`); an .{ext} file cannot hold them."
            )
        };
        let what = if ext == "rtf" { "RTF files" } else { "Word files" };
        return Err(format!("{what} cannot keep editable radio groups. {advice}"));
    }
    Ok(Some("Radio choices in the Word copy are locked labels. Save as ODT to keep editable groups."))
}

/// How a copy is written: Print Markup from the command's `markup`, else the File › Print
/// setting (`file.printMarkup`); comments and revision marks/colours as Track Changes Options show them;
/// digits as the Numeral setting shows them on screen.
pub fn export_options(s: &Session, v: &Value) -> crate::io::ExportOptions {
    let markup = p::bool(v, "markup").unwrap_or(s.prefs.print_markup);
    crate::io::ExportOptions {
        markup,
        comments: markup && s.prefs.markup.comments,
        word2003: p::str(v, "format") == Some(FORMAT_WORD_2003),
        flatten_radio_controls: p::bool(v, "flattenRadioControls") == Some(true),
        numeral: s.view.numeral.resolve(crate::session::system_locale()),
        revisions: s.prefs.markup.clone(),
        strict: p::bool(v, "strict").unwrap_or(false),
    }
}

/// `strict: true` is for a PDF or a page image only: any other output is a parameter error.
fn check_strict_output(strict: bool, path: &str) -> Result<(), CmdError> {
    if strict && !crate::strict::is_strict_output(path) {
        return Err(CmdError::Params("`strict` applies to a .pdf or .png output only".into()));
    }
    Ok(())
}

/// A save (not a copy) to the file `name` while the document has a password (#7593): only the
/// formats [`crate::io::can_encrypt`] names keep it, so any other is refused, writing nothing, as a
/// `password` given to that save is, instead of putting the document on disk in the clear.
pub fn check_keeps_password(s: &Session, name: &str) -> Result<(), String> {
    if s.password.is_some() && !crate::io::can_encrypt(name) {
        return Err(format!(
            "{name} can't keep the document's password: only Word documents (.docx, .docm, .dotx, .dotm) and OpenDocument text files (.odt, .ott) can be saved with one. Remove the password (Encrypt with Password) or export a copy"
        ));
    }
    Ok(())
}

/// The strict report of a PDF export of the document (every page), or with `page` of the page
/// image `file.exportPng` writes. Pure: it reads the document and writes nothing.
fn strict_report(s: &mut Session, v: &Value) -> CmdResult {
    let opts = export_options(s, v);
    let report = match p::u64(v, "page") {
        Some(n) => {
            let page = crate::p::page_index(n);
            let l = s.export_layout_with(opts.markup);
            if l.pages.get(page).is_none() {
                return Err(CmdError::Params(format!("no page {}", page + 1)));
            }
            // The page image `file.exportPng` writes: the printed page, tracked changes marked as
            // Track Changes Options mark them.
            let display = crate::io_ext::page_image_options(&opts).display;
            crate::strict::strict_report(&s.doc, &l, &display, Some(page..=page), wordcraft_layout::StrictOutput::Png)
        }
        None => {
            let out = super::references::output_fields(&s.doc);
            crate::strict::pdf_report(out.as_ref().unwrap_or(&s.doc), &opts)
        }
    };
    Ok(report.to_json())
}

/// Exports a page of the current document as a PNG image at the requested scale.
fn export_png(s: &mut Session, v: &Value) -> CmdResult {
    // No path: the app asks where to save, as file.exportPdf does (#2313).
    let Some(path) = p::str(v, "path") else {
        s.push_ui_request(json!({"open": "exportPng"}));
        return Ok(json!({"exported": false}));
    };
    let page = crate::p::page_index(p::u64(v, "page").unwrap_or(1));
    let strict = p::bool(v, "strict").unwrap_or(false);
    let scale = p::f32(v, "scale").unwrap_or(2.0).clamp(0.1, 8.0);
    let export = export_options(s, v);
    let l = s.export_layout_with(export.markup);
    let pg = l.pages.get(page).ok_or_else(|| CmdError::Params(format!("no page {}", page + 1)))?;
    // A page image is the printed page: headers and footers at full strength. Dimming them is
    // the on-screen cue while editing the body, not part of the page. Tracked changes are marked
    // as Track Changes Options mark them on screen.
    let opts = crate::io_ext::page_image_options(&export);
    if !path.to_ascii_lowercase().ends_with(".png") {
        return Err(CmdError::Params("path must end in .png".into()));
    }
    if strict {
        let report = crate::strict::strict_report(&s.doc, &l, &opts.display, Some(page..=page), wordcraft_layout::StrictOutput::Png);
        if !report.passed() {
            return Err(CmdError::Failed(report.refusal()));
        }
    }
    let img = wordcraft_render::render_page(&s.doc, pg, scale, &opts);
    let png = img.to_png();
    crate::io::write_file(path, &png).map_err(CmdError::Failed)?;
    Ok(json!({"path": path, "width": img.width, "height": img.height, "bytes": png.len()}))
}

/// Text and its bookmark association cross the dialog/command boundary together on rename.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LinkedCustomText<'a> {
    value: &'a str,
    #[serde(rename = "type", default)]
    kind: Option<&'a str>,
    #[serde(borrow)]
    link_target: Option<&'a str>,
}

fn properties(s: &mut Session, v: &Value) -> CmdResult {
    let c = &mut s.doc.core;
    let set = |dst: &mut String, k: &str| {
        if let Some(x) = p::str(v, k) {
            // A copied manual line break is `\n` (#3383).
            *dst = p::line_feeds(x);
        }
    };
    set(&mut c.title, "title");
    set(&mut c.subject, "subject");
    set(&mut c.creator, "author");
    set(&mut c.keywords, "keywords");
    set(&mut c.description, "comments");
    set(&mut c.category, "category");
    if let Some(custom) = v.get("custom") {
        let Some(m) = custom.as_object() else {
            return Err(CmdError::Params("`custom` must be an object of name → text, linked text value, or null".into()));
        };
        // Validate every entry before changing anything, so a refused value sets nothing.
        let mut sets = Vec::new();
        for (name, val) in m {
            let bad_value =
                || CmdError::Params(format!("custom property `{name}` must be text (≤ {MAX_CUSTOM_VALUE} bytes), a linked text value, or null"));
            let (value, kind, target) = match val {
                // Removal also accepts names longer than today's limit (#2982).
                Value::Null => continue,
                Value::String(value) => (value.as_str(), None, None),
                Value::Object(_) => {
                    let linked: LinkedCustomText<'_> = serde::Deserialize::deserialize(val).map_err(|_| bad_value())?;
                    (linked.value, linked.kind, Some(linked.link_target))
                }
                _ => return Err(bad_value()),
            };
            if value.len() > MAX_CUSTOM_VALUE {
                return Err(bad_value());
            }
            let value = p::line_feeds(value);
            let value = value.as_str();
            if name.trim().is_empty() || name.chars().count() > MAX_CUSTOM_NAME {
                return Err(CmdError::Params(format!("custom property names are 1–{MAX_CUSTOM_NAME} characters")));
            }
            if target.flatten().is_some_and(|t| t.len() > MAX_CUSTOM_VALUE) {
                return Err(CmdError::Params(format!("custom property bookmark targets are at most {MAX_CUSTOM_VALUE} bytes")));
            }
            let ty = match kind {
                None => CustomType::Text,
                Some(k) => CustomType::from_id(k)
                    .ok_or_else(|| CmdError::Params(format!("custom property `{name}` has an unknown type `{k}` (text, number, date or yesno)")))?,
            };
            let (kind, stored) = parse_custom_value(ty, value)
                .map_err(|_| CmdError::Params(format!("custom property `{name}`: `{value}` is not a valid {} value", ty.id())))?;
            sets.push((name, kind, stored, target));
        }
        // Removals first: a case-only rename sends the old spelling as null and the new one
        // with its value, and `set_custom_prop_typed` matches names case-insensitively, so setting
        // first would keep the old spelling (object keys are sorted, either spelling may lead).
        for (name, val) in m {
            if val.is_null() {
                s.doc.remove_custom_prop(name);
            }
        }
        for (name, kind, value, target) in sets {
            s.doc.set_custom_prop_typed(name, kind, &value);
            if let Some(target) = target
                && let Some(prop) = s.doc.custom_props.iter_mut().find(|p| p.name.eq_ignore_ascii_case(name))
            {
                prop.link_target = target.map(str::to_string);
            }
        }
    }
    let mut out = serde_json::to_value(&s.doc.core).unwrap_or(Value::Null);
    if let Some(o) = out.as_object_mut() {
        o.insert("custom".into(), serde_json::to_value(&s.doc.custom_props).unwrap_or(Value::Null));
    }
    Ok(out)
}

/// The value types of Word's Custom properties tab, in its order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CustomType {
    #[default]
    Text,
    Date,
    Number,
    YesNo,
}

impl CustomType {
    /// Every type, in the order Word's Type box lists them.
    pub const ALL: [CustomType; 4] = [CustomType::Text, CustomType::Date, CustomType::Number, CustomType::YesNo];

    /// The `type` id `file.properties` takes.
    pub fn id(self) -> &'static str {
        match self {
            CustomType::Text => "text",
            CustomType::Date => "date",
            CustomType::Number => "number",
            CustomType::YesNo => "yesno",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    /// The type a stored OOXML variant kind is shown and edited as, if it has one (ECMA-376
    /// Part 1 §22.4). `None` for kinds kept verbatim (`raw`, `cy`, `error`, `clsid`, …).
    pub fn of_kind(kind: &str) -> Option<Self> {
        match kind {
            "lpwstr" | "lpstr" | "bstr" => Some(CustomType::Text),
            "i1" | "i2" | "i4" | "i8" | "int" | "ui1" | "ui2" | "ui4" | "ui8" | "uint" | "r4" | "r8" | "decimal" => Some(CustomType::Number),
            "filetime" | "date" => Some(CustomType::Date),
            "bool" => Some(CustomType::YesNo),
            _ => None,
        }
    }
}

/// A custom property value typed as `ty`, as its stored OOXML variant kind and value:
/// text as given (`lpwstr`); a whole number within `i32` (`i4`) or another finite number
/// (`r8`); a date `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SSZ` (`filetime`, midnight UTC for a bare
/// date); yes/no from `true`/`false`/`yes`/`no` in any case (`bool`). `Err(())` when the value
/// doesn't match the type. The Custom Properties dialog validates with it too.
#[allow(clippy::result_unit_err)]
pub fn parse_custom_value(ty: CustomType, value: &str) -> Result<(&'static str, String), ()> {
    let v = value.trim();
    match ty {
        CustomType::Text => Ok(("lpwstr", value.to_string())),
        CustomType::Number => {
            let n: f64 = v.parse().map_err(|_| ())?;
            if !n.is_finite() {
                return Err(());
            }
            if n.fract() == 0.0 && n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX) {
                Ok(("i4", (n as i32).to_string()))
            } else {
                Ok(("r8", n.to_string()))
            }
        }
        CustomType::Date => {
            let (date, time) = match v.split_once('T') {
                Some((d, t)) => (d, Some(t)),
                None => (v, None),
            };
            if !valid_date(date) {
                return Err(());
            }
            match time {
                None => Ok(("filetime", format!("{date}T00:00:00Z"))),
                Some(t) if valid_time(t) => Ok(("filetime", v.to_string())),
                Some(_) => Err(()),
            }
        }
        CustomType::YesNo => match v.to_ascii_lowercase().as_str() {
            "true" | "yes" => Ok(("bool", "true".into())),
            "false" | "no" => Ok(("bool", "false".into())),
            _ => Err(()),
        },
    }
}

/// `width` ASCII digits as a number.
fn digits(s: &str, width: usize) -> Option<u32> {
    (s.len() == width && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// A real calendar date `YYYY-MM-DD` (leap years respected).
fn valid_date(s: &str) -> bool {
    let mut parts = s.split('-');
    let (Some(y), Some(m), Some(d), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return false };
    let (Some(y), Some(m), Some(d)) = (digits(y, 4), digits(m, 2), digits(d, 2)) else { return false };
    let Ok(y) = i32::try_from(y) else { return false };
    chrono::NaiveDate::from_ymd_opt(y, m, d).is_some()
}

/// A UTC time `HH:MM:SSZ`.
fn valid_time(s: &str) -> bool {
    let Some(s) = s.strip_suffix('Z') else { return false };
    let mut parts = s.split(':');
    let (Some(h), Some(m), Some(sec), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return false };
    matches!((digits(h, 2), digits(m, 2), digits(sec, 2)), (Some(h), Some(m), Some(sec)) if h < 24 && m < 60 && sec < 60)
}

/// Longest custom property name (Word's limit). The Custom Properties dialog validates with it
/// too (#2982).
pub const MAX_CUSTOM_NAME: usize = 255;
/// Largest custom property value or bookmark target we accept from a command. The Custom Properties dialog
/// validates with it too (#2982).
pub const MAX_CUSTOM_VALUE: usize = 1024 * 1024;

fn info(s: &mut Session, _: &Value) -> CmdResult {
    let l = s.layout();
    Ok(json!({
        "path": s.path.as_ref().map(|p| p.to_string_lossy().to_string()),
        "dirty": s.dirty,
        "pages": l.pages.len(),
        "words": s.word_count(),
        "paragraphs": s.doc.paragraph_count(),
        "properties": s.doc.core,
        "trackChanges": s.doc.settings.track_changes,
        "comments": s.doc.comments.len(),
        "sections": s.doc.sections().len(),
        "encrypted": s.password.is_some(),
        "layoutMs": l.ms,
    }))
}

/// Most fields [`story_fields`] lists for one story, and how deep it goes into nested tables.
const MAX_STORY_FIELDS: usize = 200;
const MAX_STORY_DEPTH: usize = 8;

/// The fields of a story's paragraphs, tables included: the code, the result stored with it, and
/// whether the page shows a value of its own (#4467). A header or footer's text carries the
/// stored result of a page field (`1` for a PAGE, the page count when it was inserted for a
/// NUMPAGES); each page shows its own, as the layout draws it. A STYLEREF counts too: the layout
/// looks its text up from the page it lands on. False when a limit cut the list short.
fn story_fields(blocks: &wordcraft_doc::Blocks, depth: usize, out: &mut Vec<Value>) -> bool {
    if depth > MAX_STORY_DEPTH {
        return false;
    }
    for b in blocks {
        match &**b {
            Block::Para(p) => {
                for o in &p.objects {
                    if let wordcraft_doc::para::InlineObject::Field { instr, result, .. } = o {
                        if out.len() >= MAX_STORY_FIELDS {
                            return false;
                        }
                        out.push(field_json(instr, result));
                    }
                }
            }
            Block::Table(t) => {
                for cell in t.rows.iter().flat_map(|r| &r.cells) {
                    if !story_fields(&cell.blocks, depth + 1, out) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// The range fields of `story` (a `FieldStart` … `FieldEnd` pair: what the DOCX reader makes of a
/// field whose result has tracked changes of its own or spans paragraphs, and of every TOC),
/// listed as [`story_fields`] lists inline ones, after them; the result is the text between the
/// markers as it is, at most [`MAX_RANGE_RESULT`] characters of it (`resultTruncated` when it is
/// cut: a bibliography or a long TOC). False when a limit cut the list short.
fn range_fields(doc: &Document, story: StoryRef, out: &mut Vec<Value>) -> bool {
    for r in doc.field_ranges(story) {
        if out.len() >= MAX_STORY_FIELDS {
            return false;
        }
        let from = wordcraft_doc::Pos { off: r.start.off.saturating_add(wordcraft_doc::para::OBJ.len_utf8()), ..r.start.clone() };
        let text = doc.copy_range(&from, &r.end).plain_text();
        let mut chars = text.chars().filter(|c| *c != wordcraft_doc::para::OBJ);
        let result: String = chars.by_ref().take(MAX_RANGE_RESULT).collect();
        let mut field = field_json(&r.instr, &result);
        if chars.next().is_some() {
            field["resultTruncated"] = json!(true);
        }
        out.push(field);
    }
    true
}

/// Longest result `document.inspect` gives a range field, in characters.
const MAX_RANGE_RESULT: usize = 2000;

/// A field as `document.inspect` lists it: its code, its stored result, and whether each page
/// shows a value of its own.
fn field_json(instr: &str, result: &str) -> Value {
    let name = wordcraft_layout::fields::field_name(instr);
    let per_page = matches!(name.as_str(), "PAGE" | "NUMPAGES" | "SECTIONPAGES" | "SECTION" | "PAGEREF" | "STYLEREF");
    json!({"code": instr.trim(), "result": result, "perPage": per_page})
}

/// Add the effective language over nonempty stored text ranges, including unformatted runs.
fn inspect_languages(doc: &wordcraft_doc::Document, p: &wordcraft_doc::Paragraph, block: &mut Value) {
    let mut ranges = p.run_ranges().filter(|(range, _)| !range.is_empty());
    let languages: Vec<_> = ranges
        .by_ref()
        .take(50)
        .filter_map(|(range, props)| {
            let lang = doc.styles.resolve_char(p.props.style.as_deref(), props).lang?;
            Some(json!({"start": range.start, "end": range.end, "lang": lang}))
        })
        .collect();
    if !languages.is_empty() {
        block["languageRuns"] = Value::Array(languages);
    }
    if ranges.next().is_some() {
        block["languageRunsTruncated"] = json!(true);
    }
}

/// Structure for agents: blocks with text and formatting summary, selection, stats.
fn inspect(s: &mut Session, v: &Value) -> CmdResult {
    let with_text = p::bool(v, "text").unwrap_or(true);
    let mut blocks = Vec::new();
    for (i, b) in s.doc.body.iter().enumerate().take(2000) {
        match &**b {
            Block::Para(p) => {
                let style = p.props.style.clone().unwrap_or_else(|| "Normal".into());
                let mut o = json!({"index": i, "type": "paragraph", "style": style, "len": p.len()});
                if with_text {
                    o["text"] = json!(p.plain_text());
                }
                if let Some(n) = p.props.numbering.filter(|n| n.num != 0) {
                    o["list"] = json!({"num": n.num, "level": n.level});
                }
                if !p.props.is_empty() {
                    o["props"] = serde_json::to_value(&p.props).unwrap_or(Value::Null);
                }
                let runs: Vec<Value> = p
                    .run_ranges()
                    .filter(|(_, c)| !c.is_empty())
                    .map(|(r, c)| json!({"start": r.start, "end": r.end, "props": c}))
                    .take(50)
                    .collect();
                if !runs.is_empty() {
                    o["runs"] = json!(runs);
                }
                if !p.objects.is_empty() {
                    // Each with where it is: positions count an object as one placeholder character,
                    // while `text` has the text it shows instead (a field's result) or nothing, so
                    // without these nothing says where in the paragraph a piece of `text` is (#9928).
                    // `off` is its position; `textAt` and `textLen` are the place and length of what
                    // it shows in `text`. All in UTF-8 bytes, as positions are.
                    let placeholder = wordcraft_doc::para::OBJ.len_utf8();
                    let mut shown_before = 0;
                    let objects: Vec<Value> = p
                        .objects_with_offsets()
                        .enumerate()
                        .map(|(k, (off, ob))| {
                            let shown = ob.plain_text().len();
                            let mut j = serde_json::to_value(ob).unwrap_or(Value::Null);
                            if let Some(m) = j.as_object_mut() {
                                m.insert("off".into(), json!(off));
                                m.insert("textAt".into(), json!(off - k * placeholder + shown_before));
                                m.insert("textLen".into(), json!(shown));
                            }
                            shown_before += shown;
                            j
                        })
                        .collect();
                    o["objects"] = json!(objects);
                }
                if p.section.is_some() {
                    o["sectionBreak"] = json!(true);
                }
                inspect_languages(&s.doc, p, &mut o);
                blocks.push(o);
            }
            Block::Table(t) => {
                let cells: Vec<Vec<String>> = t
                    .rows
                    .iter()
                    .map(|r| {
                        r.cells
                            .iter()
                            .map(|c| c.blocks.iter().filter_map(|b| b.as_para().map(|p| p.plain_text())).collect::<Vec<_>>().join("\n"))
                            .collect()
                    })
                    .collect();
                blocks.push(json!({"index": i, "type": "table", "rows": t.rows.len(), "cols": t.cols(), "style": t.props.style, "cells": cells}));
            }
        }
    }
    let l = s.layout();
    let parts: Vec<Value> = s
        .doc
        .parts
        .iter()
        .map(|(id, p)| {
            let mut o = json!({"id": id, "kind": p.kind, "text": s.doc.plain_text(StoryRef::Part(*id))});
            let mut fields = Vec::new();
            let complete = story_fields(&p.blocks, 0, &mut fields) && range_fields(&s.doc, StoryRef::Part(*id), &mut fields);
            if !fields.is_empty() {
                o["fields"] = json!(fields);
            }
            if !complete {
                o["fieldsTruncated"] = json!(true);
            }
            o
        })
        .collect();
    Ok(json!({
        "blocks": blocks,
        "parts": parts,
        "selection": {"anchor": pos_json(&s.sel.anchor), "focus": pos_json(&s.sel.focus), "text": s.selected_text()},
        "pages": l.pages.len(),
        "words": s.word_count(),
        "sections": s.doc.sections().iter().map(|(end, sp)| json!({"endBlock": end, "props": sp})).collect::<Vec<_>>(),
        "comments": s.doc.comments.len(),
        "trackChanges": s.doc.settings.track_changes,
        "defaultLanguage": super::doc_lang(&s.doc),
        "properties": s.doc.core,
        "canUndo": s.can_undo(),
        "canRedo": s.can_redo(),
    }))
}

fn paragraph(s: &mut Session, v: &Value) -> CmdResult {
    let path: Vec<u32> = serde_json::from_value(v.get("path").cloned().unwrap_or(json!([0]))).map_err(|e| CmdError::Params(e.to_string()))?;
    let story = super::story_param(s, v);
    let p = s.doc.para(story, &wordcraft_doc::Path(path)).ok_or_else(|| CmdError::Params("no paragraph there".into()))?;
    let resolved = s.doc.styles.resolve_para(&p.props);
    let mut result = json!({"paragraph": p, "resolved": resolved});
    let spans: Vec<_> = p
        .run_ranges()
        .filter(|(range, props)| !range.is_empty() && (props.ins.is_some() || props.del.is_some()))
        .map(|(range, props)| {
            let mut span = json!({"start": range.start, "end": range.end});
            if let Some(id) = props.ins {
                span["ins"] = json!(id);
            }
            if let Some(id) = props.del {
                span["del"] = json!(id);
            }
            span
        })
        .collect();
    if !spans.is_empty() {
        result["revisionSpans"] = json!(spans);
    }
    Ok(result)
}

fn layout_summary(s: &mut Session, _: &Value) -> CmdResult {
    let l = s.layout();
    let pages: Vec<Value> = l
        .pages
        .iter()
        .map(|p| {
            let lines: usize = p.items.iter().map(|it| if let wordcraft_layout::Placed::Lines { l0, l1, .. } = it { l1 - l0 } else { 0 }).sum();
            json!({"number": p.number, "w": p.w, "h": p.h, "section": p.section, "lines": lines, "firstBlock": p.first_block, "header": p.header_story, "footer": p.footer_story})
        })
        .collect();
    let caret = l.caret_on(&s.sel.focus, s.page_hint).map(|c| json!({"page": c.page, "x": c.x, "y": c.top, "h": c.height}));
    Ok(json!({"pages": pages, "caret": caret, "ms": l.ms}))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn headless_saves_without_recovery_never_enable_in_place_profile_backups() {
        let s = Session::new(Document::from_text("CLI doc"));
        assert!(s.recovery_root().is_none());
        assert!(!allow_in_place_save(false, false, true, "docx", s.recovery_root().is_some()));
        assert!(allow_in_place_save(false, false, true, "docx", true));
        assert!(!allow_in_place_save(true, false, true, "docx", true));
        assert!(!allow_in_place_save(false, true, true, "docx", true));
        assert!(!allow_in_place_save(false, false, true, "pdf", true));
        assert!(!allow_in_place_save(false, false, false, "png", true));
    }
}
