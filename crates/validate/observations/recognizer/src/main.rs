//! Closed syntax recognition for the observation gate. Unknown syntax is an error.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod semantics;

use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use quote::{ToTokens, quote};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{self, BufRead, Write},
};
use syn::{
    parse::Parser,
    punctuated::Punctuated,
    visit::{self, Visit},
    *,
};

type Check<T> = std::result::Result<T, String>;

fn tokens(node: &impl ToTokens) -> String {
    fn normalize(stream: TokenStream) -> TokenStream {
        stream
            .into_iter()
            .map(|t| match t {
                TokenTree::Ident(i) => TokenTree::Ident(syn::ext::IdentExt::unraw(&i)),
                TokenTree::Group(g) => TokenTree::Group(Group::new(g.delimiter(), normalize(g.stream()))),
                t => t,
            })
            .collect()
    }
    normalize(node.to_token_stream()).to_string()
}
fn ident(node: &proc_macro2::Ident) -> String {
    node.to_string().trim_start_matches("r#").to_owned()
}
fn bad(kind: &str, node: &impl ToTokens) -> String {
    format!("unrecognized {kind}: {}", tokens(node).chars().take(180).collect::<String>())
}

#[derive(Clone)]
struct Template {
    // Preserve token spelling, including raw identifiers and literal forms, in cache seeds.
    text: String,
    matcher: Vec<TokenTree>,
    body: TokenStream,
}

// No repetition, alternative arms, nested matchers, or non-ident/literal fragments.
// Every accepted template is instantiated and parsed, including unused definitions.
fn template(mac: &Macro) -> Check<Template> {
    let ts: Vec<_> = mac.tokens.clone().into_iter().collect();
    match ts.as_slice() {
        [TokenTree::Group(matcher), TokenTree::Punct(eq), TokenTree::Punct(gt), TokenTree::Group(body), rest @ ..]
            if matcher.delimiter() == Delimiter::Parenthesis
                && eq.as_char() == '='
                && gt.as_char() == '>'
                && body.delimiter() == Delimiter::Brace
                && (rest.is_empty() || matches!(rest, [TokenTree::Punct(p)] if p.as_char() == ';')) =>
        {
            let result = Template { text: mac.tokens.to_string(), matcher: matcher.stream().into_iter().collect(), body: body.stream() };
            let _ = instantiate(&result, None)?;
            Ok(result)
        }
        _ => Err(bad("macro definition", mac)),
    }
}

fn instantiate(template: &Template, args: Option<TokenStream>) -> Check<TokenStream> {
    let mut input = args.map(|a| a.into_iter());
    let mut captures = HashMap::new();
    let mut matcher = template.matcher.iter();
    while let Some(token) = matcher.next() {
        if matches!(token, TokenTree::Punct(p) if p.as_char() == '$') {
            let (Some(TokenTree::Ident(name)), Some(TokenTree::Punct(colon)), Some(TokenTree::Ident(kind))) =
                (matcher.next(), matcher.next(), matcher.next())
            else {
                return Err("unsupported macro matcher".into());
            };
            if colon.as_char() != ':' {
                return Err("unsupported macro fragment".into());
            }
            let dummy: TokenStream = match ident(kind).as_str() {
                "ident" => "AuditPlaceholder".parse(),
                "literal" => "10".parse(),
                _ => return Err("unsupported macro fragment kind".into()),
            }
            .map_err(|e| format!("macro placeholder: {e}"))?;
            let value = if let Some(ref mut args) = input {
                args.next().ok_or("missing macro argument")?
            } else {
                dummy.into_iter().next().ok_or("missing placeholder")?
            };
            let valid = match ident(kind).as_str() {
                "ident" => matches!(value, TokenTree::Ident(_)),
                "literal" => matches!(value, TokenTree::Literal(_)),
                _ => false,
            };
            if !valid || captures.insert(ident(name), value).is_some() {
                return Err("unsupported macro argument".into());
            }
        } else {
            if !matches!(token, TokenTree::Ident(_) | TokenTree::Punct(_)) {
                return Err("unsupported macro matcher token".into());
            }
            if let Some(ref mut args) = input
                && args.next().as_ref().map(tokens) != Some(tokens(token))
            {
                return Err("macro argument mismatch".into());
            }
        }
    }
    if input.is_some_and(|mut a| a.next().is_some()) {
        return Err("extra macro arguments".into());
    }
    substitute(template.body.clone(), &captures)
}

fn substitute(stream: TokenStream, captures: &HashMap<String, TokenTree>) -> Check<TokenStream> {
    let mut out = TokenStream::new();
    let mut input = stream.into_iter();
    while let Some(token) = input.next() {
        match token {
            TokenTree::Punct(p) if p.as_char() == '$' => {
                let Some(TokenTree::Ident(name)) = input.next() else {
                    return Err("unsupported macro substitution".into());
                };
                out.extend([captures.get(&ident(&name)).ok_or("unknown macro capture")?.clone()]);
            }
            TokenTree::Group(g) => out.extend([TokenTree::Group(Group::new(g.delimiter(), substitute(g.stream(), captures)?))]),
            token => out.extend([token]),
        }
    }
    Ok(out)
}

fn derive_identity(path: &Path, names: &semantics::Names) -> Option<String> {
    let resolved = names.resolve(&tokens(path)).replace(' ', "");
    match resolved.as_str() {
        "serde::Serialize" | "serde::Deserialize" => Some(resolved),
        "Debug" | "std::fmt::Debug" | "core::fmt::Debug" => Some("Debug".into()),
        "Clone" | "Copy" | "Default" | "PartialEq" | "Eq" | "PartialOrd" | "Ord" | "Hash" => Some(resolved),
        _ => None,
    }
}
fn field_shape(fields: &Fields, names: &semantics::Names) -> Value {
    json!(
        fields
            .iter()
            .map(|f| json!({
                "name":f.ident.as_ref().map(ident), "type":names.resolve(&tokens(&f.ty)),
                "attributes":f.attrs.iter().filter(|a| !a.path().is_ident("doc")).map(tokens).collect::<Vec<_>>()
            }))
            .collect::<Vec<_>>()
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ModuleSegment {
    name: String,
    path: Option<String>,
}

impl ModuleSegment {
    fn to_json(&self) -> Value {
        match &self.path {
            None => Value::String(self.name.clone()),
            Some(path) => json!({"name": self.name, "path": path}),
        }
    }
}

enum CfgAttrItem {
    Meta(Meta),
    Unsafe(Meta),
}

impl syn::parse::Parse for CfgAttrItem {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        if input.peek(Token![unsafe]) && input.peek2(syn::token::Paren) {
            let _: Token![unsafe] = input.parse()?;
            let content;
            syn::parenthesized!(content in input);
            let meta: Meta = content.parse()?;
            if !content.is_empty() {
                return Err(content.error("unexpected trailing tokens in unsafe attribute"));
            }
            Ok(Self::Unsafe(meta))
        } else {
            Ok(Self::Meta(input.parse()?))
        }
    }
}

struct CfgAttrArgs {
    attrs: Punctuated<CfgAttrItem, Token![,]>,
}

impl syn::parse::Parse for CfgAttrArgs {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        // Parse the cfg predicate separately from the applied attributes so boolean
        // predicates (`true` / `false`) are accepted alongside Meta predicates.
        if input.peek(LitBool) {
            let _: LitBool = input.parse()?;
        } else {
            let _: Meta = input.parse()?;
        }
        let _: Token![,] = input.parse()?;
        let attrs = Punctuated::<CfgAttrItem, Token![,]>::parse_terminated(input)?;
        Ok(Self { attrs })
    }
}

