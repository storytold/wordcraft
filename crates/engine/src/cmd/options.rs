//! File › Options (#485): the settings agents can read and change without the window — user
//! name and initials, typing (replace selection, overtype), measurement units, formatting marks
//! and proofing. The Options page in the app sets them through the same command.

use serde_json::{Value, json};

use crate::{CmdError, CmdResult, CommandSpec, Prefs, Session, p};

/// Options panes, in the order the page lists them (the `pane` param of `file.options`).
pub const PANES: [&str; 8] = ["general", "display", "proofing", "save", "language", "accessibility", "advanced", "agents"];

/// Longest initials kept, in characters.
pub const MAX_INITIALS_CHARS: usize = 9;
/// Longest folder path (dictionaries, user templates) taken, in characters.
const MAX_FOLDER_CHARS: usize = 4096;
/// Longest word the custom dictionary takes, in characters.
pub const MAX_WORD_CHARS: usize = 64;
/// Most words one call may add or remove.
const MAX_WORDS_PER_CALL: usize = 1000;

/// Register the options command and its parameter contract for UI and automation.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("file.options", "Options", "File", options)
            .params(
                r#"{"pane"?: "general|display|proofing|save|language|accessibility|advanced|agents", "author"?: string, "initials"?: string, "defaultZoom"?: integer (10–500 percent)|"onePage"|"pageWidth"|"textWidth"|"document"|null (new/opened documents; does not change this view), "overrideDocumentZoom"?: bool (prefer the default over a saved document zoom), "units"?: "inches|centimeters|millimeters|points|picas|auto" (auto: the region's), "region"?: string (a locale tag like pl-PL, saved: the paper File › New starts on, the default units and the decimal separator; auto: the system's), "typingReplacesSelection"?: bool, "pasteAdjustsSpacing"?: bool (paste adds the missing space after . ! ? before pasted words; default on), "insertKeyOvertype"?: bool, "skipBlankListParagraphs"?: bool, "overtype"?: bool, "marks"?: {"tabs"?: bool, "spaces"?: bool, "paragraphs"?: bool, "hidden"?: bool}, "checkSpelling"?: bool, "markGrammar"?: bool, "ignoreUppercase"?: bool, "ignoreNumbers"?: bool, "ignoreInternet"?: bool, "dictionariesFolder"?: string (a folder of Hunspell .aff/.dic files searched first, saved; auto: clear the configured folder), "customDictionary"?: string (a custom-word dictionary file like custom.dic, saved; auto: the default custom-dictionary.txt in the settings folder), "userTemplatesFolder"?: string (the folder File › New lists personal templates from, saved; auto: the app's own Templates folder; not a network folder), "defaultFileLocation"?: string (fallback folder for Open and Save As, saved; a remembered folder takes priority; auto: clear the fallback; local folder only), "addWords"?: [string], "removeWords"?: [string], "pictureMemoryMiB"?: n (the memory one picture may take to decode, saved: 512 up to `pictureMemoryMaxMiB`, brought within that range; pictures needing more show as a grey box, and a higher limit lets a document with a hostile picture take that much memory)} — with any setting it changes them and opens nothing; without, it opens File › Options (at `pane`). Returns the settings."#,
            )
            .pure(),
        CommandSpec::new("text.overtype", "Overtype", "File › Options › Advanced", |s, v| {
            s.prefs.overtype = p::bool(v, "value").unwrap_or(!s.prefs.overtype);
            Ok(json!({"value": s.prefs.overtype}))
        })
        .params(r#"{"value"?: bool (default: toggle)}"#)
        .pure(),
    ]
}

