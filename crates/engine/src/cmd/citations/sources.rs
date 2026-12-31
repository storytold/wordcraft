use super::generated::update_generated;
use super::render::{authors, cite, corporate};
use super::styles::{CiteStyle, Order, style};
use super::{CmdError, CmdResult, Document, InlineObject, Selection, Session, Source, StoryRef, Value, delete_selection, json, p, sort_key};

/// The tag a new source gets, as Word makes it: the first three letters of the first author's
/// name and the last two digits of the year (`Smi20`), with `1`, `2`… added while it is taken.
fn auto_tag(doc: &Document, src: &Source) -> String {
    let base = auto_tag_base(src);
    let taken = |t: &str| doc.sources.iter().any(|x| x.tag == t);
    if !taken(&base) {
        return base;
    }
    (1u32..).map(|n| format!("{base}{n}")).find(|t| !taken(t)).unwrap_or(base)
}

/// The author of a source for matching untagged entries: the corporate author (which takes the
/// author's place when a source is saved), else the author, else the editor.
#[cfg(not(target_arch = "wasm32"))]
fn by_author(x: &Source) -> &str {
    [x.corporate.trim(), x.author.as_str(), x.editor.as_str()].into_iter().find(|w| !w.is_empty()).unwrap_or_default()
}

/// The stem of a new source's tag, before `1`, `2`… are added while it is taken: the first three
/// alphanumerics of the first author's name or the corporate author (nothing of the author's,
/// `Src`) and the last two digits of the year.
fn auto_tag_base(src: &Source) -> String {
    let first = corporate(src).map(str::to_string).or_else(|| authors(&src.author).first().map(|x| x.0.clone())).unwrap_or_default();
    let name: String = first.chars().filter(|c| c.is_alphanumeric()).take(3).collect();
    let name = if name.is_empty() { "Src".to_string() } else { name };
    let digits: Vec<char> = src.year.chars().filter(char::is_ascii_digit).collect();
    let year: String = digits.get(digits.len().saturating_sub(2)..).unwrap_or_default().iter().collect();
    format!("{name}{year}")
}

/// The custom document properties that keep the sources' nicknames: a JSON object from tag to
/// nickname, split across `WordCraft Citation Nicknames 1…n`. Word's bibliography part has no
/// place for one, and desktop Word cuts a custom text property at 255 UTF-16 units, so each
/// property holds at most that (as Zotero's preferences do).
const NICKNAMES: &str = "WordCraft Citation Nicknames ";
/// The longest nickname property, in UTF-16 units.
const NICKNAME_CHUNK: usize = 255;
/// The most nickname properties read back.
const MAX_NICKNAME_CHUNKS: usize = 10_000;

/// Whether a custom property is one of the nickname properties.
pub(crate) fn is_nickname_prop(name: &str) -> bool {
    name.get(..NICKNAMES.len()).is_some_and(|head| head.eq_ignore_ascii_case(NICKNAMES))
        && name.get(NICKNAMES.len()..).is_some_and(|n| n.parse::<usize>().is_ok())
}

/// The sources' nicknames, by tag: what their in-text citations show in place of the style's.
pub(crate) fn nicknames(doc: &Document) -> std::collections::BTreeMap<String, String> {
    let mut json = String::new();
    for i in 1..=MAX_NICKNAME_CHUNKS {
        match doc.custom_prop(&format!("{NICKNAMES}{i}")) {
            Some(part) => json.push_str(part),
            None => break,
        }
    }
    serde_json::from_str(&json).unwrap_or_default()
}

/// The nickname of the source tagged `tag`, if it has one.
pub fn citation_nickname(doc: &Document, tag: &str) -> Option<String> {
    nicknames(doc).remove(tag)
}

