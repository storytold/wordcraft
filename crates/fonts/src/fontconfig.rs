//! Fontconfig XML alias reader (Linux/BSD): parses `<alias>` and `<match target="pattern">`
//! rules once from system and user fontconfig configuration files so missing document fonts
//! honour the user's (and system's) configured family aliases without spawning a subprocess per
//! lookup.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

/// Maximum `<include>` nesting depth (guards against cyclic configs).
const MAX_INCLUDE_DEPTH: usize = 8;
/// Maximum number of `.conf` files read across the whole fontconfig tree.
const MAX_FILES: usize = 256;
/// Maximum size of a single `.conf` file read (1 MiB).
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Maximum alias-chaining hops when resolving one family name.
const MAX_ALIAS_HOPS: usize = 4;
/// Maximum families visited while resolving one alias chain.
const MAX_VISITED_FAMILIES: usize = 32;

/// Generic CSS / fontconfig family names that classify a family rather than naming a concrete
/// replacement font.
const GENERIC_FAMILIES: &[&str] = &[
    "sans-serif",
    "serif",
    "monospace",
    "cursive",
    "fantasy",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
    "emoji",
    "math",
    "fangsong",
    "sans",
    "mono",
];

/// Concrete family aliases parsed from fontconfig XML files, split by source so explicit user
/// rules (`~/.config/fontconfig/`, `~/.fonts.conf*`) take precedence over distro rules
/// (`/etc/fonts/conf.d/`).
#[derive(Clone, Debug, Default)]
pub(crate) struct FontconfigAliases {
    user: HashMap<String, Vec<String>>,
    system: HashMap<String, Vec<String>>,
}

/// One `<include>` directive encountered in a fontconfig XML file.
#[derive(Debug, PartialEq, Eq)]
struct IncludeDirective {
    path: String,
    prefix: Option<String>,
}

/// Environment locations used to resolve fontconfig roots and `<include>` directives.
#[derive(Clone, Debug, Default)]
pub(crate) struct FontconfigEnv {
    pub(crate) home: Option<PathBuf>,
    pub(crate) xdg_config_home: Option<PathBuf>,
    pub(crate) fontconfig_file: Option<PathBuf>,
    pub(crate) fontconfig_path: Vec<PathBuf>,
    pub(crate) default_system_dirs: Vec<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditMode {
    Assign,
    Prepend,
    Append,
}

#[derive(Default)]
struct LoadState {
    visited: HashSet<PathBuf>,
    files_read: usize,
}

impl FontconfigAliases {
    /// Load fontconfig aliases from the current process environment (Linux/BSD).
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn load_from_env() -> Self {
        let env = FontconfigEnv::from_process();
        Self::load_with_env(&env)
    }

    /// Load fontconfig aliases using an explicit environment (also used by cross-platform tests).
    pub(crate) fn load_with_env(env: &FontconfigEnv) -> Self {
        let mut aliases = Self::default();
        let mut state = LoadState::default();
        if let Some(file) = &env.fontconfig_file {
            let is_user = !is_system_config_path(file);
            aliases.load_path(file, is_user, env, 0, &mut state);
            return aliases;
        }
        let system_dirs = if env.fontconfig_path.is_empty() { &env.default_system_dirs } else { &env.fontconfig_path };
        for dir in system_dirs {
            let conf = dir.join("fonts.conf");
            if conf.is_file() {
                aliases.load_path(&conf, false, env, 0, &mut state);
                break;
            }
        }
        // Ensure standard user locations are loaded even when no system `50-user.conf` included them.
        for user_path in env.user_roots() {
            aliases.load_path(&user_path, true, env, 0, &mut state);
        }
        aliases
    }

    /// Build aliases directly from an XML snippet (for tests in sibling modules).
    #[cfg(test)]
    pub(crate) fn from_xml(xml: &str, is_user: bool) -> Self {
        let mut fc = Self::default();
        fc.parse_xml(xml, is_user);
        fc
    }

    /// Resolve a user-configured alias for `family` to the first installed family found via
    /// bounded breadth-first chaining (user rules first, then system rules for subsequent hops).
    pub(crate) fn resolve_user(&self, family: &str, has_family: impl Fn(&str) -> bool) -> Option<String> {
        let key = normalize_key(family);
        let initial = self.user.get(&key)?;
        self.resolve_chain(&key, initial, has_family)
    }