/// The on/off settings by their `file.options` name.
fn flags() -> [(&'static str, fn(&mut Prefs) -> &mut bool); 10] {
    [
        ("overrideDocumentZoom", |p| &mut p.override_document_zoom),
        ("typingReplacesSelection", |p| &mut p.typing_replaces_selection),
        ("pasteAdjustsSpacing", |p| &mut p.paste_adjusts_spacing),
        ("insertKeyOvertype", |p| &mut p.insert_key_overtype),
        ("skipBlankListParagraphs", |p| &mut p.skip_blank_list_paragraphs),
        ("overtype", |p| &mut p.overtype),
        ("markGrammar", |p| &mut p.mark_grammar),
        ("ignoreUppercase", |p| &mut p.ignore_uppercase),
        ("ignoreNumbers", |p| &mut p.ignore_numbers),
        ("ignoreInternet", |p| &mut p.ignore_internet),
    ]
}

fn mark_flags() -> [(&'static str, fn(&mut wordcraft_layout::display::FormattingMarks) -> &mut bool); 4] {
    [("tabs", |m| &mut m.tabs), ("spaces", |m| &mut m.spaces), ("paragraphs", |m| &mut m.paragraphs), ("hidden", |m| &mut m.hidden)]
}

fn bool_param(v: &Value, k: &str) -> Result<Option<bool>, CmdError> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(CmdError::Params(format!("`{k}` must be true or false"))),
    }
}

/// A finite number, or nothing; `what` names it in the error.
fn number_param(v: &Value, k: &str, what: &str) -> Result<Option<f64>, CmdError> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(n) => n.as_f64().filter(|n| n.is_finite()).map(Some).ok_or_else(|| CmdError::Params(format!("`{k}` must be {what}"))),
    }
}

/// Words for the custom dictionary: trimmed, single words, at most [`MAX_WORD_CHARS`] long.
fn words_param(v: &Value, k: &str) -> Result<Vec<String>, CmdError> {
    let Some(x) = v.get(k).filter(|x| !x.is_null()) else { return Ok(Vec::new()) };
    let bad = || CmdError::Params(format!("`{k}` must be a list of words"));
    let list = x.as_array().ok_or_else(bad)?;
    if list.len() > MAX_WORDS_PER_CALL {
        return Err(CmdError::Params(format!("`{k}` takes at most {MAX_WORDS_PER_CALL} words")));
    }
    let mut out = Vec::new();
    for w in list {
        let w = w.as_str().ok_or_else(bad)?.trim();
        if w.is_empty() || w.chars().count() > MAX_WORD_CHARS || w.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(CmdError::Params(format!("`{k}`: {w:?} isn't a single word of at most {MAX_WORD_CHARS} characters")));
        }
        out.push(w.to_string());
    }
    Ok(out)
}

