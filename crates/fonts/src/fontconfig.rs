//! Fontconfig XML alias reader (Linux/BSD): parses `<alias>` and `<match target="pattern">`
//! rules once from system and user fontconfig configuration files so missing document fonts
//! honour the user's (and system's) configured family aliases without spawning a subprocess per
//! lookup.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

/// Maximum `<include>` nesting depth (guards against cyclic configs).
const MAX_INCLUDE_DEPTH: usize = 8;
/// Maximum number of `.conf` files read across the whole fontconfig tree.
const MAX_FILES: usize = 256;
/// Maximum size of a single `.conf` file read (1 MiB).
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Maximum number of family entries retained while evaluating rules for one query.
const MAX_CANDIDATE_FAMILIES: usize = 64;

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

/// Concrete family substitution rules parsed from fontconfig XML files in document + `<include>`
/// order, tagged by source so explicit user rules (`~/.config/fontconfig/`, `~/.fonts.conf*`)
/// take precedence over distro rules (`/etc/fonts/conf.d/`).
#[derive(Clone, Debug, Default)]
pub(crate) struct FontconfigAliases {
    rules: Vec<FamilyRule>,
    /// Lowercased source family names referenced by any user rule (O(1) fast-reject).
    user_sources: HashSet<String>,
    /// Lowercased source family names referenced by any system rule (O(1) fast-reject).
    system_sources: HashSet<String>,
}

/// One `<alias>` or unconditional `<match target="pattern">` rule on `family`.
#[derive(Clone, Debug)]
struct FamilyRule {
    qual: TestQual,
    sources: Vec<String>,
    edits: Vec<(EditMode, Vec<String>)>,
    is_user: bool,
}

/// Fontconfig `<test name="family" qual="...">` qualifier semantics (`fccfg.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestQual {
    /// Any family in the pattern matches (default).
    Any,
    /// Every family in the pattern must match.
    All,
    /// Only the first family in the pattern is tested.
    First,
    /// Any family after the first matches.
    NotFirst,
}

/// One `<include>` directive encountered in a fontconfig XML file.
#[derive(Debug, PartialEq, Eq)]
struct IncludeDirective {
    path: String,
    prefix: Option<String>,
}