    /// Resolve a system-configured alias for `family` to the first installed family.
    pub(crate) fn resolve_system(&self, family: &str, has_family: impl Fn(&str) -> bool) -> Option<String> {
        let key = normalize_key(family);
        let initial = self.system.get(&key)?;
        self.resolve_chain(&key, initial, has_family)
    }

    /// All concrete alias targets reachable from `family` starting from user rules (or system
    /// rules when `user_only` is false), in breadth-first order.
    pub(crate) fn reachable_targets(&self, family: &str, user_only: bool) -> Vec<String> {
        let key = normalize_key(family);
        let Some(initial) = (if user_only { self.user.get(&key) } else { self.system.get(&key) }) else {
            return Vec::new();
        };
        self.collect_chain(&key, initial)
    }

    fn resolve_chain(&self, start_key: &str, initial: &[String], has_family: impl Fn(&str) -> bool) -> Option<String> {
        self.collect_chain(start_key, initial).into_iter().find(|cand| has_family(cand))
    }

    fn collect_chain(&self, start_key: &str, initial: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(start_key.to_string());
        let mut queue: VecDeque<(String, usize)> = VecDeque::new();
        for target in initial {
            let k = normalize_key(target);
            if seen.insert(k) {
                out.push(target.clone());
                queue.push_back((target.clone(), 1));
            }
        }
        while let Some((current, depth)) = queue.pop_front() {
            if depth >= MAX_ALIAS_HOPS || seen.len() >= MAX_VISITED_FAMILIES {
                continue;
            }
            let k = normalize_key(&current);
            let next_lists = self.user.get(&k).into_iter().chain(self.system.get(&k));
            for list in next_lists {
                for next in list {
                    if seen.len() >= MAX_VISITED_FAMILIES {
                        return out;
                    }
                    let nk = normalize_key(next);
                    if seen.insert(nk) {
                        out.push(next.clone());
                        queue.push_back((next.clone(), depth + 1));
                    }
                }
            }
        }
        out
    }

    /// Parse one fontconfig XML document into `self` and return any `<include>` directives it
    /// contained, in document order.
    fn parse_xml(&mut self, xml: &str, is_user: bool) -> Vec<IncludeDirective> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(true);
        let mut includes = Vec::new();
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => match e.local_name().as_ref() {
                    b"alias" => self.parse_alias(&mut reader, is_user),
                    b"match" => self.parse_match(&mut reader, &e, is_user),
                    b"include" => {
                        if let Some(inc) = parse_include(&mut reader, &e) {
                            includes.push(inc);
                        }
                    }
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        includes
    }

    fn load_path(&mut self, path: &Path, is_user: bool, env: &FontconfigEnv, depth: usize, state: &mut LoadState) {
        if depth > MAX_INCLUDE_DEPTH || state.files_read >= MAX_FILES {
            return;
        }
        let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !state.visited.insert(canon) {
            return;
        }
        if path.is_dir() {
            self.load_dir(path, is_user, env, depth, state);
            return;
        }
        let Ok(meta) = std::fs::metadata(path) else { return };
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
            return;
        }
        state.files_read += 1;
        let Ok(xml) = std::fs::read_to_string(path) else { return };
        let includes = self.parse_xml(&xml, is_user);
        let base_dir = path.parent();
        for inc in includes {
            if let Some((target, child_is_user)) = resolve_include(&inc, base_dir, env, is_user) {
                self.load_path(&target, child_is_user, env, depth + 1, state);
            }
        }
    }