/// Validate all supplied preferences before applying them, or open the requested options pane.
fn options(s: &mut Session, v: &Value) -> CmdResult {
    let pane = match p::str(v, "pane") {
        Some(name) if PANES.contains(&name) => name,
        Some(name) => return Err(CmdError::Params(format!("unknown pane `{name}`; one of {}", PANES.join(", ")))),
        None => "general",
    };
    // Read every setting first, so a bad one changes nothing.
    let author = match v.get("author") {
        None | Some(Value::Null) => None,
        Some(Value::String(n)) => Some(n.clone()),
        Some(_) => return Err(CmdError::Params("`author` must be a string".into())),
    };
    let initials = match v.get("initials") {
        None | Some(Value::Null) => None,
        Some(Value::String(i)) => Some(i.trim().chars().filter(|c| !c.is_control()).take(MAX_INITIALS_CHARS).collect::<String>()),
        Some(_) => return Err(CmdError::Params("`initials` must be a string".into())),
    };
    let default_zoom = v.get("defaultZoom").map(default_zoom_param).transpose()?;
    let units = match v.get("units") {
        None | Some(Value::Null) => None,
        // `auto` forgets the choice: lengths follow the region again (#838).
        Some(Value::String(a)) if a == "auto" => Some(None),
        Some(u) => Some(Some(
            serde_json::from_value::<wordcraft_geom::Unit>(u.clone())
                .map_err(|_| CmdError::Params("`units` is one of inches, centimeters, millimeters, points, picas, auto".into()))?,
        )),
    };
    let region = match v.get("region") {
        None | Some(Value::Null) => None,
        // `auto` (or an empty tag) forgets the choice: the system's region again.
        Some(Value::String(t)) if t.trim().is_empty() || t.trim().eq_ignore_ascii_case("auto") => Some(None),
        // Kept as the tag (normalised, short), so it is saved and read back as chosen.
        Some(Value::String(t)) => {
            let r = wordcraft_geom::Region::from_tag(t);
            Some(Some(if r.territory.is_empty() { r.language } else { format!("{}-{}", r.language, r.territory) }))
        }
        Some(_) => return Err(CmdError::Params("`region` must be a locale tag like pl-PL, or auto".into())),
    };
    let folder = match v.get("dictionariesFolder") {
        None | Some(Value::Null) => None,
        Some(Value::String(f)) => Some(folder_setting("dictionariesFolder", f, false)?),
        Some(_) => return Err(CmdError::Params("`dictionariesFolder` must be a folder path, or auto".into())),
    };
    let custom_dictionary = match v.get("customDictionary") {
        None | Some(Value::Null) => None,
        Some(Value::String(f)) => Some(file_setting("customDictionary", f)?),
        Some(_) => return Err(CmdError::Params("`customDictionary` must be a file path, or auto".into())),
    };
    // Decode the requested dictionary while still only validating: a file that passes the
    // metadata and access checks but can't be decoded refuses the call before `author`, `units`,
    // `region` or any other setting changes.
    let custom_dictionary_state = match custom_dictionary {
        None => None,
        Some(ref f) => Some((prepare_custom_dictionary(s, f.as_deref())?, f.clone())),
    };
    let templates_folder = match v.get("userTemplatesFolder") {
        None | Some(Value::Null) => None,
        // Never a folder on another machine (#2852): listing it would make Windows authenticate there.
        Some(Value::String(f)) => Some(folder_setting("userTemplatesFolder", f, true)?),
        Some(_) => return Err(CmdError::Params("`userTemplatesFolder` must be a folder path, or auto".into())),
    };
    let default_location = match v.get("defaultFileLocation") {
        None | Some(Value::Null) => None,
        // A network folder is never looked at (as for the templates folder): the dialogs would
        // make Windows authenticate to that host on every Open and Save As.
        Some(Value::String(f)) => Some(folder_setting("defaultFileLocation", f, true)?),
        Some(_) => return Err(CmdError::Params("`defaultFileLocation` must be a folder path, or auto".into())),
    };
    let mut flag_values = Vec::new();
    for (k, f) in flags() {
        if let Some(b) = bool_param(v, k)? {
            flag_values.push((f, b));
        }
    }
    let mut mark_values = Vec::new();
    match v.get("marks") {
        None | Some(Value::Null) => {}
        Some(m @ Value::Object(_)) => {
            for (k, f) in mark_flags() {
                if let Some(b) = bool_param(m, k)? {
                    mark_values.push((f, b));
                }
            }
        }
        Some(_) => return Err(CmdError::Params("`marks` must be an object of true/false".into())),
    }
    let check_spelling = bool_param(v, "checkSpelling")?;
    let picture_memory = number_param(v, "pictureMemoryMiB", "a number of MiB")?;
    let add = words_param(v, "addWords")?;
    let remove = words_param(v, "removeWords")?;

    let setting = author.is_some()
        || initials.is_some()
        || default_zoom.is_some()
        || units.is_some()
        || region.is_some()
        || folder.is_some()
        || custom_dictionary.is_some()
        || templates_folder.is_some()
        || default_location.is_some()
        || !flag_values.is_empty()
        || !mark_values.is_empty()
        || check_spelling.is_some()
        || picture_memory.is_some()
        || !add.is_empty()
        || !remove.is_empty();
    if let Some(name) = author {
        super::file::set_author(s, &json!({"name": name}))?;
    }
    if let Some(i) = initials {
        s.initials = i;
    }
    if let Some(zoom) = default_zoom {
        s.prefs.default_zoom = zoom;
    }
    if let Some(u) = units {
        s.prefs.units = u;
    }
    if let Some(r) = region {
        s.prefs.region = r;
    }
    if let Some(f) = folder {
        use_dictionaries_folder(f.as_deref());
        s.prefs.dictionaries_folder = f;
    }
    if let Some(((new_path, new_words), setting)) = custom_dictionary_state {
        if s.user_dict_path.as_ref() != new_path.as_ref() {
            crate::custom_dict::clear_user_dictionary();
            for w in new_words {
                wordcraft_proof::add_word(&w);
            }
            s.user_dict_path = new_path;
        }
        s.prefs.custom_dictionary = setting;
    }
    if let Some(f) = templates_folder {
        s.prefs.user_templates_folder = f;
    }
    if let Some(f) = default_location {
        s.prefs.default_file_location = f;
    }
    for (f, b) in flag_values {
        *f(&mut s.prefs) = b;
    }
    for (f, b) in mark_values {
        *f(&mut s.prefs.marks) = b;
    }
    if let Some(b) = check_spelling {
        s.view.proofing = b;
        s.prefs.check_spelling = b;
    }
    set_picture_memory(s, picture_memory);
    for w in &add {
        wordcraft_proof::add_word(w);
    }
    for w in &remove {
        wordcraft_proof::remove_word(w);
    }
    if !add.is_empty() || !remove.is_empty() {
        s.persist_user_dictionary(&remove);
    }
    if setting {
        // Marks, hidden text and proofing change what is laid out.
        s.relayout();
    } else {
        s.push_ui_request(json!({"open": "options", "pane": pane}));
    }
    let mut r = current(s);
    if let Some(o) = r.as_object_mut() {
        o.insert("opened".into(), json!(!setting));
    }
    Ok(r)
}