/// Gives the source tagged `tag` the nickname `nick`; an empty one takes it away.
fn set_nickname(doc: &mut Document, tag: &str, nick: &str) {
    let mut all = nicknames(doc);
    let nick = nick.trim();
    let changed = if nick.is_empty() { all.remove(tag).is_some() } else { all.insert(tag.to_string(), nick.to_string()).as_deref() != Some(nick) };
    if !changed {
        return;
    }
    doc.custom_props.retain(|p| !is_nickname_prop(&p.name));
    if all.is_empty() {
        return;
    }
    let json = serde_json::to_string(&all).unwrap_or_default();
    // Chunks of at most NICKNAME_CHUNK UTF-16 units, never splitting a character.
    let mut chunks = vec![String::new()];
    let mut units = 0;
    for c in json.chars() {
        if units + c.len_utf16() > NICKNAME_CHUNK {
            chunks.push(String::new());
            units = 0;
        }
        units += c.len_utf16();
        if let Some(last) = chunks.last_mut() {
            last.push(c);
        }
    }
    for (i, chunk) in chunks.iter().take(MAX_NICKNAME_CHUNKS).enumerate() {
        doc.set_custom_prop(&format!("{NICKNAMES}{}", i.saturating_add(1)), chunk);
    }
}

/// The in-text citation of `src`: its nickname when it has one (with the cited pages after a comma),
/// else the style's citation.
fn cite_text(nick: Option<&str>, src: &Source, style_name: &str, n: usize, pages: &str) -> String {
    match nick {
        Some(nick) if pages.is_empty() => nick.to_string(),
        Some(nick) => format!("{nick}, {pages}"),
        None => cite(src, style_name, n, pages),
    }
}

/// Manage Sources: applies `add`, `remove` and `import` (in that order) and returns the
/// document's sources, each with its `nickname` when it has one. `import` reads a Word
/// bibliography file (`b:Sources`, #2640).
pub(super) fn sources(s: &mut Session, v: &Value) -> CmdResult {
    if let Some(a) = v.get("add") {
        add_source(s, a)?;
    }
    if let Some(t) = p::str(v, "remove") {
        s.doc.sources.retain(|x| x.tag != t);
        set_nickname(&mut s.doc, t, "");
    }
    if let Some(path) = p::str(v, "import") {
        import_sources(s, path)?;
    }
    let nicks = nicknames(&s.doc);
    let mut list = serde_json::to_value(&s.doc.sources).unwrap_or(Value::Null);
    if let Value::Array(rows) = &mut list {
        for (row, src) in rows.iter_mut().zip(&s.doc.sources) {
            if let (Value::Object(row), Some(nick)) = (row, nicks.get(&src.tag)) {
                row.insert("nickname".into(), json!(nick));
            }
        }
    }
    Ok(list)
}

/// Adds a source, or edits the one with its tag, and returns that tag (#7443).
fn add_source(s: &mut Session, a: &Value) -> Result<String, CmdError> {
    let mut src: Source = serde_json::from_value(a.clone()).map_err(|e| CmdError::Params(e.to_string()))?;
    // A new source's tag is made from its author and year; an edit keeps the tag it has.
    if src.tag.is_empty() {
        src.tag = auto_tag(&s.doc, &src);
    }
    let tag = src.tag.clone();
    // A `nickname` given with the source replaces the one it has; an empty one takes it away.
    if let Some(nick) = a.get("nickname").and_then(Value::as_str) {
        set_nickname(&mut s.doc, &tag, nick);
    }
    // Edit Source keeps the source's place in the list and refreshes its citations.
    match s.doc.sources.iter().position(|x| x.tag == src.tag) {
        Some(i) => {
            if let Some(x) = s.doc.sources.get_mut(i) {
                *x = src;
            }
            update_citations(s)?;
        }
        None => s.doc.sources.push(src),
    }
    s.touch();
    Ok(tag)
}

/// The largest bibliography sources file imported from disk.
#[cfg(not(target_arch = "wasm32"))]
const MAX_SOURCES_FILE: u64 = 32 << 20;