fn attr_mentions_path_in_cfg_attr(meta: &Meta) -> Check<bool> {
    let Meta::List(list) = meta else {
        return Err(bad("cfg_attr attribute", meta));
    };
    let parsed: CfgAttrArgs = syn::parse2(list.tokens.clone()).map_err(|_| bad("cfg_attr attribute", meta))?;
    for nested in &parsed.attrs {
        let (CfgAttrItem::Meta(inner) | CfgAttrItem::Unsafe(inner)) = nested;
        let name = tokens(inner.path());
        if name == "path" {
            return Ok(true);
        }
        if name == "cfg_attr" && attr_mentions_path_in_cfg_attr(inner)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn extract_mod_path(attrs: &[Attribute]) -> Check<Option<String>> {
    let mut found: Option<String> = None;
    for attr in attrs {
        let name = tokens(attr.path());
        if name == "path" {
            let Meta::NameValue(nv) = &attr.meta else {
                return Err(bad("path attribute", attr));
            };
            let Expr::Lit(expr_lit) = &nv.value else {
                return Err(bad("path attribute", attr));
            };
            if !expr_lit.attrs.is_empty() {
                return Err(bad("path attribute", attr));
            }
            let Lit::Str(lit) = &expr_lit.lit else {
                return Err(bad("path attribute", attr));
            };
            if found.replace(lit.value()).is_some() {
                return Err(format!("duplicate path attribute: {}", tokens(attr)));
            }
        } else if name == "cfg_attr" && attr_mentions_path_in_cfg_attr(&attr.meta)? {
            return Err(format!("conditional path attribute is unsupported: {}", tokens(attr)));
        }
    }
    Ok(found)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DirOwnership {
    /// Crate root (`lib.rs`, `main.rs`), `mod.rs`, or a file loaded via a leaf `#[path]` attribute.
    /// Child modules resolve directly from the file's parent directory without appending the stem.
    Owned,
    /// Ordinary non-`mod.rs` file module loaded without a leaf `#[path]` attribute.
    /// Non-`#[path]` child modules resolve under `<parent>/<stem>/`; direct `#[path]` children
    /// resolve relative to `<parent>/`.
    Stem,
}

#[derive(Clone, Debug, Default)]
struct PathTree {
    files: HashSet<String>,
    dirs: HashSet<String>,
}

impl PathTree {
    fn normalize(rel: &str) -> String {
        rel.split('/').filter(|s| !s.is_empty() && *s != ".").collect::<Vec<_>>().join("/")
    }

    fn from_files_and_dirs<'a>(files: impl IntoIterator<Item = &'a str>, dirs: impl IntoIterator<Item = &'a str>) -> Self {
        let mut file_set = HashSet::new();
        let mut dir_set = HashSet::new();
        for file in files {
            let norm = Self::normalize(file);
            if norm.is_empty() {
                continue;
            }
            let parts: Vec<&str> = norm.split('/').collect();
            for depth in 1..parts.len() {
                dir_set.insert(parts[..depth].join("/"));
            }
            file_set.insert(norm);
        }
        for dir in dirs {
            let norm = Self::normalize(dir);
            if norm.is_empty() {
                continue;
            }
            let parts: Vec<&str> = norm.split('/').collect();
            for depth in 1..=parts.len() {
                dir_set.insert(parts[..depth].join("/"));
            }
        }
        Self { files: file_set, dirs: dir_set }
    }

    fn check_dir(&self, path: &str, raw: &str) -> Check<()> {
        if self.files.contains(path) {
            return Err(format!("invalid #[path = {raw:?}]: cannot traverse non-directory '{path}'"));
        }
        if !self.dirs.contains(path) {
            return Err(format!("invalid #[path = {raw:?}]: cannot traverse missing directory '{path}'"));
        }
        Ok(())
    }

    fn check_not_file(&self, path: &str, raw: &str) -> Check<()> {
        if self.files.contains(path) {
            return Err(format!("invalid #[path = {raw:?}]: cannot traverse non-directory '{path}'"));
        }
        Ok(())
    }
}

fn default_file_ownership(file: &str) -> DirOwnership {
    let filename = file.rsplit('/').next().unwrap_or(file);
    if matches!(file, "lib.rs" | "main.rs") || filename == "mod.rs" { DirOwnership::Owned } else { DirOwnership::Stem }
}

fn child_file_ownership(target_file: &str, leaf_has_path: bool) -> DirOwnership {
    let filename = target_file.rsplit('/').next().unwrap_or(target_file);
    if leaf_has_path || filename == "mod.rs" { DirOwnership::Owned } else { DirOwnership::Stem }
}

fn file_base_state(file: &str, ownership: DirOwnership) -> (Vec<String>, Option<String>) {
    let mut parts: Vec<String> = file.split('/').filter(|s| !s.is_empty() && *s != ".").map(str::to_owned).collect();
    let filename = parts.pop().unwrap_or_default();
    let unowned_stem = match ownership {
        DirOwnership::Owned => None,
        DirOwnership::Stem => Some(filename.strip_suffix(".rs").unwrap_or(&filename).to_owned()),
    };
    (parts, unowned_stem)
}

fn validate_relative_path_syntax(raw: &str, is_file: bool) -> Check<()> {
    if raw.contains('\0') {
        return Err(format!("invalid #[path = {raw:?}]: NUL byte is unsupported"));
    }
    if raw.contains('\\') {
        return Err(format!("invalid #[path = {raw:?}]: use '/' path separators"));
    }
    let has_drive_prefix = raw.as_bytes().get(1) == Some(&b':') && raw.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
    if raw.starts_with('/') || has_drive_prefix {
        return Err(format!("invalid #[path = {raw:?}]: absolute paths are unsupported"));
    }
    if is_file && (raw.is_empty() || raw.ends_with('/')) {
        return Err(format!("invalid #[path = {raw:?}]: external module path must name a file, not a directory"));
    }
    let last_raw_seg = raw.split('/').rfind(|s| !s.is_empty());
    if is_file && matches!(last_raw_seg, None | Some("." | "..")) {
        return Err(format!("invalid #[path = {raw:?}]: external module path must name a file, not a directory"));
    }
    Ok(())
}

fn check_relative_path_bounds(depth: &mut usize, raw: &str, is_file: bool) -> Check<()> {
    validate_relative_path_syntax(raw, is_file)?;
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if *depth == 0 {
                return Err(format!("invalid #[path = {raw:?}]: escapes crate source root"));
            }
            *depth -= 1;
        } else {
            *depth += 1;
        }
    }
    if is_file && *depth == 0 {
        return Err(format!("invalid #[path = {raw:?}]: external module path must name a file, not a directory"));
    }
    Ok(())
}

fn validate_inline_dir_syntax(file: &str, inline: &[ModuleSegment]) -> Check<(usize, bool)> {
    // Use the tightest sound upper bound on base depth during single-file parsing; actual
    // directory ownership and `..` directory existence checks run during crate resolution.
    let filename = file.rsplit('/').next().unwrap_or(file);
    let max_ownership = if file == "lib.rs" || filename == "mod.rs" { DirOwnership::Owned } else { DirOwnership::Stem };
    let (parts, unowned_stem) = file_base_state(file, max_ownership);
    let mut depth = parts.len();
    let mut has_stem = unowned_stem.is_some();
    for seg in inline {
        if let Some(raw) = &seg.path {
            check_relative_path_bounds(&mut depth, raw, false)?;
            has_stem = false;
        } else {
            if has_stem {
                depth += 1;
                has_stem = false;
            }
            depth += 1;
        }
    }
    Ok((depth, has_stem))
}

fn validate_module_decl_syntax(file: &str, decl: &[ModuleSegment]) -> Check<()> {
    let Some((leaf, inline)) = decl.split_last() else {
        return Err("empty external module declaration".into());
    };
    let (mut depth, _) = validate_inline_dir_syntax(file, inline)?;
    if let Some(raw) = &leaf.path {
        check_relative_path_bounds(&mut depth, raw, true)?;
    }
    Ok(())
}

fn apply_relative_path(parts: &mut Vec<String>, raw: &str, is_file: bool, tree: Option<&PathTree>) -> Check<()> {
    validate_relative_path_syntax(raw, is_file)?;
    let mut last_raw_seg: Option<&str> = None;
    for seg in raw.split('/') {
        if seg.is_empty() {
            continue;
        }
        last_raw_seg = Some(seg);
        match seg {
            "." => {
                if !parts.is_empty()
                    && let Some(tree) = tree
                {
                    tree.check_not_file(&parts.join("/"), raw)?;
                }
            }
            ".." => {
                if parts.is_empty() {
                    return Err(format!("invalid #[path = {raw:?}]: escapes crate source root"));
                }
                let traversed = parts.join("/");
                match tree {
                    Some(tree) => tree.check_dir(&traversed, raw)?,
                    None => {
                        return Err(format!("invalid #[path = {raw:?}]: cannot verify '..' traversal across '{traversed}' without directory tree"));
                    }
                }
                parts.pop();
            }
            other => {
                if !parts.is_empty()
                    && let Some(tree) = tree
                {
                    tree.check_not_file(&parts.join("/"), raw)?;
                }
                parts.push(other.to_owned());
            }
        }
    }
    if is_file && (parts.is_empty() || matches!(last_raw_seg, None | Some("." | ".."))) {
        return Err(format!("invalid #[path = {raw:?}]: external module path must name a file, not a directory"));
    }
    Ok(())
}

fn resolve_inline_dir(
    file: &str,
    ownership: DirOwnership,
    inline: &[ModuleSegment],
    tree: Option<&PathTree>,
) -> Check<(Vec<String>, Option<String>)> {
    let (mut parts, mut unowned_stem) = file_base_state(file, ownership);
    for seg in inline {
        if let Some(raw) = &seg.path {
            apply_relative_path(&mut parts, raw, false, tree)?;
            unowned_stem = None;
        } else {
            if let Some(stem) = unowned_stem.take() {
                parts.push(stem);
            }
            parts.push(seg.name.clone());
        }
    }
    Ok((parts, unowned_stem))
}

fn resolve_module_candidates(file: &str, ownership: DirOwnership, decl: &[ModuleSegment], tree: Option<&PathTree>) -> Check<Vec<String>> {
    let Some((leaf, inline)) = decl.split_last() else {
        return Err("empty external module declaration".into());
    };
    let (mut parts, unowned_stem) = resolve_inline_dir(file, ownership, inline, tree)?;
    if let Some(raw) = &leaf.path {
        apply_relative_path(&mut parts, raw, true, tree)?;
        return Ok(vec![parts.join("/")]);
    }
    if let Some(stem) = unowned_stem {
        parts.push(stem);
    }
    let mut file_parts = parts.clone();
    file_parts.push(format!("{}.rs", leaf.name));
    parts.push(leaf.name.clone());
    parts.push("mod.rs".into());
    Ok(vec![file_parts.join("/"), parts.join("/")])
}