    fn load_dir(&mut self, dir: &Path, is_user: bool, env: &FontconfigEnv, depth: usize, state: &mut LoadState) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut files: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_string();
                // Fontconfig's `FcConfigParseAndLoadDir` loads files beginning with an ASCII digit
                // and ending with `.conf`, in sorted order.
                let valid = name.as_bytes().first().is_some_and(u8::is_ascii_digit) && name.ends_with(".conf");
                valid.then(|| (name, e.path()))
            })
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, path) in files {
            self.load_path(&path, is_user, env, depth + 1, state);
        }
    }

    fn parse_alias(&mut self, reader: &mut Reader<&[u8]>, is_user: bool) {
        let mut sources = Vec::new();
        let mut prefer = Vec::new();
        let mut accept = Vec::new();
        let mut default = Vec::new();
        let mut section: Option<u8> = None; // b'p', b'a', b'd'
        let mut depth = 1usize;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    let name = e.local_name();
                    if depth == 1 {
                        match name.as_ref() {
                            b"family" => {
                                if let Some(text) = read_element_text(reader) {
                                    sources.push(text);
                                }
                                continue;
                            }
                            b"prefer" => section = Some(b'p'),
                            b"accept" => section = Some(b'a'),
                            b"default" => section = Some(b'd'),
                            _ => {}
                        }
                    } else if depth == 2 && name.as_ref() == b"family" {
                        if let Some(text) = read_element_text(reader) {
                            match section {
                                Some(b'p') => prefer.push(text),
                                Some(b'a') => accept.push(text),
                                Some(b'd') => default.push(text),
                                _ => {}
                            }
                        }
                        continue;
                    }
                    depth += 1;
                }
                Ok(Event::End(_)) => {
                    depth = depth.saturating_sub(1);
                    if depth == 1 {
                        section = None;
                    } else if depth == 0 {
                        break;
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        for source in &sources {
            self.apply_edit(is_user, source, &prefer, EditMode::Prepend);
            self.apply_edit(is_user, source, &accept, EditMode::Append);
            self.apply_edit(is_user, source, &default, EditMode::Append);
        }
    }

    fn parse_match(&mut self, reader: &mut Reader<&[u8]>, start: &BytesStart<'_>, is_user: bool) {
        let target = attr_value(start, b"target");
        let is_pattern = target.as_deref().is_none_or(|t| t.eq_ignore_ascii_case("pattern"));
        let mut eligible = is_pattern;
        let mut family_tests = 0usize;
        let mut sources: Vec<String> = Vec::new();
        let mut edits: Vec<(EditMode, Vec<String>)> = Vec::new();
        let mut depth = 1usize;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    if depth == 1 && eligible {
                        match e.local_name().as_ref() {
                            b"test" => {
                                if let Some(found) = parse_family_test(reader, &e) {
                                    family_tests += 1;
                                    if family_tests == 1 {
                                        sources = found;
                                    } else {
                                        eligible = false;
                                    }
                                } else {
                                    eligible = false;
                                }
                                continue;
                            }
                            b"edit" => {
                                if let Some(edit) = parse_family_edit(reader, &e) {
                                    edits.push(edit);
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                    depth += 1;
                }
                Ok(Event::Empty(e)) if depth == 1 && e.local_name().as_ref() == b"test" => {
                    eligible = false;
                }
                Ok(Event::End(_)) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        if !eligible || family_tests != 1 {
            return;
        }
        for source in &sources {
            for (mode, targets) in &edits {
                self.apply_edit(is_user, source, targets, *mode);
            }
        }
    }

    fn apply_edit(&mut self, is_user: bool, source: &str, raw_targets: &[String], mode: EditMode) {
        let source_key = normalize_key(source);
        if source_key.is_empty() || is_generic_family(&source_key) {
            return;
        }
        let targets: Vec<String> = raw_targets
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty() && !is_generic_family(t) && !t.eq_ignore_ascii_case(source.trim()))
            .map(str::to_string)
            .collect();
        if targets.is_empty() {
            return;
        }
        let map = if is_user { &mut self.user } else { &mut self.system };
        let entry = map.entry(source_key).or_default();
        match mode {
            EditMode::Assign => {
                entry.clear();
                for t in targets {
                    push_unique(entry, t);
                }
            }
            EditMode::Prepend => {
                let mut combined = Vec::with_capacity(targets.len() + entry.len());
                for t in targets {
                    push_unique(&mut combined, t);
                }
                for existing in entry.drain(..) {
                    push_unique(&mut combined, existing);
                }
                *entry = combined;
            }
            EditMode::Append => {
                for t in targets {
                    push_unique(entry, t);
                }
            }
        }
    }
}

impl FontconfigEnv {
    #[cfg(all(unix, not(target_os = "macos")))]
    fn from_process() -> Self {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from);
        let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from);
        let fontconfig_file = std::env::var_os("FONTCONFIG_FILE").filter(|v| !v.is_empty()).map(PathBuf::from);
        let fontconfig_path = std::env::var_os("FONTCONFIG_PATH")
            .map(|v| std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect())
            .unwrap_or_default();
        Self {
            home,
            xdg_config_home,
            fontconfig_file,
            fontconfig_path,
            default_system_dirs: vec![PathBuf::from("/etc/fonts"), PathBuf::from("/usr/local/etc/fonts")],
        }
    }

    fn xdg_dir(&self) -> Option<PathBuf> {
        self.xdg_config_home.clone().or_else(|| self.home.as_ref().map(|h| h.join(".config")))
    }

    fn user_roots(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(xdg) = self.xdg_dir() {
            out.push(xdg.join("fontconfig/conf.d"));
            out.push(xdg.join("fontconfig/fonts.conf"));
        }
        if let Some(home) = &self.home {
            out.push(home.join(".fonts.conf.d"));
            out.push(home.join(".fonts.conf"));
        }
        out
    }

    fn is_under_user_dir(&self, path: &Path) -> bool {
        self.xdg_dir().is_some_and(|xdg| path.starts_with(xdg.join("fontconfig")))
            || self.home.as_ref().is_some_and(|h| {
                path.starts_with(h.join(".fonts.conf")) || path.starts_with(h.join(".fonts.conf.d")) || path.starts_with(h.join(".config/fontconfig"))
            })
    }
}