/// Import the sources of a Word bibliography file (`b:Sources`: Word's own `Sources.xml`) into
/// this document (#2640). A tag already here is left alone — an import never overwrites an
/// edited source; a source with no tag is matched to an existing one by title and author, and
/// otherwise gets a tag the way a new source does.
fn import_sources(s: &mut Session, path: &str) -> Result<(), CmdError> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, path);
        return Err(CmdError::Failed("reading files by path isn't available on the web".into()));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Through `io`, which keeps automation inside its read root (#769).
        let bytes = crate::io::read_file_capped(path, MAX_SOURCES_FILE, "sources file").map_err(CmdError::Failed)?;
        let file = wordcraft_docx::read_sources(&bytes).map_err(|e| CmdError::Failed(e.to_string()))?;
        let mut added = false;
        // The tags and (title, author-or-editor) keys already here, once: an import of thousands
        // of untagged sources must not rescan the list per source. Tags follow `auto_tag`: the
        // stem, then 1, 2… while taken.
        let mut tags: std::collections::HashSet<String> = s.doc.sources.iter().map(|x| x.tag.clone()).collect();
        let mut keys: std::collections::HashSet<(String, String)> =
            s.doc.sources.iter().map(|x| (x.title.clone(), by_author(x).to_string())).collect();
        let mut next: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        for mut src in file.sources {
            if s.doc.sources.len() >= wordcraft_docx::MAX_SOURCES {
                break;
            }
            if src.tag.is_empty() {
                // A source with no tag is matched to one already here by its title and author (or
                // editor), as repeated parts of a document are; otherwise it gets a tag the way a
                // new source does.
                if keys.contains(&(src.title.clone(), by_author(&src).to_string())) {
                    continue;
                }
                let base = auto_tag_base(&src);
                let n = next.entry(base.clone()).or_insert(0);
                let mut tag = if *n == 0 { base.clone() } else { format!("{base}{}", *n) };
                while tags.contains(&tag) {
                    *n += 1;
                    tag = format!("{base}{}", *n);
                }
                *n = n.saturating_add(1);
                src.tag = tag;
            }
            if !tags.insert(src.tag.clone()) {
                continue;
            }
            keys.insert((src.title.clone(), by_author(&src).to_string()));
            s.doc.sources.push(src);
            added = true;
        }
        if added {
            s.touch();
        }
        Ok(())
    }
}

pub(super) fn citation(s: &mut Session, v: &Value) -> CmdResult {
    // The source just added or edited is the one cited when no `tag` is given, wherever it sits
    // in the list (#7443).
    let added = match v.get("source") {
        Some(a) => Some(add_source(s, a)?),
        None => None,
    };
    let tag = match (p::str(v, "tag"), added) {
        (Some(t), _) => t.to_string(),
        (None, Some(t)) => t,
        (None, None) => return Err(CmdError::Params("give `tag` or `source`".into())),
    };
    let src = s.doc.sources.iter().find(|x| x.tag == tag).cloned().ok_or_else(|| CmdError::Params(format!("no source `{tag}`")))?;
    let pages = p::str(v, "pages").unwrap_or("").to_string();
    let st = style(&s.bib_style);
    let n = number_of(&s.doc, &bib_order(&s.doc, st, crate::cmd::default_lang(s)), &tag);
    let props = s.typing_props();
    let at = delete_selection(s)?;
    let instr = if pages.is_empty() { format!("CITATION {tag}") } else { format!("CITATION {tag} \\p {pages}") };
    let end = s.doc.insert_object(
        &at,
        InlineObject::Field {
            instr,
            result: cite_text(citation_nickname(&s.doc, &tag).as_deref(), &src, st.name, n, &pages),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        },
        &props,
    )?;
    s.sel = Selection::caret(end);
    // A new citation can renumber the others (numbered styles count in order of first citation).
    if st.numbered() {
        refresh_citations(s)?;
    }
    Ok(json!({"tag": tag}))
}

/// The tag and `\p` pages of a CITATION field instruction.
fn citation_field(instr: &str) -> Option<(&str, &str)> {
    let mut words = instr.split_whitespace();
    if words.next()? != "CITATION" {
        return None;
    }
    let tag = words.next()?;
    let pages = instr.split("\\p").nth(1).map(str::trim).unwrap_or("");
    Some((tag, pages))
}

/// Tags cited in the body, in order of first citation.
fn cited_tags(doc: &Document) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        for o in &p.objects {
            if let InlineObject::Field { instr, .. } = o
                && let Some((tag, _)) = citation_field(instr)
                && seen.insert(tag.to_string())
            {
                out.push(tag.to_string());
            }
        }
    }
    out
}

/// A source's place in an author-sorted bibliography: the corporate author, else the first
/// author's surname, else the title.
fn author_key(src: &Source) -> String {
    corporate(src)
        .map(str::to_lowercase)
        .or_else(|| authors(&src.author).first().map(|a| a.0.to_lowercase()))
        .unwrap_or_else(|| src.title.to_lowercase())
}