fn parse_module_segments_json(value: &Value) -> Check<Vec<ModuleSegment>> {
    let items = value.as_array().ok_or("malformed module declaration")?;
    if items.is_empty() {
        return Err("empty external module declaration".into());
    }
    let mut segments = Vec::with_capacity(items.len());
    for item in items {
        if let Some(name) = item.as_str() {
            segments.push(ModuleSegment { name: name.to_owned(), path: None });
        } else if let Some(obj) = item.as_object() {
            let name = obj.get("name").and_then(Value::as_str).ok_or("malformed module segment")?;
            let path = obj.get("path").and_then(Value::as_str).ok_or("malformed module segment")?;
            segments.push(ModuleSegment { name: name.to_owned(), path: Some(path.to_owned()) });
        } else {
            return Err("malformed module segment".into());
        }
    }
    Ok(segments)
}

fn resolve_crate_modules(results: &serde_json::Map<String, Value>, tree: &PathTree, require_present: bool) -> Check<Vec<(String, Vec<String>)>> {
    let mut resolved = Vec::new();
    let mut visited_states: HashSet<(String, DirOwnership)> = HashSet::new();
    let mut visited_files: HashSet<String> = HashSet::new();
    let mut sorted_files: Vec<&String> = results.keys().collect();
    sorted_files.sort();
    let mut seeds: VecDeque<(String, DirOwnership)> = VecDeque::new();
    if results.contains_key("lib.rs") {
        seeds.push_back(("lib.rs".into(), DirOwnership::Owned));
    } else if results.contains_key("main.rs") {
        seeds.push_back(("main.rs".into(), DirOwnership::Owned));
    }
    for file in sorted_files {
        seeds.push_back((file.clone(), default_file_ownership(file)));
    }
    let mut queue: VecDeque<(String, DirOwnership)> = VecDeque::new();
    for (seed_file, seed_ownership) in seeds {
        if visited_files.contains(&seed_file) {
            continue;
        }
        queue.push_back((seed_file, seed_ownership));
        while let Some((file, ownership)) = queue.pop_front() {
            if !visited_states.insert((file.clone(), ownership)) {
                continue;
            }
            visited_files.insert(file.clone());
            let Some(data) = results.get(&file) else {
                continue;
            };
            for field in ["modules", "test_modules"] {
                let Some(decls) = data.get(field).and_then(Value::as_array) else {
                    continue;
                };
                for decl_val in decls {
                    let segments = parse_module_segments_json(decl_val)?;
                    let label = segments.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join("::");
                    let leaf_has_path = segments.last().is_some_and(|s| s.path.is_some());
                    let candidates = resolve_module_candidates(&file, ownership, &segments, Some(tree))
                        .map_err(|e| format!("{file}: external module {label}: {e}"))?;
                    let present: Vec<String> = candidates.iter().filter(|c| tree.files.contains(c.as_str())).cloned().collect();
                    if require_present {
                        if present.is_empty() {
                            return Err(format!("{file}: external module {label} ({}) has no supplied source", candidates.join(", ")));
                        }
                        if present.len() > 1 {
                            return Err(format!("{file}: external module {label} is ambiguous across {present:?}"));
                        }
                    }
                    if present.len() == 1 {
                        let target = &present[0];
                        queue.push_back((target.clone(), child_file_ownership(target, leaf_has_path)));
                    }
                    resolved.push((format!("{file}::{label}"), candidates));
                }
            }
        }
    }
    Ok(resolved)
}