/// Ordered items produced while parsing one fontconfig XML file so `<include>` directives are
/// processed strictly in place at their document position.
enum ConfigItem {
    Rule(FamilyRule),
    Include(IncludeDirective),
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

/// Fontconfig `<edit name="family" mode="...">` semantics (`fonts-conf(5)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditMode {
    /// Replaces the matched family entry in place.
    Assign,
    /// Replaces the entire family list.
    AssignReplace,
    /// Inserts immediately before the matched family entry (`<alias><prefer>`).
    Prepend,
    /// Inserts at index 0 (front of the family list).
    PrependFirst,
    /// Inserts immediately after the matched family entry (`<alias><accept>`).
    Append,
    /// Appends at the end of the family list (`<alias><default>`).
    AppendLast,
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
            if let Some(resolved) = resolve_fontconfig_file(file, env) {
                let is_user = env.is_under_user_dir(&resolved) || !is_system_config_path(&resolved);
                aliases.load_path(&resolved, is_user, env, 0, &mut state);
            }
            return aliases;
        }
        let system_dirs = env.search_dirs();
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
        for item in parse_xml_items(xml, is_user) {
            if let ConfigItem::Rule(rule) = item {
                fc.push_rule(rule);
            }
        }
        fc
    }

    /// Resolve a user-configured alias for `family` to the first installed family found by
    /// evaluating user rules in document order (then chaining newly introduced candidates through
    /// system rules if none of the direct user candidates is installed).
    pub(crate) fn resolve_user(&self, family: &str, has_family: impl Fn(&str) -> bool) -> Option<String> {
        self.reachable_targets(family, true).into_iter().find(|cand| has_family(cand))
    }

    /// Resolve a system-configured alias for `family` to the first installed family.
    pub(crate) fn resolve_system(&self, family: &str, has_family: impl Fn(&str) -> bool) -> Option<String> {
        self.reachable_targets(family, false).into_iter().find(|cand| has_family(cand))
    }

    /// Concrete alias targets produced for `family` by evaluating user rules (with optional system
    /// rule chaining for targets they introduce) or system rules alone, in Fontconfig order.
    pub(crate) fn reachable_targets(&self, family: &str, user_only: bool) -> Vec<String> {
        let key = normalize_key(family);
        if key.is_empty() || is_generic_family(&key) {
            return Vec::new();
        }
        if user_only {
            if !self.user_sources.contains(&key) {
                return Vec::new();
            }
            let direct = self.evaluate_rules(family.trim(), true);
            if direct.is_empty() {
                return Vec::new();
            }
            let mut out = direct.clone();
            // Allow a user alias (e.g. `Corp Cond -> Arial Narrow`) to chain through system rules
            // (`Arial Narrow -> Liberation Sans Narrow`) after direct user targets.
            for cand in &direct {
                if self.system_sources.contains(&normalize_key(cand)) {
                    for chained in self.evaluate_rules(cand, false) {
                        if !chained.eq_ignore_ascii_case(family.trim()) {
                            push_unique(&mut out, chained);
                        }
                    }
                }
            }
            return out;
        }
        if !self.system_sources.contains(&key) {
            return Vec::new();
        }
        self.evaluate_rules(family.trim(), false)
    }

    fn evaluate_rules(&self, family: &str, is_user: bool) -> Vec<String> {
        let mut families = vec![family.to_string()];
        let mut matched_any = false;
        for rule in self.rules.iter().filter(|r| r.is_user == is_user) {
            if apply_rule(&mut families, rule) {
                matched_any = true;
            }
        }
        if !matched_any {
            return Vec::new();
        }
        let mut out = Vec::new();
        for cand in families {
            if !cand.eq_ignore_ascii_case(family) && !is_generic_family(&cand) {
                push_unique(&mut out, cand);
            }
        }
        out
    }

    fn push_rule(&mut self, rule: FamilyRule) {
        let index = if rule.is_user { &mut self.user_sources } else { &mut self.system_sources };
        for s in &rule.sources {
            index.insert(s.clone());
        }
        self.rules.push(rule);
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
        let base_dir = path.parent();
        for item in parse_xml_items(&xml, is_user) {
            match item {
                ConfigItem::Rule(rule) => self.push_rule(rule),
                ConfigItem::Include(inc) => {
                    if let Some((target, child_is_user)) = resolve_include(&inc, base_dir, env, is_user) {
                        self.load_path(&target, child_is_user, env, depth + 1, state);
                    }
                }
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
}

/// Apply one rule to `families` using Fontconfig's `FcConfigSubstituteWithPat` edit semantics.
/// Returns whether the rule matched the current `families` list.
fn apply_rule(families: &mut Vec<String>, rule: &FamilyRule) -> bool {
    let matches_source = |f: &String| rule.sources.iter().any(|s| s.eq_ignore_ascii_case(f));
    let matched_idx = match rule.qual {
        TestQual::Any => families.iter().position(matches_source),
        TestQual::All => (!families.is_empty() && families.iter().all(matches_source)).then_some(0),
        TestQual::First => families.first().is_some_and(matches_source).then_some(0),
        TestQual::NotFirst => families.iter().enumerate().skip(1).find(|(_, f)| matches_source(f)).map(|(i, _)| i),
    };
    let Some(matched_idx) = matched_idx else {
        return false;
    };
    let mut idx = Some(matched_idx);
    let matched_name = families[matched_idx].clone();
    for (mode, raw_targets) in &rule.edits {
        match mode {
            EditMode::Assign => {
                if let Some(pos) = idx {
                    if pos < families.len() {
                        let limit = MAX_CANDIDATE_FAMILIES.saturating_sub(pos);
                        let targets = take_targets(raw_targets, None, limit);
                        if !targets.is_empty() {
                            families.splice(pos..=pos, targets);
                        }
                    }
                } else {
                    let targets = take_targets(raw_targets, None, MAX_CANDIDATE_FAMILIES);
                    if !targets.is_empty() {
                        *families = targets;
                    }
                }
            }
            EditMode::AssignReplace => {
                let targets = take_targets(raw_targets, None, MAX_CANDIDATE_FAMILIES);
                if !targets.is_empty() {
                    *families = targets;
                    // Whole-list replacement clears the matched position in Fontconfig (`fccfg.c`),
                    // so subsequent `append` edits in the same rule append to the end.
                    idx = None;
                }
            }
            EditMode::Prepend => {
                let skip = idx.is_some().then_some(matched_name.as_str());
                let pos = idx.unwrap_or(0);
                let limit = MAX_CANDIDATE_FAMILIES.saturating_sub(pos);
                let targets = take_targets(raw_targets, skip, limit);
                if !targets.is_empty() && pos <= families.len() {
                    let added = targets.len();
                    families.splice(pos..pos, targets);
                    if let Some(p) = idx {
                        idx = Some(p.saturating_add(added));
                    }
                }
            }
            EditMode::PrependFirst => {
                let skip = idx.is_some().then_some(matched_name.as_str());
                let targets = take_targets(raw_targets, skip, MAX_CANDIDATE_FAMILIES);
                if !targets.is_empty() {
                    let added = targets.len();
                    families.splice(0..0, targets);
                    if let Some(p) = idx {
                        idx = Some(p.saturating_add(added));
                    }
                }
            }
            EditMode::Append => {
                let skip = idx.is_some().then_some(matched_name.as_str());
                if let Some(pos) = idx {
                    if pos < families.len() {
                        let at = pos + 1;
                        let limit = MAX_CANDIDATE_FAMILIES.saturating_sub(at);
                        let targets = take_targets(raw_targets, skip, limit);
                        if !targets.is_empty() {
                            families.splice(at..at, targets);
                        }
                    }
                } else {
                    let limit = MAX_CANDIDATE_FAMILIES.saturating_sub(families.len());
                    families.extend(take_targets(raw_targets, None, limit));
                }
            }
            EditMode::AppendLast => {
                let skip = idx.is_some().then_some(matched_name.as_str());
                let limit = MAX_CANDIDATE_FAMILIES.saturating_sub(families.len());
                families.extend(take_targets(raw_targets, skip, limit));
            }
        }
        if families.len() > MAX_CANDIDATE_FAMILIES {
            families.truncate(MAX_CANDIDATE_FAMILIES);
        }
    }
    true
}

/// Copy at most `limit` already-deduplicated targets, optionally skipping `skip_name`.
fn take_targets(raw: &[String], skip_name: Option<&str>, limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(raw.len().min(limit));
    for t in raw {
        if skip_name.is_some_and(|m| t.eq_ignore_ascii_case(m)) {
            continue;
        }
        out.push(t.clone());
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Parse one fontconfig XML document into an ordered list of rules and `<include>` directives.
fn parse_xml_items(xml: &str, is_user: bool) -> Vec<ConfigItem> {
    let mut reader = Reader::from_str(xml);
    // Keep text untrimmed across entity/CDATA boundaries (`A &amp; B` splits into separate events);
    // `read_element_text` trims the assembled value once at the end.
    let mut items = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"alias" => {
                    if let Some(rule) = parse_alias(&mut reader, is_user) {
                        items.push(ConfigItem::Rule(rule));
                    }
                }
                b"match" => {
                    if let Some(rule) = parse_match(&mut reader, &e, is_user) {
                        items.push(ConfigItem::Rule(rule));
                    }
                }
                b"include" => {
                    if let Some(inc) = parse_include(&mut reader, &e) {
                        items.push(ConfigItem::Include(inc));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    items
}

fn parse_alias(reader: &mut Reader<&[u8]>, is_user: bool) -> Option<FamilyRule> {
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
    let edits = [(EditMode::Prepend, prefer), (EditMode::Append, accept), (EditMode::AppendLast, default)];
    build_rule(TestQual::Any, sources, edits, is_user)
}

fn parse_match(reader: &mut Reader<&[u8]>, start: &BytesStart<'_>, is_user: bool) -> Option<FamilyRule> {
    let target = attr_value(start, b"target");
    let is_pattern = target.as_deref().is_none_or(|t| t.eq_ignore_ascii_case("pattern"));
    let mut eligible = is_pattern;
    let mut family_tests = 0usize;
    let mut qual = TestQual::Any;
    let mut sources: Vec<String> = Vec::new();
    let mut edits: Vec<(EditMode, Vec<String>)> = Vec::new();
    let mut depth = 1usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if depth == 1 && eligible {
                    match e.local_name().as_ref() {
                        b"test" => {
                            if let Some((found_qual, found)) = parse_family_test(reader, &e) {
                                family_tests += 1;
                                if family_tests == 1 {
                                    qual = found_qual;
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
        return None;
    }
    build_rule(qual, sources, edits, is_user)
}

fn build_rule(
    qual: TestQual,
    raw_sources: Vec<String>,
    raw_edits: impl IntoIterator<Item = (EditMode, Vec<String>)>,
    is_user: bool,
) -> Option<FamilyRule> {
    let mut sources = Vec::new();
    let mut seen_sources = HashSet::new();
    for s in raw_sources {
        let k = normalize_key(&s);
        if !k.is_empty() && !is_generic_family(&k) && seen_sources.insert(k.clone()) {
            sources.push(k);
        }
    }
    if sources.is_empty() {
        return None;
    }
    // Deduplicate targets in config order and cap per edit at `MAX_CANDIDATE_FAMILIES` during
    // parsing so evaluation is always bounded. Retain generic targets (e.g. `serif`) in the
    // working pattern so an `assign` to a generic removes the source family from subsequent rules;
    // generics are excluded only when emitting final concrete candidates in `evaluate_rules`.
    let edits: Vec<(EditMode, Vec<String>)> = raw_edits
        .into_iter()
        .filter_map(|(mode, targets)| {
            let mut deduped = Vec::new();
            let mut seen = HashSet::new();
            for raw in targets {
                let t = raw.trim();
                if t.is_empty() {
                    continue;
                }
                if seen.insert(t.to_ascii_lowercase()) {
                    deduped.push(t.to_string());
                    if deduped.len() >= MAX_CANDIDATE_FAMILIES {
                        break;
                    }
                }
            }
            (!deduped.is_empty()).then_some((mode, deduped))
        })
        .collect();
    if edits.is_empty() {
        return None;
    }
    Some(FamilyRule { qual, sources, edits, is_user })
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

    fn search_dirs(&self) -> &[PathBuf] {
        if self.fontconfig_path.is_empty() { &self.default_system_dirs } else { &self.fontconfig_path }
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

/// Resolve `FONTCONFIG_FILE` per Fontconfig's `FcConfigFilename`: expand `~/...`, keep absolute
/// paths as-is, and search `FONTCONFIG_PATH` (or the default system config directories) for
/// relative names before falling back to the path as given.
fn resolve_fontconfig_file(file: &Path, env: &FontconfigEnv) -> Option<PathBuf> {
    if file.as_os_str().is_empty() {
        return None;
    }
    if let Some(s) = file.to_str() {
        if let Some(rest) = s.strip_prefix("~/") {
            return Some(env.home.as_ref()?.join(rest));
        }
        if s == "~" {
            return env.home.clone();
        }
    }
    if file.is_absolute() {
        return Some(file.to_path_buf());
    }
    for dir in env.search_dirs() {
        let candidate = dir.join(file);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    Some(file.to_path_buf())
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
    } else if inc.prefix.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("relative")) {
        base_dir?.join(path)
    } else if inc.prefix.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("default")) {
        env.search_dirs()
            .iter()
            .map(|d| d.join(path))
            .find(|p| p.exists())
            .or_else(|| base_dir.map(|b| b.join(path)).filter(|p| p.exists()))
            .or_else(|| env.search_dirs().first().map(|d| d.join(path)))
            .or_else(|| base_dir.map(|b| b.join(path)))?
    } else {
        // Per Fontconfig (`fcxml.c`), a relative `<include>` without `prefix="relative"` resolves
        // against the parent directory or the configuration search path (`FONTCONFIG_PATH` /
        // default system directories).
        base_dir
            .map(|b| b.join(path))
            .filter(|p| p.exists())
            .or_else(|| env.search_dirs().iter().map(|d| d.join(path)).find(|p| p.exists()))
            .or_else(|| base_dir.map(|b| b.join(path)))?
    };
    let is_user = parent_is_user || env.is_under_user_dir(&resolved);
    Some((resolved, is_user))
}

fn parse_include(reader: &mut Reader<&[u8]>, start: &BytesStart<'_>) -> Option<IncludeDirective> {
    let prefix = attr_value(start, b"prefix");
    let path = read_element_text(reader)?;
    Some(IncludeDirective { path, prefix })
}

/// Parse a `<test ...>` child of `<match>`. Returns `Some((qual, families))` only for
/// unconditional equality tests on `family` (e.g. `<test name="family"><string>Foo</string></test>`).
fn parse_family_test(reader: &mut Reader<&[u8]>, start: &BytesStart<'_>) -> Option<(TestQual, Vec<String>)> {
    let name_ok = attr_value(start, b"name").is_some_and(|n| n.eq_ignore_ascii_case("family"));
    let compare_ok = attr_value(start, b"compare").is_none_or(|c| c.eq_ignore_ascii_case("eq"));
    let qual = match attr_value(start, b"qual").as_deref() {
        None | Some("any") => Some(TestQual::Any),
        Some("all") => Some(TestQual::All),
        Some("first") => Some(TestQual::First),
        Some("not_first") => Some(TestQual::NotFirst),
        _ => None,
    };
    let strings = collect_direct_strings(reader);
    let qual = qual?;
    if !name_ok || !compare_ok || strings.is_empty() {
        return None;
    }
    Some((qual, strings))
}

/// Parse an `<edit ...>` child of `<match>`. Returns `Some((mode, families))` for `family` edits
/// with concrete `<string>` values.
fn parse_family_edit(reader: &mut Reader<&[u8]>, start: &BytesStart<'_>) -> Option<(EditMode, Vec<String>)> {
    let name_ok = attr_value(start, b"name").is_some_and(|n| n.eq_ignore_ascii_case("family"));
    let mode = match attr_value(start, b"mode").as_deref() {
        None | Some("assign") => Some(EditMode::Assign),
        Some("assign_replace") => Some(EditMode::AssignReplace),
        Some("prepend") => Some(EditMode::Prepend),
        Some("prepend_first") => Some(EditMode::PrependFirst),
        Some("append") => Some(EditMode::Append),
        Some("append_last") => Some(EditMode::AppendLast),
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

    fn temp_root(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("wc-fc-{tag}-{}-{unique}", std::process::id()))
    }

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
        let fc = FontconfigAliases::from_xml(xml, true);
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
    fn preserves_spaces_around_entities_and_cdata_in_family_names() {
        let xml = r#"
        <fontconfig>
          <alias>
            <family>  A &amp; B  </family>
            <accept><family>  C <![CDATA[&]]> D  </family></accept>
          </alias>
        </fontconfig>
        "#;
        let fc = FontconfigAliases::from_xml(xml, true);
        assert_eq!(fc.resolve_user("A & B", |f| f == "C & D").as_deref(), Some("C & D"));
        assert_eq!(fc.resolve_user("A&B", |_| true), None);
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
        let fc = FontconfigAliases::from_xml(xml, true);
        assert_eq!(fc.resolve_user("Corp Cond", |f| f == "Liberation Sans Narrow").as_deref(), Some("Liberation Sans Narrow"));
        assert_eq!(fc.resolve_user("MyLatin", |_| true), None, "lang-conditional match is skipped");
        assert_eq!(fc.resolve_user("HintedFace", |_| true), None, "target=font match is skipped");
    }

    #[test]
    fn sequential_assign_matches_evaluate_against_updated_family_state() {
        // First assign removes `Brand Sans` from the pattern, so a later match on `Brand Sans`
        // does not fire, while a later match on `Inter` does.
        let xml = r#"
        <fontconfig>
          <match target="pattern">
            <test name="family"><string>Brand Sans</string></test>
            <edit name="family" mode="assign"><string>Inter</string></edit>
          </match>
          <match target="pattern">
            <test name="family"><string>Brand Sans</string></test>
            <edit name="family" mode="assign"><string>Source Serif 4</string></edit>
          </match>
          <match target="pattern">
            <test name="family"><string>Chain Start</string></test>
            <edit name="family" mode="assign"><string>Chain Mid</string></edit>
          </match>
          <match target="pattern">
            <test name="family"><string>Chain Mid</string></test>
            <edit name="family" mode="assign"><string>Liberation Sans Narrow</string></edit>
          </match>
        </fontconfig>
        "#;
        let fc = FontconfigAliases::from_xml(xml, true);
        assert_eq!(fc.resolve_user("Brand Sans", |f| f == "Inter" || f == "Source Serif 4").as_deref(), Some("Inter"));
        assert_eq!(fc.reachable_targets("Brand Sans", true), vec!["Inter"]);
        assert_eq!(fc.resolve_user("Chain Start", |f| f == "Liberation Sans Narrow").as_deref(), Some("Liberation Sans Narrow"));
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
        let fc = FontconfigAliases::from_xml(xml, true);
        assert_eq!(fc.resolve_user("A", |f| f == "C").as_deref(), Some("C"));
        assert_eq!(fc.resolve_user("Cycle1", |f| f == "Installed").as_deref(), None);
    }

    #[test]
    fn processes_includes_in_place_at_document_position() {
        let root = temp_root("include-order");
        let conf_d = root.join("conf.d");
        std::fs::create_dir_all(&conf_d).unwrap();

        // Included rule prefers `Source Serif 4` and accepts `Source Sans 3`.
        std::fs::write(
            conf_d.join("10-inc.conf"),
            r#"<fontconfig>
              <alias><family>Brand Prefer</family><prefer><family>Source Serif 4</family></prefer></alias>
              <alias><family>Brand Accept</family><accept><family>Source Sans 3</family></accept></alias>
              <match target="pattern">
                <test name="family"><string>Brand PrependFirst</string></test>
                <edit name="family" mode="prepend_first"><string>Source Serif 4</string></edit>
              </match>
            </fontconfig>"#,
        )
        .unwrap();

        // Parent has `<include>` FIRST, then its own rules AFTER `<include>`:
        // - For `Brand Prefer` (`mode="prepend"`, before matched element): included rule ran first
        //   (`["Source Serif 4", "Brand Prefer"]`), then parent inserts `Inter` before `Brand Prefer`
        //   (`["Source Serif 4", "Inter", "Brand Prefer"]`).
        // - For `Brand Accept` (`mode="append"`, right after matched element): included rule ran first
        //   (`["Brand Accept", "Source Sans 3"]`), then parent inserts `Inter` right after `Brand Accept`
        //   (`["Brand Accept", "Inter", "Source Sans 3"]`), so `Inter` wins.
        // - For `Brand PrependFirst` (`mode="prepend_first"`, at index 0): parent ran after include, so `Inter` wins.
        std::fs::write(
            root.join("fonts.conf"),
            r#"<fontconfig>
              <include>conf.d</include>
              <alias><family>Brand Prefer</family><prefer><family>Inter</family></prefer></alias>
              <alias><family>Brand Accept</family><accept><family>Inter</family></accept></alias>
              <match target="pattern">
                <test name="family"><string>Brand PrependFirst</string></test>
                <edit name="family" mode="prepend_first"><string>Inter</string></edit>
              </match>
            </fontconfig>"#,
        )
        .unwrap();

        let env = FontconfigEnv { fontconfig_file: Some(root.join("fonts.conf")), ..Default::default() };
        let fc = FontconfigAliases::load_with_env(&env);
        assert_eq!(fc.reachable_targets("Brand Prefer", true), vec!["Source Serif 4", "Inter"]);
        assert_eq!(fc.reachable_targets("Brand Accept", true), vec!["Inter", "Source Sans 3"]);
        assert_eq!(fc.reachable_targets("Brand PrependFirst", true), vec!["Inter", "Source Serif 4"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn resolves_relative_fontconfig_file_via_fontconfig_path() {
        let root = temp_root("rel-file");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("custom.conf"),
            r#"<fontconfig>
              <alias binding="same">
                <family>Relative Root Font</family>
                <accept><family>Liberation Sans Narrow</family></accept>
              </alias>
            </fontconfig>"#,
        )
        .unwrap();

        let env = FontconfigEnv { fontconfig_file: Some(PathBuf::from("custom.conf")), fontconfig_path: vec![root.clone()], ..Default::default() };
        let fc = FontconfigAliases::load_with_env(&env);
        assert_eq!(fc.resolve_user("Relative Root Font", |f| f == "Liberation Sans Narrow").as_deref(), Some("Liberation Sans Narrow"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn honors_test_qualifiers_assign_replace_append_generic_assign_and_search_path_includes() {
        // 1. `qual="all"` must fail once a prior rule prepended `Inter` ahead of `Brand Sans`.
        let qual_xml = r#"
        <fontconfig>
          <alias><family>Brand Sans</family><prefer><family>Inter</family></prefer></alias>
          <match target="pattern">
            <test name="family" qual="all"><string>Brand Sans</string></test>
            <edit name="family" mode="assign_replace"><string>Source Serif 4</string></edit>
          </match>
        </fontconfig>
        "#;
        let fc = FontconfigAliases::from_xml(qual_xml, true);
        assert_eq!(fc.resolve_user("Brand Sans", |f| f == "Inter" || f == "Source Serif 4").as_deref(), Some("Inter"));

        // 2. `assign_replace` clears the matched position so a following `append` in the same
        //    rule goes at the end (`[Missing One, Inter, Source Serif 4]`).
        let replace_xml = r#"
        <fontconfig>
          <match target="pattern">
            <test name="family"><string>Brand Replace</string></test>
            <edit name="family" mode="assign_replace">
              <string>Missing One</string>
              <string>Inter</string>
            </edit>
            <edit name="family" mode="append">
              <string>Source Serif 4</string>
            </edit>
          </match>
        </fontconfig>
        "#;
        let fc = FontconfigAliases::from_xml(replace_xml, true);
        assert_eq!(fc.reachable_targets("Brand Replace", true), vec!["Missing One", "Inter", "Source Serif 4"]);
        assert_eq!(fc.resolve_user("Brand Replace", |f| f == "Inter" || f == "Source Serif 4").as_deref(), Some("Inter"));

        // 2b. `assign_replace` followed by `assign` in the same rule replaces the whole list once
        //     the matched position has been cleared (`libfontconfig` semantics).
        let replace_assign_xml = r#"
        <fontconfig>
          <match target="pattern">
            <test name="family"><string>Brand Replace Assign</string></test>
            <edit name="family" mode="assign_replace"><string>Inter</string></edit>
            <edit name="family" mode="assign"><string>Source Serif 4</string></edit>
          </match>
        </fontconfig>
        "#;
        let fc = FontconfigAliases::from_xml(replace_assign_xml, true);
        assert_eq!(fc.reachable_targets("Brand Replace Assign", true), vec!["Source Serif 4"]);
        assert_eq!(fc.resolve_user("Brand Replace Assign", |f| f == "Inter" || f == "Source Serif 4").as_deref(), Some("Source Serif 4"));

        // 3. Assigning a generic (`serif`) removes `Brand Sans` from the pattern so a later match
        //    on `Brand Sans` does not fire; generic-only defaults still emit no concrete target.
        let generic_xml = r#"
        <fontconfig>
          <alias><family>Brand Generic</family><accept><family>Inter</family></accept></alias>
          <match target="pattern">
            <test name="family"><string>Brand Generic</string></test>
            <edit name="family" mode="assign"><string>serif</string></edit>
          </match>
          <match target="pattern">
            <test name="family"><string>Brand Generic</string></test>
            <edit name="family" mode="assign_replace"><string>Source Serif 4</string></edit>
          </match>
          <alias><family>Generic Only</family><default><family>sans-serif</family></default></alias>
        </fontconfig>
        "#;
        let fc = FontconfigAliases::from_xml(generic_xml, true);
        assert_eq!(fc.reachable_targets("Brand Generic", true), vec!["Inter"]);
        assert_eq!(fc.reachable_targets("Generic Only", true), Vec::<String>::new());

        // 4. Relative `<include>` falls back to `FONTCONFIG_PATH` when absent from parent dir.
        let root = temp_root("rel-include");
        let custom = root.join("custom");
        let shared = root.join("shared");
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(custom.join("fonts.conf"), r#"<fontconfig><include>extra.conf</include></fontconfig>"#).unwrap();
        std::fs::write(
            shared.join("extra.conf"),
            r#"<fontconfig><alias><family>Shared Alias</family><accept><family>Liberation Sans Narrow</family></accept></alias></fontconfig>"#,
        )
        .unwrap();
        let env = FontconfigEnv { fontconfig_file: Some(custom.join("fonts.conf")), fontconfig_path: vec![shared], ..Default::default() };
        let fc = FontconfigAliases::load_with_env(&env);
        assert_eq!(fc.resolve_user("Shared Alias", |f| f == "Liberation Sans Narrow").as_deref(), Some("Liberation Sans Narrow"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn large_target_list_is_deduplicated_and_bounded_during_parsing() {
        let mut xml = String::from("<fontconfig><alias><family>HugeAlias</family><accept>");
        for i in 0..2000 {
            xml.push_str(&format!("<family>F{i}</family>"));
        }
        xml.push_str("</accept></alias></fontconfig>");
        let fc = FontconfigAliases::from_xml(&xml, true);
        assert_eq!(fc.rules.len(), 1);
        assert_eq!(fc.rules[0].edits[0].1.len(), MAX_CANDIDATE_FAMILIES);
        assert_eq!(fc.resolve_user("HugeAlias", |f| f == "F0").as_deref(), Some("F0"));
    }

    #[test]
    fn loads_system_and_user_conf_dirs_in_order() {
        let root = temp_root("dirs");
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