/// Applies `pictureMemoryMiB`, when it was given.
fn set_picture_memory(s: &mut Session, mib: Option<f64>) {
    if let Some(mib) = mib {
        // Saturating: negative is 0 and huge is u64::MAX, both then brought within range.
        s.prefs.picture_memory_mib = mib.round() as u64;
        s.prefs.apply_picture_memory();
    }
}

/// The settings `file.options` reads and sets.
pub fn current(s: &Session) -> Value {
    let pr = &s.prefs;
    let region = s.region();
    json!({
        "author": s.author,
        "initials": s.user_initials(),
        "defaultZoom": default_zoom_value(pr.default_zoom),
        "overrideDocumentZoom": pr.override_document_zoom,
        "units": s.units(),
        "unitsFromRegion": pr.units.is_none(),
        "region": {"language": region.language, "territory": region.territory, "paper": region.paper().0, "decimal": region.decimal().to_string()},
        "regionFromSystem": pr.region.is_none(),
        "typingReplacesSelection": pr.typing_replaces_selection,
        "pasteAdjustsSpacing": pr.paste_adjusts_spacing,
        "insertKeyOvertype": pr.insert_key_overtype,
        "skipBlankListParagraphs": pr.skip_blank_list_paragraphs,
        "overtype": pr.overtype,
        "marks": pr.marks,
        "checkSpelling": s.view.proofing,
        "markGrammar": pr.mark_grammar,
        "ignoreUppercase": pr.ignore_uppercase,
        "ignoreNumbers": pr.ignore_numbers,
        "ignoreInternet": pr.ignore_internet,
        "dictionary": wordcraft_proof::user_dictionary(),
        "customDictionary": pr.custom_dictionary,
        "dictionariesFolder": pr.dictionaries_folder,
        "userTemplatesFolder": pr.user_templates_folder,
        "defaultFileLocation": pr.default_file_location,
        "pictureMemoryMiB": crate::prefs::picture_memory_mib(wordcraft_geom::decode_budget()),
        "pictureMemoryMinMiB": crate::prefs::picture_memory_mib(wordcraft_geom::MAX_DECODED_BYTES),
        "pictureMemoryMaxMiB": crate::prefs::picture_memory_mib(wordcraft_geom::MAX_DECODE_BUDGET),
        "largestPicture": wordcraft_geom::budget_square_side(wordcraft_geom::decode_budget()),
        "dictionaries": wordcraft_proof::installed_dictionaries()
            .into_iter()
            .map(|(lang, dic)| json!({"language": lang.tag(), "file": dic.map(|d| d.to_string_lossy().into_owned())}))
            .collect::<Vec<_>>(),
    })
}