fn is_system_config_path(path: &Path) -> bool {
    path.starts_with("/etc/") || path.starts_with("/usr/") || path.starts_with("/nix/") || path.starts_with("/run/host/")
}

fn resolve_include(inc: &IncludeDirective, base_dir: Option<&Path>, env: &FontconfigEnv, parent_is_user: bool) -> Option<(PathBuf, bool)> {
    let raw = inc.path.trim();
    if raw.is_empty() {
        return None;
    }
    if inc.prefix.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("xdg")) {
        return Some((env.xdg_dir()?.join(raw), true));
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return Some((env.home.as_ref()?.join(rest), true));
    }
    if raw == "~" {
        return Some((env.home.clone()?, true));
    }
    let path = Path::new(raw);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else if inc.prefix.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("default")) {
        env.fontconfig_path.first().or_else(|| env.default_system_dirs.first()).map(|d| d.join(path)).or_else(|| base_dir.map(|b| b.join(path)))?
    } else {
        base_dir?.join(path)
    };
    let is_user = parent_is_user || env.is_under_user_dir(&resolved);
    Some((resolved, is_user))
}

fn parse_include(reader: &mut Reader<&[u8]>, start: &BytesStart<'_>) -> Option<IncludeDirective> {
    let prefix = attr_value(start, b"prefix");
    let path = read_element_text(reader)?;
    Some(IncludeDirective { path, prefix })
}

/// Parse a `<test ...>` child of `<match>`. Returns `Some(families)` only for unconditional
/// equality tests on `family` (e.g. `<test name="family"><string>Foo</string></test>`).
fn parse_family_test(reader: &mut Reader<&[u8]>, start: &BytesStart<'_>) -> Option<Vec<String>> {
    let name_ok = attr_value(start, b"name").is_some_and(|n| n.eq_ignore_ascii_case("family"));
    let compare_ok = attr_value(start, b"compare").is_none_or(|c| c.eq_ignore_ascii_case("eq"));
    let strings = collect_direct_strings(reader);
    if !name_ok || !compare_ok || strings.is_empty() {
        return None;
    }
    Some(strings)
}

/// Parse an `<edit ...>` child of `<match>`. Returns `Some((mode, families))` for `family` edits
/// with concrete `<string>` values.
fn parse_family_edit(reader: &mut Reader<&[u8]>, start: &BytesStart<'_>) -> Option<(EditMode, Vec<String>)> {
    let name_ok = attr_value(start, b"name").is_some_and(|n| n.eq_ignore_ascii_case("family"));
    let mode = match attr_value(start, b"mode").as_deref() {
        None | Some("assign") | Some("assign_replace") => Some(EditMode::Assign),
        Some("prepend") | Some("prepend_first") => Some(EditMode::Prepend),
        Some("append") | Some("append_last") => Some(EditMode::Append),
        _ => None,
    };
    let strings = collect_direct_strings(reader);
    let mode = mode?;
    if !name_ok || strings.is_empty() {
        return None;
    }
    Some((mode, strings))
}