/// Indices into `doc.sources` in bibliography order: the cited sources (every source while
/// nothing is cited), sorted or in order of first citation as the style asks.
pub(super) fn bib_order(doc: &Document, st: &CiteStyle, lang: Option<String>) -> Vec<usize> {
    let cited = cited_tags(doc);
    let mut idx: Vec<usize> = if cited.is_empty() {
        (0..doc.sources.len()).collect()
    } else if st.order == Order::Cited {
        let mut by_tag = std::collections::HashMap::new();
        for (i, source) in doc.sources.iter().enumerate() {
            by_tag.entry(source.tag.as_str()).or_insert(i);
        }
        cited.iter().filter_map(|t| by_tag.get(t.as_str()).copied()).collect()
    } else {
        let cited: std::collections::HashSet<&str> = cited.iter().map(String::as_str).collect();
        doc.sources.iter().enumerate().filter(|(_, x)| cited.contains(x.tag.as_str())).map(|(i, _)| i).collect()
    };
    // Sorted in the document's language (Polish authors `Łukasiewicz` before `Mazur`).
    let key = |i: &usize, by_title: bool| {
        sort_key(&doc.sources.get(*i).map(|x| if by_title { x.title.clone() } else { author_key(x) }).unwrap_or_default(), lang.as_deref())
    };
    match st.order {
        Order::Author => idx.sort_by_cached_key(|i| key(i, false)),
        Order::Title => idx.sort_by_cached_key(|i| key(i, true)),
        Order::Cited => {}
    }
    idx
}

/// A source's number in a numbered style: its place in the bibliography order.
fn number_of(doc: &Document, order: &[usize], tag: &str) -> usize {
    order.iter().position(|&i| doc.sources.get(i).is_some_and(|x| x.tag == tag)).unwrap_or(order.len()).saturating_add(1)
}

/// Refresh CITATION results and generated lists.
pub fn update_citations(s: &mut Session) -> Result<(), CmdError> {
    refresh_citations(s)?;
    update_generated(s)
}

/// Refresh the results of the CITATION fields in the body.
fn refresh_citations(s: &mut Session) -> Result<(), CmdError> {
    let st = style(&s.bib_style);
    let order = bib_order(&s.doc, st, crate::cmd::default_lang(s));
    // Native data can repeat tags: keep the first source record and, independently, the first
    // bibliography position with that tag. Own the keys so paragraph writes don't borrow sources.
    let fallback = order.len().saturating_add(1);
    let mut by_tag = std::collections::HashMap::new();
    for (i, source) in s.doc.sources.iter().enumerate() {
        by_tag.entry(source.tag.clone()).or_insert((i, fallback));
    }
    for (n, &i) in order.iter().enumerate() {
        if let Some(source) = s.doc.sources.get(i)
            && let Some((_, number)) = by_tag.get_mut(&source.tag)
            && *number == fallback
        {
            *number = n.saturating_add(1);
        }
    }
    let nicks = nicknames(&s.doc);
    // The body and the footnotes and endnotes, where a citation can be too.
    let notes = s.doc.parts.iter().filter(|(_, part)| matches!(part.kind, wordcraft_doc::PartKind::Footnote | wordcraft_doc::PartKind::Endnote));
    let stories: Vec<StoryRef> = std::iter::once(StoryRef::Body).chain(notes.map(|(id, _)| StoryRef::Part(*id))).collect();
    let paras: Vec<(StoryRef, wordcraft_doc::Path)> =
        stories.into_iter().flat_map(|story| s.doc.para_paths(story).into_iter().map(move |path| (story, path))).collect();
    for (story, path) in paras {
        let Some(p) = s.doc.para(story, &path) else { continue };
        let updates: Vec<(usize, String)> = p
            .objects
            .iter()
            .enumerate()
            .filter_map(|(k, o)| match o {
                InlineObject::Field { instr, .. } => {
                    let (tag, pages) = citation_field(instr)?;
                    let &(i, number) = by_tag.get(tag)?;
                    let src = s.doc.sources.get(i)?;
                    Some((k, cite_text(nicks.get(tag).map(String::as_str), src, st.name, number, pages)))
                }
                _ => None,
            })
            .collect();
        if updates.is_empty() {
            continue;
        }
        let para = s.doc.para_mut(story, &path)?;
        for (k, r) in updates {
            if let Some(InlineObject::Field { result, .. }) = para.objects.get_mut(k) {
                *result = r;
            }
        }
        para.touch();
    }
    Ok(())
}