/// The preferred opening zoom: a whole percentage, a fit mode, or the document's own choice.
fn default_zoom_param(v: &Value) -> Result<Option<wordcraft_doc::Zoom>, CmdError> {
    use wordcraft_doc::{Zoom, ZoomFit};
    match v {
        Value::Null => Ok(None),
        Value::String(s) if s == "document" => Ok(None),
        Value::String(s) if s == "onePage" => Ok(Some(Zoom { percent: 100, fit: Some(ZoomFit::OnePage) })),
        Value::String(s) if s == "pageWidth" => Ok(Some(Zoom { percent: 100, fit: Some(ZoomFit::PageWidth) })),
        Value::String(s) if s == "textWidth" => Ok(Some(Zoom { percent: 100, fit: Some(ZoomFit::TextWidth) })),
        _ => v.as_u64().filter(|n| (10..=500).contains(n)).map(|n| Some(Zoom { percent: n as u32, fit: None })).ok_or_else(|| {
            CmdError::Params("`defaultZoom` must be a whole percentage from 10 to 500, onePage, pageWidth, textWidth, document, or null".into())
        }),
    }
}

/// Serialize the setting in the same form `file.options` accepts.
fn default_zoom_value(zoom: Option<wordcraft_doc::Zoom>) -> Value {
    use wordcraft_doc::ZoomFit;
    match zoom {
        None => json!("document"),
        Some(z) => match z.fit {
            Some(ZoomFit::OnePage) => json!("onePage"),
            Some(ZoomFit::PageWidth) => json!("pageWidth"),
            Some(ZoomFit::TextWidth) => json!("textWidth"),
            None => json!(z.percent),
        },
    }
}

/// The path the custom dictionary becomes and the words it holds, read before any setting is
/// applied. `None` (`auto`) means the default `custom-dictionary.txt` in the settings folder;
/// a missing default file is an empty dictionary, as it was before the setting was bound.
fn prepare_custom_dictionary(s: &Session, setting: Option<&str>) -> Result<(Option<std::path::PathBuf>, Vec<String>), CmdError> {
    match setting {
        Some(path_str) => {
            let path = std::path::PathBuf::from(path_str);
            let words = crate::custom_dict::read_custom_dictionary_words_checked(&path).map_err(CmdError::Failed)?;
            Ok((Some(path), words))
        }
        None => {
            let path = s.default_user_dict_path.clone();
            let words = match path.as_deref() {
                Some(def) if def.exists() => crate::custom_dict::read_custom_dictionary_words_checked(def).map_err(CmdError::Failed)?,
                _ => Vec::new(),
            };
            Ok((path, words))
        }
    }
}