/// Read direct `<string>...</string>` children of the current element until its matching end tag.
fn collect_direct_strings(reader: &mut Reader<&[u8]>) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 1usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if depth == 1 && e.local_name().as_ref() == b"string" {
                    if let Some(text) = read_element_text(reader) {
                        out.push(text);
                    }
                    continue;
                }
                depth += 1;
            }
            Ok(Event::End(_)) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// Read the text inside the current leaf element until its matching end tag.
fn read_element_text(reader: &mut Reader<&[u8]>) -> Option<String> {
    let mut out = String::new();
    let mut depth = 1usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(_)) => depth += 1,
            Ok(Event::End(_)) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            Ok(Event::Text(t)) if depth == 1 => {
                if let Ok(decoded) = t.decode() {
                    out.push_str(&decoded);
                }
            }
            Ok(Event::GeneralRef(r)) if depth == 1 => {
                if let Some(ch) = resolve_xml_entity(&r) {
                    out.push(ch);
                }
            }
            Ok(Event::CData(c)) if depth == 1 => {
                if let Ok(s) = std::str::from_utf8(&c) {
                    out.push_str(s);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn resolve_xml_entity(r: &quick_xml::events::BytesRef<'_>) -> Option<char> {
    let name = r.decode().ok()?;
    match name.as_ref() {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => r.resolve_char_ref().ok().flatten(),
    }
}

fn attr_value(e: &BytesStart<'_>, name: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok())
        .map(|v| v.trim().to_string())
}

fn normalize_key(family: &str) -> String {
    family.trim().to_ascii_lowercase()
}

fn is_generic_family(family: &str) -> bool {
    let lower = family.trim().to_ascii_lowercase();
    GENERIC_FAMILIES.contains(&lower.as_str())
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.iter().any(|existing| existing.eq_ignore_ascii_case(&value)) {
        list.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_alias_accept_prefer_and_ignores_generic_defaults() {
        let xml = r#"
        <?xml version="1.0"?>
        <!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
        <fontconfig>
          <!-- User lookalike alias from issue #10573 -->
          <alias binding="same">
            <family>Arial Nova Cond</family>
            <accept><family>Liberation Sans Narrow</family></accept>
          </alias>
          <alias>
            <family>Brand Sans</family>
            <prefer><family>Inter</family></prefer>
            <accept><family>Liberation Sans</family></accept>
            <default><family>sans-serif</family></default>
          </alias>
          <alias>
            <family>Georgia</family>
            <default><family>serif</family></default>
          </alias>
          <alias>
            <family>sans-serif</family>
            <prefer><family>DejaVu Sans</family></prefer>
          </alias>
        </fontconfig>
        "#;
        let mut fc = FontconfigAliases::default();
        fc.parse_xml(xml, true);
        assert_eq!(fc.resolve_user("Arial Nova Cond", |f| f == "Liberation Sans Narrow").as_deref(), Some("Liberation Sans Narrow"));
        assert_eq!(fc.resolve_user("arial nova cond", |f| f == "Liberation Sans Narrow").as_deref(), Some("Liberation Sans Narrow"));
        // `<prefer>` comes before `<accept>`.
        assert_eq!(fc.resolve_user("Brand Sans", |f| f == "Inter" || f == "Liberation Sans").as_deref(), Some("Inter"));
        assert_eq!(fc.resolve_user("Brand Sans", |f| f == "Liberation Sans").as_deref(), Some("Liberation Sans"));
        // Generic `<default><family>serif</family></default>` and `<family>sans-serif</family>` do not create aliases.
        assert_eq!(fc.resolve_user("Georgia", |_| true), None);
        assert_eq!(fc.resolve_user("sans-serif", |_| true), None);
    }

    #[test]
    fn parses_pattern_match_and_skips_conditional_or_non_pattern_rules() {
        let xml = r#"
        <fontconfig>
          <match target="pattern">
            <test qual="any" name="family" compare="eq"><string>Corp Cond</string></test>
            <edit name="family" mode="assign" binding="same"><string>Liberation Sans Narrow</string></edit>
          </match>
          <match target="pattern">
            <test qual="all" name="family" compare="not_eq"><string>sans-serif</string></test>
            <edit name="family" mode="append_last"><string>DejaVu Sans</string></edit>
          </match>
          <match target="pattern">
            <test name="lang"><string>ja</string></test>
            <test name="family"><string>MyLatin</string></test>
            <edit name="family" mode="assign"><string>Noto Sans CJK JP</string></edit>
          </match>
          <match target="font">
            <test name="family"><string>HintedFace</string></test>
            <edit name="family" mode="assign"><string>Wrong</string></edit>
          </match>
        </fontconfig>
        "#;
        let mut fc = FontconfigAliases::default();
        fc.parse_xml(xml, true);
        assert_eq!(fc.resolve_user("Corp Cond", |f| f == "Liberation Sans Narrow").as_deref(), Some("Liberation Sans Narrow"));
        assert_eq!(fc.resolve_user("MyLatin", |_| true), None, "lang-conditional match is skipped");
        assert_eq!(fc.resolve_user("HintedFace", |_| true), None, "target=font match is skipped");
    }

    #[test]
    fn follows_chains_and_stops_on_cycles() {
        let xml = r#"
        <fontconfig>
          <alias><family>A</family><accept><family>B</family></accept></alias>
          <alias><family>B</family><accept><family>C</family></accept></alias>
          <alias><family>Cycle1</family><accept><family>Cycle2</family></accept></alias>
          <alias><family>Cycle2</family><accept><family>Cycle1</family></accept></alias>
        </fontconfig>
        "#;
        let mut fc = FontconfigAliases::default();
        fc.parse_xml(xml, true);
        assert_eq!(fc.resolve_user("A", |f| f == "C").as_deref(), Some("C"));
        assert_eq!(fc.resolve_user("Cycle1", |f| f == "Installed").as_deref(), None);
    }

    #[test]
    fn loads_system_and_user_conf_dirs_in_order() {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("wc-fc-test-{}-{unique}", std::process::id()));
        let sys_conf_d = root.join("etc/fonts/conf.d");
        let user_conf_d = root.join("home/.config/fontconfig/conf.d");
        std::fs::create_dir_all(&sys_conf_d).unwrap();
        std::fs::create_dir_all(&user_conf_d).unwrap();

        std::fs::write(
            root.join("etc/fonts/fonts.conf"),
            r#"<fontconfig>
              <include ignore_missing="yes">conf.d</include>
              <include ignore_missing="yes" prefix="xdg">fontconfig/conf.d</include>
            </fontconfig>"#,
        )
        .unwrap();
        std::fs::write(
            sys_conf_d.join("30-metric.conf"),
            r#"<fontconfig>
              <alias><family>SysOnly</family><accept><family>Liberation Sans Narrow</family></accept></alias>
              <alias><family>Overridden</family><accept><family>Liberation Sans</family></accept></alias>
            </fontconfig>"#,
        )
        .unwrap();
        // Files not starting with a digit are ignored per FcConfigParseAndLoadDir.
        std::fs::write(
            sys_conf_d.join("README.conf"),
            r#"<fontconfig><alias><family>Ignored</family><accept><family>Liberation Sans</family></accept></alias></fontconfig>"#,
        )
        .unwrap();
        std::fs::write(
            user_conf_d.join("60-arial-nova-lookalike.conf"),
            r#"<fontconfig>
              <alias binding="same">
                <family>Overridden</family>
                <accept><family>Liberation Sans Narrow</family></accept>
              </alias>
            </fontconfig>"#,
        )
        .unwrap();

        let env = FontconfigEnv {
            home: Some(root.join("home")),
            xdg_config_home: None,
            fontconfig_file: None,
            fontconfig_path: vec![root.join("etc/fonts")],
            default_system_dirs: Vec::new(),
        };
        let fc = FontconfigAliases::load_with_env(&env);
        assert_eq!(fc.resolve_system("SysOnly", |f| f == "Liberation Sans Narrow").as_deref(), Some("Liberation Sans Narrow"));
        assert_eq!(fc.resolve_user("SysOnly", |_| true), None);
        assert_eq!(fc.resolve_user("Overridden", |f| f == "Liberation Sans Narrow").as_deref(), Some("Liberation Sans Narrow"));
        assert_eq!(fc.resolve_system("Ignored", |_| true), None);
        let _ = std::fs::remove_dir_all(root);
    }
}