struct Audit {
    file: String,
    names: semantics::Names,
    self_type: String,
    error: Option<String>,
    units: Vec<Value>,
    surface: Vec<String>,
    enum_variants: Vec<String>,
    collection_fields: Vec<String>,
    readers: Vec<Value>,
    derive_context: bool,
    scope: Vec<String>,
    mod_path: Vec<ModuleSegment>,
    modules: Vec<Vec<String>>,
    test_modules: Vec<Vec<ModuleSegment>>,
    templates: HashMap<String, Template>,
    depth: usize,
    in_unit: usize,
    syntax_depth: usize,
}
impl Audit {
    fn reader_derives(&mut self, name: &proc_macro2::Ident, attrs: &[Attribute], generics: &Generics, shape: Value) {
        for attr in attrs.iter().filter(|a| a.path().is_ident("derive")) {
            if let Meta::List(list) = &attr.meta
                && let Ok(paths) = Punctuated::<Path, Token![,]>::parse_terminated.parse2(list.tokens.clone())
            {
                for path in paths {
                    if let Some(derive) = derive_identity(&path, &self.names)
                        && matches!(derive.as_str(), "Debug" | "serde::Serialize" | "serde::Deserialize")
                    {
                        self.readers
                            .push(json!({"type":format!("{}::{}{}",self.file,if self.scope.is_empty() { String::new() } else { self.scope.join("::")+"::" },ident(name)),"derive":derive,"generics":tokens(generics),"shape":shape}));
                    }
                }
            }
        }
    }
    fn fail(&mut self, message: String) {
        if self.error.is_none() {
            self.error = Some(message);
        }
    }
    fn unit(&mut self, name: String, header: String, body: String) {
        self.units.push(json!({"name":name,"header":header,"body":body}));
    }
    fn function(&mut self, sig: &Signature, block: &Block) {
        let semantic = semantics::analyze(sig, block, &self.names, &self.file, &self.self_type);
        self.units.push(json!({"name":ident(&sig.ident),"header":tokens(sig),"body":tokens(block),"semantic":semantic}));
        self.in_unit += 1;
        self.scope.push(format!("<function {}>", ident(&sig.ident)));
        self.visit_signature(sig);
        self.visit_block(block);
        self.scope.pop();
        self.in_unit -= 1;
    }
    fn initializer(&mut self, name: &proc_macro2::Ident, ty: &Type, expr: &Expr) {
        let sig: Signature = syn::parse_quote!(fn initializer());
        let block: Block = syn::parse_quote!({ #expr });
        let semantic = semantics::analyze(&sig, &block, &self.names, &self.file, &self.self_type);
        self.units.push(json!({"name":format!("<initializer {}>", ident(name)),"header":tokens(ty),"body":tokens(expr),"semantic":semantic}));
        self.in_unit += 1;
        self.visit_type(ty);
        self.visit_expr(expr);
        self.in_unit -= 1;
    }
    fn expanded_items(&mut self, stream: TokenStream) {
        if self.depth >= 32 {
            self.fail("macro expansion depth exceeded".into());
            return;
        }
        match syn::parse2::<File>(stream) {
            Ok(file) => {
                self.depth += 1;
                self.visit_file(&file);
                self.depth -= 1;
            }
            Err(e) => self.fail(format!("unsupported item macro expansion: {e}")),
        }
    }
    fn collect_test_modules(&mut self, items: &[Item], inline_path: &mut Vec<ModuleSegment>) {
        for item in items {
            if let Item::Mod(m) = item {
                let explicit_path = match extract_mod_path(&m.attrs) {
                    Ok(path) => path,
                    Err(err) => {
                        self.fail(err);
                        return;
                    }
                };
                let seg = ModuleSegment { name: ident(&m.ident), path: explicit_path };
                if let Some((_, nested)) = &m.content {
                    inline_path.push(seg);
                    if let Err(err) = validate_inline_dir_syntax(&self.file, inline_path) {
                        self.fail(err);
                        inline_path.pop();
                        return;
                    }
                    self.collect_test_modules(nested, inline_path);
                    inline_path.pop();
                } else {
                    let mut entry = inline_path.clone();
                    entry.push(seg);
                    if let Err(err) = validate_module_decl_syntax(&self.file, &entry) {
                        self.fail(err);
                        return;
                    }
                    self.test_modules.push(entry);
                }
            }
        }
    }
    fn expression_list(&mut self, stream: TokenStream) {
        match Punctuated::<Expr, Token![,]>::parse_terminated.parse2(stream) {
            Ok(exprs) => {
                for expr in exprs {
                    self.visit_expr(&expr);
                }
            }
            Err(e) => self.fail(format!("unsupported macro expression arguments: {e}")),
        }
    }
}
impl<'ast> Visit<'ast> for Audit {
    fn visit_type_param_bound(&mut self, bound: &'ast TypeParamBound) {
        match bound {
            TypeParamBound::Trait(_) | TypeParamBound::Lifetime(_) => visit::visit_type_param_bound(self, bound),
            _ => self.fail(bad("type parameter bound", bound)),
        }
    }
    fn visit_lit(&mut self, lit: &'ast Lit) {
        match lit {
            Lit::Str(_) | Lit::ByteStr(_) | Lit::CStr(_) | Lit::Byte(_) | Lit::Char(_) | Lit::Int(_) | Lit::Float(_) | Lit::Bool(_) => {
                visit::visit_lit(self, lit)
            }
            _ => self.fail(bad("literal", lit)),
        }
    }
    fn visit_token_stream(&mut self, stream: &'ast TokenStream) {
        self.fail(bad("unparsed token stream", stream));
    }
    fn visit_use_tree(&mut self, tree: &'ast UseTree) {
        // Imports must not replace a standard macro whose argument grammar we audit.
        // Glob imports conceal binding names and therefore cannot be recognized here.
        let binding = match tree {
            UseTree::Name(n) => Some(ident(&n.ident)),
            UseTree::Rename(r) => Some(ident(&r.rename)),
            UseTree::Glob(_) => {
                self.fail(bad("glob import", tree));
                return;
            }
            UseTree::Path(_) | UseTree::Group(_) => None,
        };
        if binding.is_some_and(|n| matches!(n.as_str(), "std" | "format" | "vec" | "matches" | "debug_assert" | "observation_contract")) {
            self.fail(bad("macro-shadowing import", tree));
            return;
        }
        visit::visit_use_tree(self, tree);
    }
    fn visit_field(&mut self, field: &'ast Field) {
        let ty = tokens(&field.ty);
        if ty
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|n| matches!(n, "Observed" | "Vec" | "HashSet" | "HashMap" | "BTreeSet" | "BTreeMap"))
            && let Some(name) = &field.ident
        {
            self.collection_fields.push(ident(name));
        }
        let old = std::mem::replace(&mut self.derive_context, false);
        visit::visit_field(self, field);
        self.derive_context = old;
    }
    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        // Attribute macros/cfg_attr may replace bodies and are outside this grammar.
        let name = tokens(attr.path());
        if !matches!(name.as_str(), "doc" | "derive" | "default" | "allow" | "deny" | "forbid" | "cfg" | "inline" | "cold" | "must_use") {
            self.fail(bad("attribute", attr));
        }
        if name == "must_use" && !matches!(attr.meta, Meta::Path(_)) {
            self.fail(bad("must_use attribute", attr));
        }
        if name == "inline" {
            let valid = match &attr.meta {
                Meta::Path(_) => true,
                Meta::List(list) => matches!(list.tokens.to_string().as_str(), "always" | "never"),
                _ => false,
            };
            if !valid {
                self.fail(bad("inline attribute", attr));
            }
        }
        if name == "cold" && !matches!(attr.meta, Meta::Path(_)) {
            self.fail(bad("cold attribute", attr));
        }
        // Canonical derive identities are subsequently checked against exact type/field contracts.
        if name == "derive" {
            if !self.derive_context {
                self.fail("derive is permitted only on a recorded struct/enum, never a function, field or other attribute context".into());
            }
            let Meta::List(list) = &attr.meta else {
                self.fail(bad("derive", attr));
                return;
            };
            match Punctuated::<Path, Token![,]>::parse_terminated.parse2(list.tokens.clone()) {
                Ok(paths) if paths.iter().all(|p| derive_identity(p, &self.names).is_some()) => {}
                _ => self.fail(bad("derive", attr)),
            }
        }
    }
    fn visit_item(&mut self, item: &'ast Item) {
        if let Item::Macro(m) = item {
            for attr in &m.attrs {
                self.visit_attribute(attr);
            }
        }
        match item {
            Item::Fn(f) => {
                for a in &f.attrs {
                    self.visit_attribute(a);
                }
                self.function(&f.sig, &f.block);
            }
            Item::Const(c) => {
                for a in &c.attrs {
                    self.visit_attribute(a);
                }
                self.visit_generics(&c.generics);
                self.initializer(&c.ident, &c.ty, &c.expr);
            }
            Item::Static(s) => {
                for a in &s.attrs {
                    self.visit_attribute(a);
                }
                self.initializer(&s.ident, &s.ty, &s.expr);
            }
            Item::Impl(i) => {
                let self_type = tokens(&i.self_ty);
                if self_type != "PackageRegistryContext" || i.trait_.is_some() {
                    self.surface.push(self_type);
                }
                let old = std::mem::replace(&mut self.self_type, tokens(&i.self_ty));
                visit::visit_item_impl(self, i);
                self.self_type = old;
            }
            Item::Struct(s) => {
                self.reader_derives(&s.ident, &s.attrs, &s.generics, json!({"struct":field_shape(&s.fields,&self.names)}));
                self.surface.push(tokens(&s.fields));
                let old = std::mem::replace(&mut self.derive_context, true);
                visit::visit_item_struct(self, s);
                self.derive_context = old;
            }
            Item::Enum(e) => {
                let shape = json!({"enum":e.variants.iter().map(|v| json!({"variant":ident(&v.ident),"fields":field_shape(&v.fields,&self.names)})).collect::<Vec<_>>()});
                self.reader_derives(&e.ident, &e.attrs, &e.generics, shape);
                for v in &e.variants {
                    self.enum_variants.push(format!("{}::{}", ident(&e.ident), ident(&v.ident)));
                }
                self.surface.push(tokens(&e.variants));
                let old = std::mem::replace(&mut self.derive_context, true);
                visit::visit_item_enum(self, e);
                self.derive_context = old;
            }
            Item::Type(t) => {
                self.surface.push(tokens(t));
                visit::visit_item_type(self, t);
            }
            Item::Use(u) => {
                self.surface.push(tokens(u));
                visit::visit_item_use(self, u);
            }
            Item::Mod(m)
                if m.content.is_some()
                    && m.attrs.iter().any(|a| matches!(&a.meta, Meta::List(l) if l.path.is_ident("cfg") && l.tokens.to_string() == "test")) =>
            {
                // Inline unit tests are explicitly outside the production audit, while external
                // `mod foo;` declarations inside them still record their inline-module path stack
                // and any `#[path]` overrides.
                let explicit_path = match extract_mod_path(&m.attrs) {
                    Ok(path) => path,
                    Err(err) => {
                        self.fail(err);
                        return;
                    }
                };
                if let Some((_, items)) = &m.content {
                    let mut inline_path = self.mod_path.clone();
                    inline_path.push(ModuleSegment { name: ident(&m.ident), path: explicit_path });
                    if let Err(err) = validate_inline_dir_syntax(&self.file, &inline_path) {
                        self.fail(err);
                        return;
                    }
                    self.collect_test_modules(items, &mut inline_path);
                }
            }
            Item::Mod(m) if m.content.is_none() => {
                let is_cfg_test =
                    m.attrs.iter().any(|a| matches!(&a.meta, Meta::List(l) if l.path.is_ident("cfg") && l.tokens.to_string() == "test"));
                if is_cfg_test {
                    let explicit_path = match extract_mod_path(&m.attrs) {
                        Ok(path) => path,
                        Err(err) => {
                            self.fail(err);
                            return;
                        }
                    };
                    let mut entry = self.mod_path.clone();
                    entry.push(ModuleSegment { name: ident(&m.ident), path: explicit_path });
                    if let Err(err) = validate_module_decl_syntax(&self.file, &entry) {
                        self.fail(err);
                        return;
                    }
                    self.test_modules.push(entry);
                    for attr in &m.attrs {
                        if tokens(attr.path()) != "path" {
                            self.visit_attribute(attr);
                        }
                    }
                } else {
                    let mut path: Vec<String> = self.mod_path.iter().map(|seg| seg.name.clone()).collect();
                    path.push(ident(&m.ident));
                    self.modules.push(path);
                    visit::visit_item_mod(self, m);
                }
            }
            Item::Macro(m) if tokens(&m.mac.path) == "macro_rules" => {
                let Some(name) = &m.ident else {
                    self.fail(bad("macro definition", m));
                    return;
                };
                if matches!(ident(name).as_str(), "format" | "vec" | "matches" | "debug_assert") {
                    self.fail("standard expression macro shadowing is outside the closed grammar".into());
                    return;
                }
                match template(&m.mac) {
                    Ok(t) => {
                        match instantiate(&t, None) {
                            Ok(stream) => {
                                self.scope.push(format!("<template {}>", ident(name)));
                                self.expanded_items(stream);
                                self.scope.pop();
                            }
                            Err(e) => self.fail(e),
                        }
                        if self.templates.insert(ident(name), t).is_some() {
                            self.fail("macro shadowing is unsupported".into());
                        }
                    }
                    Err(e) => self.fail(e),
                }
            }
            Item::Macro(m) => {
                let name = tokens(&m.mac.path);
                if let Some(t) = self.templates.get(&name).cloned() {
                    match instantiate(&t, Some(m.mac.tokens.clone())) {
                        Ok(stream) => self.expanded_items(stream),
                        Err(e) => self.fail(e),
                    }
                } else {
                    self.fail(bad("item macro", m));
                }
            }
            // Traits, unions, inline production modules, foreign items, and verbatim items
            // have no recognized production in this grammar. Never skip their bodies.
            _ => self.fail(bad("item", item)),
        }
    }
    fn visit_impl_item(&mut self, item: &'ast ImplItem) {
        match item {
            ImplItem::Fn(f) => {
                for a in &f.attrs {
                    self.visit_attribute(a);
                }
                self.function(&f.sig, &f.block);
            }
            ImplItem::Const(c) => {
                for a in &c.attrs {
                    self.visit_attribute(a);
                }
                self.visit_generics(&c.generics);
                self.initializer(&c.ident, &c.ty, &c.expr);
            }
            ImplItem::Type(t) => {
                self.surface.push(tokens(t));
                visit::visit_impl_item_type(self, t);
            }
            _ => self.fail(bad("impl item", item)),
        }
    }
    fn visit_variant(&mut self, variant: &'ast Variant) {
        let old = std::mem::replace(&mut self.derive_context, false);
        visit::visit_variant(self, variant);
        self.derive_context = old;
    }
    fn visit_pat(&mut self, pat: &'ast Pat) {
        match pat {
            Pat::Ident(_)
            | Pat::Lit(_)
            | Pat::Or(_)
            | Pat::Paren(_)
            | Pat::Path(_)
            | Pat::Range(_)
            | Pat::Reference(_)
            | Pat::Rest(_)
            | Pat::Slice(_)
            | Pat::Tuple(_)
            | Pat::TupleStruct(_)
            | Pat::Type(_)
            | Pat::Wild(_) => visit::visit_pat(self, pat),
            _ => self.fail(bad("pattern", pat)),
        }
    }
    fn visit_type(&mut self, ty: &'ast Type) {
        match ty {
            Type::Array(_)
            | Type::BareFn(_)
            | Type::Group(_)
            | Type::ImplTrait(_)
            | Type::Infer(_)
            | Type::Never(_)
            | Type::Paren(_)
            | Type::Path(_)
            | Type::Reference(_)
            | Type::Slice(_)
            | Type::TraitObject(_)
            | Type::Tuple(_) => visit::visit_type(self, ty),
            _ => self.fail(bad("type", ty)),
        }
    }
    fn visit_expr(&mut self, expr: &'ast Expr) {
        // Expressions in discriminants, type-level constants and other structural
        // positions are audited too, even when there is no enclosing named body.
        if self.error.is_some() {
            return;
        }
        if self.syntax_depth >= 256 {
            self.fail("syntax depth exceeded".into());
            return;
        }
        if self.in_unit == 0 {
            self.unit("<structural expression>".into(), String::new(), tokens(expr));
        }
        self.in_unit += 1;
        self.syntax_depth += 1;
        match expr {
            Expr::Assign(a) => {
                fn place(e: &Expr) -> bool {
                    match e {
                        Expr::Path(_) | Expr::Field(_) | Expr::Index(_) => true,
                        Expr::Unary(u) => matches!(u.op, UnOp::Deref(_)),
                        Expr::Paren(p) => place(&p.expr),
                        Expr::Group(g) => place(&g.expr),
                        _ => false,
                    }
                }
                if !place(&a.left) {
                    self.fail(bad("assignment target", &a.left));
                }
                visit::visit_expr(self, expr);
            }
            Expr::Array(_)
            | Expr::Binary(_)
            | Expr::Block(_)
            | Expr::Break(_)
            | Expr::Call(_)
            | Expr::Cast(_)
            | Expr::Closure(_)
            | Expr::Continue(_)
            | Expr::Field(_)
            | Expr::ForLoop(_)
            | Expr::Group(_)
            | Expr::If(_)
            | Expr::Index(_)
            | Expr::Let(_)
            | Expr::Lit(_)
            | Expr::Loop(_)
            | Expr::Macro(_)
            | Expr::Match(_)
            | Expr::MethodCall(_)
            | Expr::Paren(_)
            | Expr::Path(_)
            | Expr::Range(_)
            | Expr::Reference(_)
            | Expr::Repeat(_)
            | Expr::Return(_)
            | Expr::Struct(_)
            | Expr::Try(_)
            | Expr::Tuple(_)
            | Expr::Unary(_)
            | Expr::While(_) => visit::visit_expr(self, expr),
            _ => self.fail(bad("expression", expr)),
        }
        self.syntax_depth -= 1;
        self.in_unit -= 1;
    }
    fn visit_macro(&mut self, mac: &'ast Macro) {
        let path = tokens(&mac.path);
        let name = match path.as_str() {
            "std :: format" => "format",
            "std :: vec" => "vec",
            "std :: matches" => "matches",
            "std :: debug_assert" => "debug_assert",
            other => other,
        };
        match name {
            "observation_contract" => {
                // Validate the actual no-code template, not just the invocation name.
                match self
                    .templates
                    .get(name)
                    .ok_or("undeclared observation contract macro".into())
                    .and_then(|t| instantiate(t, Some(mac.tokens.clone())))
                {
                    Ok(stream) if stream.is_empty() => {}
                    Ok(_) => self.fail("observation contract macro emits code".into()),
                    Err(e) => self.fail(e),
                }
            }
            "format" | "debug_assert" => self.expression_list(mac.tokens.clone()),
            "vec" => {
                // Vec's two public forms contain expressions only.
                let ts = mac.tokens.clone();
                if let Ok(repeat) = syn::parse2::<ExprRepeat>(quote!([#ts])) {
                    self.visit_expr(&repeat.expr);
                    self.visit_expr(&repeat.len);
                } else {
                    self.expression_list(ts);
                }
            }
            "matches" => {
                struct Matches {
                    expr: Expr,
                    pat: Pat,
                    guard: Option<Expr>,
                }
                impl syn::parse::Parse for Matches {
                    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
                        let expr = input.parse()?;
                        input.parse::<Token![,]>()?;
                        let pat = Pat::parse_multi_with_leading_vert(input)?;
                        let guard = if input.peek(Token![if]) {
                            input.parse::<Token![if]>()?;
                            Some(input.parse()?)
                        } else {
                            None
                        };
                        if input.peek(Token![,]) {
                            input.parse::<Token![,]>()?;
                        }
                        Ok(Self { expr, pat, guard })
                    }
                }
                match syn::parse2::<Matches>(mac.tokens.clone()) {
                    Ok(m) => {
                        self.visit_expr(&m.expr);
                        self.visit_pat(&m.pat);
                        if let Some(g) = m.guard {
                            self.visit_expr(&g);
                        }
                    }
                    Err(e) => self.fail(format!("unsupported matches arguments: {e}")),
                }
            }
            _ => self.fail(bad("expression/pattern macro", mac)),
        }
    }
}

fn audit(name: &str, source: &str, templates: HashMap<String, Template>) -> Check<(Value, HashMap<String, Template>)> {
    let file = syn::parse_file(source).map_err(|e| format!("Rust parse failed: {e}"))?;
    let mut audit = Audit {
        file: name.into(),
        names: semantics::Names::from_file(&file),
        self_type: String::new(),
        error: None,
        units: vec![],
        surface: vec![],
        enum_variants: vec![],
        collection_fields: vec![],
        readers: vec![],
        derive_context: false,
        scope: vec![],
        mod_path: vec![],
        modules: vec![],
        test_modules: vec![],
        templates,
        depth: 0,
        in_unit: 0,
        syntax_depth: 0,
    };
    audit.visit_file(&file);
    if let Some(e) = audit.error {
        return Err(e);
    }
    let test_modules: Vec<Vec<Value>> = audit.test_modules.iter().map(|decl| decl.iter().map(ModuleSegment::to_json).collect()).collect();
    Ok((
        json!({"units":audit.units,"surface":audit.surface,"enum_variants":audit.enum_variants,"collection_fields":audit.collection_fields,"modules":audit.modules,"test_modules":test_modules,"readers":audit.readers}),
        audit.templates,
    ))
}
// SHA-256 (FIPS 180-4). The streaming blocks keep padding allocation constant.
// Cache identities need collision resistance; std's process-local hasher is insufficient.
type SourceHash = [u8; 32];

fn sha256(bytes: &[u8]) -> SourceHash {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
        0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
        0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
        0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
        0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
        0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    fn compress(state: &mut [u32; 8], block: &[u8]) {
        let mut words = [0u32; 64];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let x = words[i - 15];
            let y = words[i - 2];
            let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
            let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
            words[i] = words[i - 16].wrapping_add(s0).wrapping_add(words[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for (word, constant) in words.into_iter().zip(K) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ (!e & g);
            let t1 = h.wrapping_add(s1).wrapping_add(choose).wrapping_add(constant).wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (value, add) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *value = value.wrapping_add(add);
        }
    }
    let mut state = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let (blocks, remainder) = bytes.as_chunks::<64>();
    for block in blocks {
        compress(&mut state, block);
    }
    let mut tail = [0u8; 128];
    for (byte, input) in tail.iter_mut().zip(remainder) {
        *byte = *input;
    }
    if let Some(byte) = tail.get_mut(remainder.len()) {
        *byte = 0x80;
    }
    let bit_len = (bytes.len() as u64).wrapping_mul(8).to_be_bytes();
    if remainder.len() < 56 {
        tail[56..64].copy_from_slice(&bit_len);
        compress(&mut state, &tail[..64]);
    } else {
        tail[120..128].copy_from_slice(&bit_len);
        compress(&mut state, &tail[..64]);
        compress(&mut state, &tail[64..]);
    }
    let mut result = [0u8; 32];
    for (bytes, word) in result.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        bytes.copy_from_slice(&word.to_be_bytes());
    }
    result
}

fn template_fingerprint(templates: &HashMap<String, Template>) -> SourceHash {
    let mut ordered: Vec<_> = templates.iter().collect();
    ordered.sort_by_key(|(name, _)| *name);
    let mut bytes = Vec::new();
    for (name, template) in ordered {
        for text in [name.as_str(), template.text.as_str()] {
            bytes.extend_from_slice(&(text.len() as u64).to_be_bytes());
            bytes.extend_from_slice(text.as_bytes());
        }
    }
    sha256(&bytes)
}

#[derive(Default)]
struct Cache {
    files: HashMap<(String, SourceHash), Value>,
    lib_templates: HashMap<SourceHash, HashMap<String, Template>>,
    templates_fp: Option<SourceHash>,
}

impl Cache {
    fn request(&mut self, value: Value) -> Check<Value> {
        let root_obj = value.as_object().ok_or("expected source map")?;
        let (sources, path_tree) = if let Some(inner) = root_obj.get("sources").and_then(Value::as_object) {
            let parse_str_list = |key: &str| -> Check<Vec<&str>> {
                match root_obj.get(key) {
                    None => Ok(Vec::new()),
                    Some(val) => {
                        let arr = val.as_array().ok_or("expected string list")?;
                        arr.iter().map(|item| item.as_str().ok_or_else(|| "expected string path".into())).collect()
                    }
                }
            };
            let files = parse_str_list("files")?;
            let dirs = parse_str_list("dirs")?;
            (inner, Some(PathTree::from_files_and_dirs(files, dirs)))
        } else {
            (root_obj, None)
        };
        // A long-lived debugging client must not retain an unbounded mutation history.
        if self.files.len() >= 256 {
            *self = Self::default();
        }
        let mut result = serde_json::Map::new();
        let mut templates = HashMap::new();
        if let Some(source) = sources.get("lib.rs") {
            let source = source.as_str().ok_or("expected source text")?;
            let hash = sha256(source.as_bytes());
            let key = ("lib.rs".to_owned(), hash);
            if let (Some(data), Some(seed)) = (self.files.get(&key), self.lib_templates.get(&hash)) {
                result.insert("lib.rs".into(), data.clone());
                templates = seed.clone();
            } else {
                // Never seed lib.rs from a previous request's macro definitions.
                let (data, seed) = audit("lib.rs", source, HashMap::new()).map_err(|e| format!("lib.rs: {e}"))?;
                self.files.insert(key, data.clone());
                self.lib_templates.insert(hash, seed.clone());
                result.insert("lib.rs".into(), data);
                templates = seed;
            }
        }
        let fingerprint = template_fingerprint(&templates);
        if self.templates_fp != Some(fingerprint) {
            // Unchanged child text can expand differently under a changed lib template.
            self.files.retain(|(name, _), _| name == "lib.rs");
            self.templates_fp = Some(fingerprint);
        }
        for (name, source) in sources.iter().filter(|(name, _)| name.as_str() != "lib.rs") {
            let source = source.as_str().ok_or("expected source text")?;
            let key = (name.clone(), sha256(source.as_bytes()));
            let data = if let Some(data) = self.files.get(&key) {
                data.clone()
            } else {
                let (data, _) = audit(name, source, templates.clone()).map_err(|e| format!("{name}: {e}"))?;
                if self.files.len() < 256 {
                    self.files.insert(key, data.clone());
                }
                data
            };
            result.insert(name.clone(), data);
        }
        if let Some(tree) = &path_tree {
            let _ = resolve_crate_modules(&result, tree, false)?;
        }
        Ok(Value::Object(result))
    }
}

fn run() -> Check<()> {
    let mut cache = Cache::default();
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let response = match line
            .map_err(|e| e.to_string())
            .and_then(|line| serde_json::from_str(&line).map_err(|e| e.to_string()))
            .and_then(|value| cache.request(value))
        {
            Ok(value) => json!({"ok":value}),
            Err(e) => json!({"error":e}),
        };
        writeln!(stdout, "{response}").map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    fn hex(bytes: SourceHash) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha256_known_answers() {
        for (input, expected) in [
            ("", "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
            ("abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            ("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq", "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"),
        ] {
            assert_eq!(hex(sha256(input.as_bytes())), expected);
        }
        assert_eq!(hex(sha256(&vec![b'a'; 1_000_000])), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    fn source(value: &str) -> String {
        format!("macro_rules! make {{ ($name:ident) => {{ fn $name() -> u8 {{ {value} }} }}; }}")
    }

    #[test]
    fn template_change_revert_and_reapply_match_fresh_audits() {
        let mut cache = Cache::default();
        let child = "make!(chosen);";
        let original = cache.request(json!({"lib.rs": source("1"), "child.rs": child})).unwrap();
        let original_fp = cache.templates_fp;
        let child_key = ("child.rs".to_owned(), sha256(child.as_bytes()));
        for text in ["0x01", "1", "0x01", "1"] {
            let actual = cache.request(json!({"lib.rs": source(text), "child.rs": child})).unwrap();
            let fresh = Cache::default().request(json!({"lib.rs": source(text), "child.rs": child})).unwrap();
            assert_eq!(actual, fresh);
            assert!(cache.files.contains_key(&child_key));
            if text == "1" {
                assert_eq!(actual, original);
                assert_eq!(cache.templates_fp, original_fp);
            } else {
                assert_ne!(cache.templates_fp, original_fp);
            }
        }
        // A child without lib.rs cannot inherit the preceding request's templates.
        assert!(cache.request(json!({"child.rs": child})).is_err());
    }

    #[test]
    fn child_content_and_failed_requests_do_not_poison_cached_audits() {
        let mut cache = Cache::default();
        let lib = source("1");
        let original = json!({"lib.rs": lib, "child.rs": "make!(chosen);"});
        let expected = cache.request(original.clone()).unwrap();
        let child = "make!(other);";
        let changed = json!({"lib.rs": lib, "child.rs": child});
        assert_eq!(cache.request(changed.clone()).unwrap(), Cache::default().request(changed).unwrap());
        assert!(cache.files.contains_key(&("lib.rs".to_owned(), sha256(lib.as_bytes()))));
        assert!(cache.files.contains_key(&("child.rs".to_owned(), sha256(child.as_bytes()))));
        assert!(cache.request(json!({"lib.rs": "unclosed {", "child.rs": child})).is_err());
        assert!(cache.request(json!({"lib.rs": lib, "child.rs": "hidden!();"})).is_err());
        assert_eq!(cache.request(original).unwrap(), expected);
    }

    #[test]
    fn template_fingerprint_is_order_independent_and_covers_matchers() {
        let parse = |s: &str| {
            let file = syn::parse_file(s).unwrap();
            let Item::Macro(m) = file.items.first().unwrap() else { panic!("expected macro") };
            template(&m.mac).unwrap()
        };
        let a = parse("macro_rules! a { ($name:ident) => { fn $name() {} }; }");
        let b = parse("macro_rules! b { ($name:literal) => { const N: u8 = $name; }; }");
        let mut left = HashMap::from([("a".into(), a.clone()), ("b".into(), b.clone())]);
        let right = HashMap::from([("b".into(), b), ("a".into(), a)]);
        assert_eq!(template_fingerprint(&left), template_fingerprint(&right));
        left.insert("a".into(), parse("macro_rules! a { ($name:literal) => { const N: u8 = $name; }; }"));
        assert_ne!(template_fingerprint(&left), template_fingerprint(&right));
    }

    #[test]
    fn external_modules_preserve_inline_module_path_stack() {
        let src = r#"
            mod prod_child;
            #[cfg(test)]
            mod root_tests;
            #[cfg(test)]
            mod outer {
                mod inner;
                mod mid {
                    mod leaf;
                }
            }
        "#;
        let (data, _) = audit("lib.rs", src, HashMap::new()).unwrap();
        assert_eq!(data["modules"], json!([["prod_child"]]));
        assert_eq!(data["test_modules"], json!([["root_tests"], ["outer", "inner"], ["outer", "mid", "leaf"]]));
    }

    #[test]
    fn nested_test_modules_preserve_path_attributes() -> Check<()> {
        let src = r#"
            #[cfg(test)]
            mod outer {
                #[path = "custom_leaf.rs"]
                mod inner;
            }
        "#;
        let (data, _) = audit("lib.rs", src, HashMap::new())?;
        assert_eq!(data["test_modules"], json!([["outer", {"name": "inner", "path": "custom_leaf.rs"}]]));
        Ok(())
    }

    #[test]
    fn test_modules_preserve_path_attributes_and_reject_invalid_shapes() -> Check<()> {
        let src = r#"
            #[cfg(test)]
            #[path = "alt_root.rs"]
            mod root_alt;
            #[cfg(test)]
            mod outer {
                #[path = "custom_leaf.rs"]
                mod inner;
                #[path = "sub"]
                mod mid {
                    mod plain_leaf;
                    #[path = r"raw_leaf.rs"]
                    mod raw_leaf;
                }
                mod inner_attr_dir {
                    #![path = "inner_sub"]
                    mod leaf;
                }
            }
            #[cfg(test)]
            #[path = "override_dir"]
            mod top_inline {
                mod leaf;
            }
        "#;
        let (data, _) = audit("lib.rs", src, HashMap::new())?;
        assert_eq!(
            data["test_modules"],
            json!([
                [{"name": "root_alt", "path": "alt_root.rs"}],
                ["outer", {"name": "inner", "path": "custom_leaf.rs"}],
                ["outer", {"name": "mid", "path": "sub"}, "plain_leaf"],
                ["outer", {"name": "mid", "path": "sub"}, {"name": "raw_leaf", "path": "raw_leaf.rs"}],
                ["outer", {"name": "inner_attr_dir", "path": "inner_sub"}, "leaf"],
                [{"name": "top_inline", "path": "override_dir"}, "leaf"],
            ])
        );

        // Production #[path] remains forbidden.
        assert!(audit("lib.rs", r#"#[path = "prod.rs"] mod prod;"#, HashMap::new()).is_err());

        // Malformed, duplicate, conditional, absolute, directory-like, or escaping #[path] fail closed.
        for bad_src in [
            r#"#[cfg(test)] mod outer { #[path = 123] mod inner; }"#,
            r#"#[cfg(test)] mod outer { #[path("a.rs")] mod inner; }"#,
            r#"#[cfg(test)] mod outer { #[path = "a.rs"] #[path = "b.rs"] mod inner; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(test, path = "a.rs")] mod inner; }"#,
            r#"#[cfg(test)] mod outer { #[path = "/abs.rs"] mod inner; }"#,
            r#"#[cfg(test)] mod outer { #[path = "../../escape.rs"] mod inner; }"#,
            r#"#[cfg(test)] mod outer { #[path = ""] mod inner; }"#,
            r#"#[cfg(test)] mod outer { #[path = "dir/"] mod inner; }"#,
            r#"#[cfg(test)] mod outer { #[path = "sub\\leaf.rs"] mod inner; }"#,
        ] {
            assert!(audit("lib.rs", bad_src, HashMap::new()).is_err(), "expected failure for: {bad_src}");
        }
        Ok(())
    }

    #[test]
    fn resolve_module_candidates_matches_rustc_path_rules() -> Check<()> {
        let seg = |name: &str, path: Option<&str>| ModuleSegment { name: name.into(), path: path.map(str::to_owned) };
        let empty = PathTree::default();
        assert_eq!(
            resolve_module_candidates("lib.rs", DirOwnership::Owned, &[seg("outer", None), seg("inner", Some("custom.rs"))], Some(&empty))?,
            vec!["outer/custom.rs"]
        );
        assert_eq!(
            resolve_module_candidates("package.rs", DirOwnership::Stem, &[seg("outer", None), seg("inner", Some("custom.rs"))], Some(&empty))?,
            vec!["package/outer/custom.rs"]
        );
        assert_eq!(resolve_module_candidates("package.rs", DirOwnership::Stem, &[seg("renamed", Some("bar.rs"))], Some(&empty))?, vec!["bar.rs"]);
        assert_eq!(
            resolve_module_candidates("package.rs", DirOwnership::Stem, &[seg("outer", Some("custom")), seg("inner", None)], Some(&empty))?,
            vec!["custom/inner.rs", "custom/inner/mod.rs"]
        );
        assert_eq!(
            resolve_module_candidates(
                "package.rs",
                DirOwnership::Stem,
                &[seg("outer", None), seg("mid", Some("sub")), seg("inner", None)],
                Some(&empty)
            )?,
            vec!["package/outer/sub/inner.rs", "package/outer/sub/inner/mod.rs"]
        );
        assert_eq!(
            resolve_module_candidates("sub/child.rs", DirOwnership::Stem, &[seg("outer", None), seg("inner", Some("bar.rs"))], Some(&empty))?,
            vec!["sub/child/outer/bar.rs"]
        );
        assert_eq!(
            resolve_module_candidates("sub/child.rs", DirOwnership::Stem, &[seg("outer", Some("custom")), seg("inner", None)], Some(&empty))?,
            vec!["sub/custom/inner.rs", "sub/custom/inner/mod.rs"]
        );
        let with_pkg_outer = PathTree::from_files_and_dirs(["package.rs", "package/shared.rs"], ["package/outer"]);
        assert_eq!(
            resolve_module_candidates(
                "package.rs",
                DirOwnership::Stem,
                &[seg("outer", None), seg("inner", Some("../shared.rs"))],
                Some(&with_pkg_outer)
            )?,
            vec!["package/shared.rs"]
        );
        assert!(
            resolve_module_candidates(
                "package.rs",
                DirOwnership::Stem,
                &[seg("outer", None), seg("inner", Some("../../../escape.rs"))],
                Some(&with_pkg_outer)
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn path_loaded_file_carries_owned_dir_ownership_without_stem() -> Check<()> {
        let seg = |name: &str, path: Option<&str>| ModuleSegment { name: name.into(), path: path.map(str::to_owned) };
        let empty = PathTree::default();
        // Direct candidate resolution: a #[path]-loaded file owns its parent directory (no stem);
        // an ordinary file module retains its file stem.
        assert_eq!(
            resolve_module_candidates("alt.rs", DirOwnership::Owned, &[seg("outer", None), seg("leaf", Some("custom.rs"))], Some(&empty))?,
            vec!["outer/custom.rs"]
        );
        assert_eq!(
            resolve_module_candidates("alt.rs", DirOwnership::Stem, &[seg("outer", None), seg("leaf", Some("custom.rs"))], Some(&empty))?,
            vec!["alt/outer/custom.rs"]
        );
        assert_eq!(
            resolve_module_candidates("sub/alt.rs", DirOwnership::Owned, &[seg("outer", None), seg("leaf", Some("custom.rs"))], Some(&empty))?,
            vec!["sub/outer/custom.rs"]
        );

        let audit_map = |entries: &[(&str, &str)]| -> Check<serde_json::Map<String, Value>> {
            let mut map = serde_json::Map::new();
            for (name, src) in entries {
                let (data, _) = audit(name, src, HashMap::new())?;
                map.insert((*name).to_owned(), data);
            }
            Ok(map)
        };

        // Low 1 named case, row 1: #[path = "alt.rs"] mod renamed; with only outer/custom.rs -> PASS.
        let lib_path_load = r#"#[cfg(test)] #[path = "alt.rs"] mod renamed;"#;
        let alt_body = r#"#[cfg(test)] mod outer { #[path = "custom.rs"] mod leaf; }"#;
        let row1_files = [("lib.rs", lib_path_load), ("alt.rs", alt_body), ("outer/custom.rs", "")];
        let row1_tree = PathTree::from_files_and_dirs(row1_files.iter().map(|(f, _)| *f), []);
        let row1_resolved = resolve_crate_modules(&audit_map(&row1_files)?, &row1_tree, true)?;
        assert!(row1_resolved.iter().any(|(k, c)| k == "alt.rs::outer::leaf" && c == &vec!["outer/custom.rs".to_owned()]));

        // Low 1 named case, row 2: only alt/outer/custom.rs supplied -> FAIL looking for outer/custom.rs.
        let row2_files = [("lib.rs", lib_path_load), ("alt.rs", alt_body), ("alt/outer/custom.rs", "")];
        let row2_tree = PathTree::from_files_and_dirs(row2_files.iter().map(|(f, _)| *f), []);
        let row2_err = match resolve_crate_modules(&audit_map(&row2_files)?, &row2_tree, true) {
            Ok(_) => return Err("expected missing outer/custom.rs failure".into()),
            Err(err) => err,
        };
        assert!(row2_err.contains("outer/custom.rs"), "unexpected row2 error: {row2_err}");

        // Ordinary file module control (no #[path]): keeps stem -> renamed/outer/custom.rs passes,
        // only outer/custom.rs fails.
        let lib_ordinary = r#"#[cfg(test)] mod renamed;"#;
        let ord_ok_files = [("lib.rs", lib_ordinary), ("renamed.rs", alt_body), ("renamed/outer/custom.rs", "")];
        let ord_ok_tree = PathTree::from_files_and_dirs(ord_ok_files.iter().map(|(f, _)| *f), []);
        let ord_resolved = resolve_crate_modules(&audit_map(&ord_ok_files)?, &ord_ok_tree, true)?;
        assert!(ord_resolved.iter().any(|(k, c)| k == "renamed.rs::outer::leaf" && c == &vec!["renamed/outer/custom.rs".to_owned()]));

        let ord_bad_files = [("lib.rs", lib_ordinary), ("renamed.rs", alt_body), ("outer/custom.rs", "")];
        let ord_bad_tree = PathTree::from_files_and_dirs(ord_bad_files.iter().map(|(f, _)| *f), []);
        let ord_bad_err = match resolve_crate_modules(&audit_map(&ord_bad_files)?, &ord_bad_tree, true) {
            Ok(_) => return Err("expected ordinary file module to require renamed/outer/custom.rs".into()),
            Err(err) => err,
        };
        assert!(ord_bad_err.contains("renamed/outer/custom.rs"), "unexpected ordinary error: {ord_bad_err}");

        // Inline #[path] wrapping an ordinary leaf `mod renamed;` keeps renamed's stem (alt_dir/renamed/leaf.rs).
        let lib_inline_path = r#"#[cfg(test)] #[path = "alt_dir"] mod wrap { mod renamed; }"#;
        let inline_child = r#"#[cfg(test)] mod leaf;"#;
        let inline_ok = [("lib.rs", lib_inline_path), ("alt_dir/renamed.rs", inline_child), ("alt_dir/renamed/leaf.rs", "")];
        let inline_ok_tree = PathTree::from_files_and_dirs(inline_ok.iter().map(|(f, _)| *f), []);
        resolve_crate_modules(&audit_map(&inline_ok)?, &inline_ok_tree, true)?;

        let inline_bad = [("lib.rs", lib_inline_path), ("alt_dir/renamed.rs", inline_child), ("alt_dir/leaf.rs", "")];
        let inline_bad_tree = PathTree::from_files_and_dirs(inline_bad.iter().map(|(f, _)| *f), []);
        assert!(resolve_crate_modules(&audit_map(&inline_bad)?, &inline_bad_tree, true).is_err());

        // Same file loaded both ordinary and via #[path] must satisfy both ownerships (matches rustc).
        let lib_dual = "mod dup;\n#[cfg(test)] #[path = \"dup.rs\"] mod dup_alt;\n";
        let dup_body = "#[cfg(test)] mod leaf;\n";
        let dual_both = [("lib.rs", lib_dual), ("dup.rs", dup_body), ("dup/leaf.rs", ""), ("leaf.rs", "")];
        let dual_both_tree = PathTree::from_files_and_dirs(dual_both.iter().map(|(f, _)| *f), []);
        resolve_crate_modules(&audit_map(&dual_both)?, &dual_both_tree, true)?;

        let dual_only_stem = [("lib.rs", lib_dual), ("dup.rs", dup_body), ("dup/leaf.rs", "")];
        let dual_only_stem_tree = PathTree::from_files_and_dirs(dual_only_stem.iter().map(|(f, _)| *f), []);
        assert!(resolve_crate_modules(&audit_map(&dual_only_stem)?, &dual_only_stem_tree, true).is_err());

        // Escape check under carried Owned ownership: alt.rs has depth 0, outer has depth 1,
        // so ../../escape.rs must escape crate root rather than silently popping a nonexistent alt stem.
        let alt_escape = r#"#[cfg(test)] mod outer { #[path = "../../escape.rs"] mod leaf; }"#;
        let escape_files = [("lib.rs", lib_path_load), ("alt.rs", alt_escape)];
        let escape_tree = PathTree::from_files_and_dirs(["lib.rs", "alt.rs"], ["outer"]);
        let escape_err = match resolve_crate_modules(&audit_map(&escape_files)?, &escape_tree, false) {
            Ok(_) => return Err("expected ../../escape.rs in #[path]-loaded alt.rs to escape crate root".into()),
            Err(err) => err,
        };
        assert!(escape_err.contains("escapes crate source root"), "unexpected escape error: {escape_err}");
        Ok(())
    }

    #[test]
    fn parent_traversal_requires_existing_directory_not_missing_or_file() -> Check<()> {
        let seg = |name: &str, path: Option<&str>| ModuleSegment { name: name.into(), path: path.map(str::to_owned) };
        let parent_decl = [seg("outer", None), seg("leaf", Some("../shared.rs"))];

        // Without a directory tree, `..` traversal is rejected as unverifiable (never silently folded).
        let no_tree_err = match resolve_module_candidates("lib.rs", DirOwnership::Owned, &parent_decl, None) {
            Ok(_) => return Err("expected unverifiable '..' without tree to fail".into()),
            Err(err) => err,
        };
        assert!(no_tree_err.contains("without directory tree"), "unexpected error: {no_tree_err}");

        // Low 2 missing directory: shared.rs present, no outer/ directory -> FAIL.
        let missing_tree = PathTree::from_files_and_dirs(["lib.rs", "shared.rs"], []);
        let missing_err = match resolve_module_candidates("lib.rs", DirOwnership::Owned, &parent_decl, Some(&missing_tree)) {
            Ok(_) => return Err("expected missing outer/ directory to fail".into()),
            Err(err) => err,
        };
        assert!(missing_err.contains("missing directory 'outer'"), "unexpected missing-dir error: {missing_err}");

        let mut cache = Cache::default();
        let lib_parent = r#"#[cfg(test)] mod outer { #[path = "../shared.rs"] mod leaf; }"#;
        assert!(cache.request(json!({"sources": {"lib.rs": lib_parent, "shared.rs": ""}, "files": ["lib.rs", "shared.rs"], "dirs": []})).is_err());

        // Low 2 regular file: #[path = "other.rs/../shared.rs"] with outer/other.rs and outer/shared.rs -> FAIL.
        let file_decl = [seg("outer", None), seg("leaf", Some("other.rs/../shared.rs"))];
        let file_tree = PathTree::from_files_and_dirs(["lib.rs", "outer/other.rs", "outer/shared.rs"], []);
        let file_err = match resolve_module_candidates("lib.rs", DirOwnership::Owned, &file_decl, Some(&file_tree)) {
            Ok(_) => return Err("expected regular file traversal outer/other.rs to fail".into()),
            Err(err) => err,
        };
        assert!(file_err.contains("non-directory 'outer/other.rs'"), "unexpected regular-file error: {file_err}");

        let lib_file = r#"#[cfg(test)] mod outer { #[path = "other.rs/../shared.rs"] mod leaf; }"#;
        assert!(
            cache
                .request(json!({
                    "sources": {"lib.rs": lib_file, "outer/other.rs": "", "outer/shared.rs": ""},
                    "files": ["lib.rs", "outer/other.rs", "outer/shared.rs"],
                    "dirs": ["outer"]
                }))
                .is_err()
        );

        // Low 2 real directory (empty directory on disk) -> PASS.
        let empty_dir_tree = PathTree::from_files_and_dirs(["lib.rs", "shared.rs"], ["outer"]);
        assert_eq!(resolve_module_candidates("lib.rs", DirOwnership::Owned, &parent_decl, Some(&empty_dir_tree))?, vec!["shared.rs"]);
        cache.request(json!({"sources": {"lib.rs": lib_parent, "shared.rs": ""}, "files": ["lib.rs", "shared.rs"], "dirs": ["outer"]}))?;

        // Low 2 real directory (non-empty directory implied by outer/keep.rs) -> PASS.
        let non_empty_tree = PathTree::from_files_and_dirs(["lib.rs", "shared.rs", "outer/keep.rs"], []);
        assert_eq!(resolve_module_candidates("lib.rs", DirOwnership::Owned, &parent_decl, Some(&non_empty_tree))?, vec!["shared.rs"]);

        // Multi-step `a/b/../../shared.rs`: `a/` existing with `a/b/` missing fails; `a/b/` existing passes.
        let multi_decl = [seg("leaf", Some("a/b/../../shared.rs"))];
        let partial_tree = PathTree::from_files_and_dirs(["lib.rs", "shared.rs"], ["a"]);
        assert!(resolve_module_candidates("lib.rs", DirOwnership::Owned, &multi_decl, Some(&partial_tree)).is_err());
        let full_tree = PathTree::from_files_and_dirs(["lib.rs", "shared.rs"], ["a/b"]);
        assert_eq!(resolve_module_candidates("lib.rs", DirOwnership::Owned, &multi_decl, Some(&full_tree))?, vec!["shared.rs"]);
        Ok(())
    }

    #[test]
    fn cfg_attr_parses_boolean_predicate_separately_from_applied_attrs() -> Check<()> {
        // Low 3 named case: path-free test module under #[cfg_attr(true, doc = "hello")] passes.
        for ok_src in [
            r#"#[cfg(test)] mod outer { #[cfg_attr(true, doc = "hello")] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(false, doc = "hello")] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(test, doc = "hello")] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(all(true, not(false)), allow(dead_code))] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(true, cfg_attr(false, doc = "hello"))] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(true, doc = "a", allow(dead_code))] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(true,)] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(false, unsafe(no_mangle))] mod leaf; }"#,
            r#"#[cfg(test)] #[cfg_attr(true, doc = "hello")] mod outer { mod leaf; }"#,
        ] {
            let (data, _) = audit("lib.rs", ok_src, HashMap::new())?;
            assert_eq!(data["test_modules"], json!([["outer", "leaf"]]), "failed for: {ok_src}");
        }

        // Conditional paths inside cfg_attr (including boolean predicates and nested cfg_attr) still fail closed.
        for bad_cond_path in [
            r#"#[cfg(test)] mod outer { #[cfg_attr(test, path = "custom.rs")] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(true, path = "custom.rs")] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(false, path = "custom.rs")] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(true, doc = "hello", path = "custom.rs")] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(true, cfg_attr(false, path = "custom.rs"))] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(true, r#path = "custom.rs")] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(true, r#cfg_attr(true, path = "custom.rs"))] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(false, unsafe(path = "custom.rs"))] mod leaf; }"#,
        ] {
            let err = match audit("lib.rs", bad_cond_path, HashMap::new()) {
                Ok(_) => return Err(format!("expected conditional path failure for: {bad_cond_path}")),
                Err(err) => err,
            };
            assert!(err.contains("conditional path attribute is unsupported"), "unexpected error for {bad_cond_path}: {err}");
        }

        // Malformed cfg_attr forms fail closed.
        for bad_cfg_attr in [
            r#"#[cfg(test)] mod outer { #[cfg_attr(true)] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr()] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(123, doc = "hello")] mod leaf; }"#,
            r#"#[cfg(test)] mod outer { #[cfg_attr(true, cfg_attr(true))] mod leaf; }"#,
        ] {
            assert!(audit("lib.rs", bad_cfg_attr, HashMap::new()).is_err(), "expected failure for: {bad_cfg_attr}");
        }
        Ok(())
    }
}