/// The user's home folder: `USERPROFILE` first on Windows, `HOME` first elsewhere, skipping
/// empty values. The recent list reads it in the same order (#8865), so `~/…` means one folder.
fn home_dir() -> Option<std::path::PathBuf> {
    home_from(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

/// [`home_dir`] without the environment: the order the two values are read in depends on the
/// platform, so it takes them as they are read.
fn home_from(home: Option<std::ffi::OsString>, userprofile: Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    let set = |v: Option<std::ffi::OsString>| v.filter(|h| !h.is_empty()).map(std::path::PathBuf::from);
    let (first, second) = if cfg!(windows) { (userprofile, home) } else { (home, userprofile) };
    set(first).or_else(|| set(second))
}

/// Expand a file or folder path under the home folder with the saved settings' platform-specific prefix.
fn expand_home(key: &str, f: &str, home: Option<&std::path::Path>) -> Result<std::path::PathBuf, CmdError> {
    let prefix = if cfg!(windows) && f.starts_with("~\\") { "~\\" } else { "~/" };
    let Some(rest) = f.strip_prefix(prefix) else { return Ok(std::path::PathBuf::from(f)) };
    let Some(home) = home else {
        return Err(CmdError::Params(format!("`{key}`: cannot expand `{prefix}` because HOME or USERPROFILE is not set")));
    };
    // A Windows drive, device or root in the suffix would replace the home path on join.
    if prefix == "~\\"
        && matches!(std::path::Path::new(rest).components().next(), Some(std::path::Component::Prefix(_) | std::path::Component::RootDir))
    {
        return Err(CmdError::Params(format!("`{key}`: {f:?} must be relative to the home folder")));
    }
    Ok(home.join(rest))
}

/// A folder setting (`dictionariesFolder`, `userTemplatesFolder`, `defaultFileLocation`): `auto` (or nothing) forgets
/// it; otherwise an existing folder, given as an absolute path or one starting with `~/` (`~\` also works on Windows).
/// With `local_only`, a network folder is refused before anything looks at it (#2852): even checking
/// that it exists would make Windows authenticate to that host.
fn folder_setting(key: &str, f: &str, local_only: bool) -> Result<Option<String>, CmdError> {
    let f = f.trim();
    if f.is_empty() || f.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    if f.chars().count() > MAX_FOLDER_CHARS || f.chars().any(char::is_control) {
        return Err(CmdError::Params(format!("`{key}` isn't a folder path")));
    }
    let path = expand_home(key, f, home_dir().as_deref())?;
    if local_only && (super::templates::is_network_path(f) || super::templates::is_network_path(&path.to_string_lossy())) {
        return Err(CmdError::Params(format!("`{key}` can't be a network folder")));
    }
    if !path.is_absolute() {
        return Err(CmdError::Params(format!("`{key}`: {f:?} isn't a full path")));
    }
    // Its files are read from now on, and on every start: only from inside the read root (#3737).
    crate::file_access::check_read(&path.to_string_lossy()).map_err(CmdError::Failed)?;
    if !path.is_dir() {
        return Err(CmdError::Failed(format!("no folder at {}", path.display())));
    }
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// A file setting (`customDictionary`): `auto` (or nothing) forgets it; otherwise an existing
/// file, given as an absolute path or one starting with `~/` (`~\` also works on Windows).
fn file_setting(key: &str, f: &str) -> Result<Option<String>, CmdError> {
    file_setting_in(key, f, home_dir().as_deref())
}

fn file_setting_in(key: &str, f: &str, home: Option<&std::path::Path>) -> Result<Option<String>, CmdError> {
    let f = f.trim();
    if f.is_empty() || f.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    if f.chars().count() > MAX_FOLDER_CHARS || f.chars().any(char::is_control) {
        return Err(CmdError::Params(format!("`{key}` isn't a file path")));
    }
    let path = expand_home(key, f, home)?;
    if !path.is_absolute() {
        return Err(CmdError::Params(format!("`{key}`: {f:?} isn't a full path")));
    }
    match crate::io::check_regular_file_setting(&path, crate::custom_dict::MAX_CUSTOM_FILE_BYTES, key) {
        Ok(()) => {}
        Err(crate::io::FileCheckError::IsDirectory(msg) | crate::io::FileCheckError::IsSymlink(msg)) => return Err(CmdError::Params(msg)),
        Err(crate::io::FileCheckError::Access(msg) | crate::io::FileCheckError::NotFound(msg) | crate::io::FileCheckError::TooLarge(msg)) => {
            return Err(CmdError::Failed(msg));
        }
    }
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Search `folder` for Hunspell dictionaries before the system locations, from now on (the saved
/// setting, applied when the app starts and when it changes).
pub fn use_dictionaries_folder(folder: Option<&str>) {
    wordcraft_proof::set_dictionaries_folder(folder.map(std::path::PathBuf::from));
}

#[cfg(test)]
mod tests {
    use super::{expand_home, file_setting_in, home_from};
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn os(s: &str) -> Option<OsString> {
        Some(OsString::from(s))
    }

    #[test]
    fn the_home_folder_is_the_profile_folder_on_windows_and_home_elsewhere() {
        let home = home_from(os("/home/u"), os("C:\\Users\\u"));
        let expected = if cfg!(windows) { PathBuf::from("C:\\Users\\u") } else { PathBuf::from("/home/u") };
        assert_eq!(home, Some(expected));
    }

    #[test]
    fn an_empty_home_folder_is_skipped_for_the_other_one() {
        assert_eq!(home_from(os(""), os("C:\\Users\\u")), Some(PathBuf::from("C:\\Users\\u")));
        assert_eq!(home_from(os(""), None), None);
    }

    #[test]
    fn no_home_folder_at_all_expands_to_nothing() {
        assert_eq!(home_from(None, None), None);
    }

    #[test]
    fn a_tilde_path_expands_under_the_home_folder() {
        let home = Path::new("/home/u");
        assert_eq!(expand_home("dictionariesFolder", "~/dic", Some(home)).unwrap(), PathBuf::from("/home/u/dic"));
        assert_eq!(expand_home("dictionariesFolder", "/abs/dic", Some(home)).unwrap(), PathBuf::from("/abs/dic"));
    }

    #[test]
    fn a_tilde_path_without_a_home_folder_is_refused() {
        let err = expand_home("dictionariesFolder", "~/dic", None).unwrap_err();
        assert!(format!("{err:?}").contains("cannot expand"), "{err:?}");
    }

    #[test]
    fn custom_dictionary_expands_tilde_with_the_same_platform_prefix() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        struct TempHome(PathBuf);
        impl TempHome {
            fn remove(self) -> std::io::Result<()> {
                let res = std::fs::remove_dir_all(&self.0);
                std::mem::forget(self);
                res
            }
        }
        impl Drop for TempHome {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let dir = loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let candidate = std::env::temp_dir().join(format!("wc-options-home-{}-{n}", std::process::id()));
            match std::fs::create_dir(&candidate) {
                Ok(()) => break TempHome(candidate),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("temp dir {}: {e}", candidate.display()),
            }
        };
        let dic = dir.0.join("custom.dic");
        std::fs::write(&dic, "wordcraftdictionary\n").unwrap();
        let expected = dic.to_string_lossy().into_owned();

        assert_eq!(file_setting_in("customDictionary", "~/custom.dic", Some(&dir.0)).unwrap().as_deref(), Some(expected.as_str()));
        let missing_home = file_setting_in("customDictionary", "~/custom.dic", None).unwrap_err();
        assert!(format!("{missing_home:?}").contains("cannot expand"), "{missing_home:?}");
        if cfg!(windows) {
            assert_eq!(file_setting_in("customDictionary", r"~\custom.dic", Some(&dir.0)).unwrap().as_deref(), Some(expected.as_str()));
            let drive = file_setting_in("customDictionary", r"~\C:\custom.dic", Some(&dir.0)).unwrap_err();
            assert!(format!("{drive:?}").contains("relative to the home folder"), "{drive:?}");
        } else {
            let backslash = file_setting_in("customDictionary", r"~\custom.dic", Some(&dir.0)).unwrap_err();
            assert!(format!("{backslash:?}").contains("isn't a full path"), "{backslash:?}");
        }
        dir.remove().unwrap();
    }
}
