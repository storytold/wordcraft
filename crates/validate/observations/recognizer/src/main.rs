//! Closed syntax recognition for the observation gate. Unknown syntax is an error.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod semantics;

use proc_macro2::{Delimiter, Group, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    io::{self, BufRead, Write},
    path::{Component, Path as FsPath, PathBuf},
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

// Rust normalizes identifiers, while the audit keys its maps by spelling. ASCII names
// have a unique spelling after removing r#. Check both sides of the template before
// dummy expansion, including capture uses nested inside groups. Leave arguments alone.
fn ascii_captures(stream: TokenStream) -> bool {
    let mut pending = vec![stream];
    while let Some(group) = pending.pop() {
        let mut dollar = false;
        for token in group {
            match &token {
                TokenTree::Ident(name) if dollar && !ident(name).is_ascii() => return false,
                TokenTree::Group(g) => pending.push(g.stream()),
                _ => {}
            }
            dollar = matches!(token, TokenTree::Punct(p) if p.as_char() == '$');
        }
    }
    true
}

fn bad(kind: &str, node: &impl ToTokens) -> String {
    format!("unrecognized {kind}: {}", tokens(node).chars().take(180).collect::<String>())
}

#[derive(Clone)]
struct Template {
    // Preserve token spelling, including raw identifiers and literal forms, in cache seeds.
    text: String,
    matcher: Vec<TokenTree>,
    fixed_matcher: Option<Vec<(String, bool)>>,
    body: TokenStream,
}

impl Template {
    fn cache_fixed_matcher(&mut self) {
        self.fixed_matcher = Some(
            self.matcher
                .iter()
                .map(|token| {
                    let spelling = tokens(token);
                    let ascii = spelling.is_ascii();
                    (spelling, ascii)
                })
                .collect(),
        );
    }
}

fn strip_spans(stream: TokenStream) -> TokenStream {
    stream
        .into_iter()
        .map(|tree| match tree {
            TokenTree::Group(group) => {
                let mut stripped = Group::new(group.delimiter(), strip_spans(group.stream()));
                stripped.set_span(Span::call_site());
                TokenTree::Group(stripped)
            }
            TokenTree::Ident(mut ident) => {
                ident.set_span(Span::call_site());
                TokenTree::Ident(ident)
            }
            TokenTree::Punct(mut punct) => {
                punct.set_span(Span::call_site());
                TokenTree::Punct(punct)
            }
            TokenTree::Literal(mut literal) => {
                literal.set_span(Span::call_site());
                TokenTree::Literal(literal)
            }
        })
        .collect()
}

enum TemplateError {
    Identity(String),
    Unsupported(String),
}

impl TemplateError {
    fn into_message(self) -> String {
        match self {
            Self::Identity(msg) | Self::Unsupported(msg) => msg,
        }
    }
}

// No repetition, alternative arms, nested matchers, or non-ident/literal fragments.
// Every accepted template is instantiated and parsed, including unused definitions.
fn template_checked(mac: &Macro) -> std::result::Result<(Template, usize), (TemplateError, usize)> {
    let ts: Vec<_> = mac.tokens.clone().into_iter().collect();
    match ts.as_slice() {
        [TokenTree::Group(matcher), TokenTree::Punct(eq), TokenTree::Punct(gt), TokenTree::Group(body), rest @ ..]
            if matcher.delimiter() == Delimiter::Parenthesis
                && eq.as_char() == '='
                && gt.as_char() == '>'
                && body.delimiter() == Delimiter::Brace
                && (rest.is_empty() || matches!(rest, [TokenTree::Punct(p)] if p.as_char() == ';')) =>
        {
            let result = Template {
                text: mac.tokens.to_string(),
                matcher: strip_spans(matcher.stream()).into_iter().collect(),
                fixed_matcher: None,
                body: strip_spans(body.stream()),
            };
            // The definition-time dummy instantiation is substitution
            // output too (FredApps #10792). It runs in counting mode —
            // charged through the same checked substitution but never
            // materialized — and its spent bytes are returned on success
            // and failure alike, so the caller debits the work a failed
            // probe already performed instead of dropping its charges.
            match instantiate_checked(&result, None, usize::MAX, false) {
                (Ok(_), spent) => Ok((result, spent)),
                (Err(e), spent) => Err((e, spent)),
            }
        }
        _ => Err((TemplateError::Unsupported(bad("macro definition", mac)), 0)),
    }
}

fn template(mac: &Macro) -> Check<Template> {
    template_checked(mac).map(|(t, _)| t).map_err(|(e, _)| e.into_message())
}

fn match_captures(template: &Template, args: Option<TokenStream>) -> std::result::Result<HashMap<String, TokenTree>, TemplateError> {
    let mut input = args.map(|a| a.into_iter());
    let mut captures = HashMap::new();
    let mut non_ascii_capture: Option<String> = None;
    let mut matcher = template.matcher.iter().enumerate();
    while let Some((index, token)) = matcher.next() {
        if matches!(token, TokenTree::Punct(p) if p.as_char() == '$') {
            let (Some((_, TokenTree::Ident(name))), Some((_, TokenTree::Punct(colon))), Some((_, TokenTree::Ident(kind)))) =
                (matcher.next(), matcher.next(), matcher.next())
            else {
                return Err(TemplateError::Unsupported("unsupported macro matcher".into()));
            };
            if colon.as_char() != ':' {
                return Err(TemplateError::Unsupported("unsupported macro fragment".into()));
            }
            let cap_name = ident(name);
            if !cap_name.is_ascii() {
                if non_ascii_capture.as_deref().is_some_and(|prev| prev != cap_name) {
                    return Err(TemplateError::Identity("macro capture name identity cannot be verified".into()));
                }
                non_ascii_capture = Some(cap_name.clone());
            }
            let dummy: TokenStream = match ident(kind).as_str() {
                "ident" => "AuditPlaceholder".parse(),
                "literal" => "10".parse(),
                _ => return Err(TemplateError::Unsupported("unsupported macro fragment kind".into())),
            }
            .map_err(|e| TemplateError::Unsupported(format!("macro placeholder: {e}")))?;
            let value = if let Some(ref mut args) = input {
                args.next().ok_or_else(|| TemplateError::Unsupported("missing macro argument".into()))?
            } else {
                dummy.into_iter().next().ok_or_else(|| TemplateError::Unsupported("missing placeholder".into()))?
            };
            let valid = match ident(kind).as_str() {
                "ident" => matches!(value, TokenTree::Ident(_)),
                "literal" => matches!(value, TokenTree::Literal(_)),
                _ => false,
            };
            if !valid || captures.insert(cap_name, value).is_some() {
                return Err(TemplateError::Unsupported("unsupported macro argument".into()));
            }
        } else {
            if !matches!(token, TokenTree::Ident(_) | TokenTree::Punct(_)) {
                return Err(TemplateError::Unsupported("unsupported macro matcher token".into()));
            }
            if let Some(ref mut args) = input {
                let Some(arg) = args.next() else {
                    return Err(TemplateError::Unsupported("macro argument mismatch".into()));
                };
                let fixed = template.fixed_matcher.as_ref().and_then(|fixed| fixed.get(index));
                let expected = fixed.map_or_else(|| Cow::Owned(tokens(token)), |(spelling, _)| Cow::Borrowed(spelling.as_str()));
                let actual = tokens(&arg);
                if actual != expected.as_ref() {
                    if !fixed.map_or_else(|| expected.is_ascii(), |(_, ascii)| *ascii) || !actual.is_ascii() {
                        return Err(TemplateError::Identity("macro matcher token identity cannot be verified".into()));
                    }
                    return Err(TemplateError::Unsupported("macro argument mismatch".into()));
                }
            }
        }
    }
    if input.is_some_and(|mut a| a.next().is_some()) {
        return Err(TemplateError::Unsupported("extra macro arguments".into()));
    }
    Ok(captures)
}

// Instantiates a template, charging the substitution against `budget`
// (see substitute_checked). Returns the expanded stream — empty in
// counting mode — together with the bytes the substitution spent; the
// spent count is returned on failure exits too, so work performed
// before an unsupported token or a budget stop is never dropped.
fn instantiate_checked(
    template: &Template,
    args: Option<TokenStream>,
    budget: usize,
    collect: bool,
) -> (std::result::Result<TokenStream, TemplateError>, usize) {
    let captures = match match_captures(template, args) {
        Ok(captures) => captures,
        Err(e) => return (Err(e), 0),
    };
    // FredApps #10792: substitution is charged a proportional budget on
    // expanded output size (see substitute_checked), so one invocation
    // whose body re-uses a large capture many times is rejected before
    // the expanded bytes are allocated, not after they are copied.
    let capture_bytes: HashMap<String, usize> = captures.iter().map(|(name, value)| (name.clone(), token_tree_bytes(value))).collect();
    let mut budget = budget;
    match substitute_checked(template.body.clone(), &captures, &capture_bytes, &mut budget, collect) {
        Ok((stream, spent)) => (Ok(stream), spent),
        Err((e, spent)) => (Err(e), spent),
    }
}

fn instantiate(template: &Template, args: Option<TokenStream>) -> Check<TokenStream> {
    let (expanded, _) = instantiate_checked(template, args, MAX_MACRO_EXPANSION_BYTES, true);
    expanded.map_err(TemplateError::into_message)
}

// Instantiates against a caller-chosen per-substitution budget and
// returns the bytes the substitution spent (its counted output size)
// alongside the expanded stream, so the caller can debit them against
// a cumulative budget instead of recounting the emitted stream.
fn instantiate_with_budget(
    template: &Template,
    args: Option<TokenStream>,
    budget: usize,
) -> std::result::Result<(TokenStream, usize), TemplateError> {
    let (expanded, spent) = instantiate_checked(template, args, budget, true);
    expanded.map(|stream| (stream, spent))
}

struct ByteCounter(usize);

impl std::fmt::Write for ByteCounter {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0 += text.len();
        Ok(())
    }
}

// Byte size of a token's RAW spelling (a raw identifier keeps its `r#`
// prefix, unlike the unrawed identity form), counted through a
// non-allocating formatter so sizing a large literal does not copy it.
fn token_tree_bytes(tree: &TokenTree) -> usize {
    match tree {
        TokenTree::Group(g) => 2 + g.stream().into_iter().map(|t| token_tree_bytes(&t)).sum::<usize>(),
        _ => {
            let mut counter = ByteCounter(0);
            let _ = std::fmt::Write::write_fmt(&mut counter, format_args!("{tree}"));
            counter.0
        }
    }
}

fn charge_expansion(budget: &mut usize, bytes: usize) -> std::result::Result<(), TemplateError> {
    if bytes > *budget {
        return Err(TemplateError::Unsupported("macro expansion budget exceeded".into()));
    }
    *budget -= bytes;
    Ok(())
}

// Substitutes captures into a template body, charging every emitted
// token's raw-spelling size against `budget` BEFORE the token is cloned
// or copied (FredApps #10792: a proportional budget checked before
// copying expanded tokens). With `collect` false the substitution only
// counts: nothing is materialized. Returns the expanded stream (empty
// when not collecting) and the bytes spent; the spent count is returned
// on EVERY exit — success, budget exhaustion, and unsupported-token
// errors alike — so no exit leaves its charges behind.
fn substitute_checked(
    stream: TokenStream,
    captures: &HashMap<String, TokenTree>,
    capture_bytes: &HashMap<String, usize>,
    budget: &mut usize,
    collect: bool,
) -> std::result::Result<(TokenStream, usize), (TemplateError, usize)> {
    let start = *budget;
    let mut out = TokenStream::new();
    let mut input = stream.into_iter();
    while let Some(token) = input.next() {
        match token {
            TokenTree::Punct(p) if p.as_char() == '$' => {
                let Some(TokenTree::Ident(name)) = input.next() else {
                    return Err((TemplateError::Unsupported("unsupported macro substitution".into()), start - *budget));
                };
                let cap_name = ident(&name);
                let Some(value) = captures.get(&cap_name) else {
                    if !cap_name.is_ascii() {
                        return Err((TemplateError::Identity("macro capture name identity cannot be verified".into()), start - *budget));
                    }
                    return Err((TemplateError::Unsupported("unknown macro capture".into()), start - *budget));
                };
                // Charge the captured token's expanded size BEFORE
                // cloning it into the output: a body that re-uses one
                // large literal many times is rejected once the charges
                // pass the budget, having allocated only a bounded
                // prefix of the expansion.
                if let Err(e) = charge_expansion(budget, capture_bytes.get(&cap_name).copied().unwrap_or(0)) {
                    return Err((e, start - *budget));
                }
                if collect {
                    out.extend([value.clone()]);
                }
            }
            TokenTree::Group(g) => {
                if let Err(e) = charge_expansion(budget, 2) {
                    return Err((e, start - *budget));
                }
                let (inner, _) = match substitute_checked(g.stream(), captures, capture_bytes, budget, collect) {
                    Ok(pair) => pair,
                    Err((e, _)) => return Err((e, start - *budget)),
                };
                if collect {
                    out.extend([TokenTree::Group(Group::new(g.delimiter(), inner))]);
                }
            }
            token => {
                if let Err(e) = charge_expansion(budget, token_tree_bytes(&token)) {
                    return Err((e, start - *budget));
                }
                if collect {
                    out.extend([token]);
                }
            }
        }
    }
    Ok((out, start - *budget))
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
    modules: Vec<String>,
    templates: HashMap<String, Template>,
    non_ascii_macro: Option<String>,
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
        if !matches!(name.as_str(), "doc" | "derive" | "default" | "allow" | "deny" | "forbid" | "cfg" | "inline" | "cold") {
            self.fail(bad("attribute", attr));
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
                    && m.attrs.iter().any(|a| matches!(&a.meta, Meta::List(l) if l.path.is_ident("cfg") && l.tokens.to_string() == "test")) => {} // Inline unit tests are explicitly outside the production audit.
            Item::Mod(m) if m.content.is_none() => {
                self.modules.push(ident(&m.ident));
                visit::visit_item_mod(self, m);
            }
            Item::Macro(m) if tokens(&m.mac.path) == "macro_rules" => {
                let Some(name) = &m.ident else {
                    self.fail(bad("macro definition", m));
                    return;
                };
                let name = ident(name);
                if !name.is_ascii() {
                    self.fail("macro name identity cannot be verified".into());
                    return;
                }
                if matches!(name.as_str(), "format" | "vec" | "matches" | "debug_assert") {
                    self.fail("standard expression macro shadowing is outside the closed grammar".into());
                    return;
                }
                if !ascii_captures(m.mac.tokens.clone()) {
                    self.fail("macro capture identity cannot be verified".into());
                    return;
                }
                match template(&m.mac) {
                    Ok(t) => {
                        match instantiate(&t, None) {
                            Ok(stream) => {
                                self.scope.push(format!("<template {name}>"));
                                self.expanded_items(stream);
                                self.scope.pop();
                            }
                            Err(e) => self.fail(e),
                        }
                        if self.templates.insert(name, t).is_some() {
                            self.fail("macro shadowing is unsupported".into());
                        }
                    }
                    Err(e) => self.fail(e),
                }
            }
            Item::Macro(m) => {
                let name = tokens(&m.mac.path);
                if !name.is_ascii() {
                    self.fail("macro name identity cannot be verified".into());
                    return;
                }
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
        if !path.is_ascii() {
            self.fail("macro name identity cannot be verified".into());
            return;
        }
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
        modules: vec![],
        non_ascii_macro: templates.keys().find(|k| !k.is_ascii()).cloned(),
        templates,
        depth: 0,
        in_unit: 0,
        syntax_depth: 0,
    };
    audit.visit_file(&file);
    if let Some(e) = audit.error {
        return Err(e);
    }
    Ok((
        json!({"units":audit.units,"surface":audit.surface,"enum_variants":audit.enum_variants,"collection_fields":audit.collection_fields,"modules":audit.modules,"readers":audit.readers}),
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
        let sources = value.as_object().ok_or("expected source map")?;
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
        Ok(Value::Object(result))
    }
}

const MAX_MACRO_DEPTH: usize = 32;
const MAX_MACRO_EXPANSIONS: usize = 10_000;
const MAX_MACRO_ITEMS: usize = 100_000;
// Per-substitution budget on expanded output bytes, charged before tokens
// are cloned/emitted in substitute_checked (FredApps #10792).
const MAX_MACRO_EXPANSION_BYTES: usize = 1_048_576;
// Cumulative expanded-output bytes across all substitutions in one
// fn_spans request, including definition-time dummy instantiations and
// the spent bytes of substitutions that fail partway.
const MAX_MACRO_EXPANDED_BYTES: usize = 8_388_608;

#[derive(Default)]
struct FnSpansState {
    defined_macros: HashSet<String>,
    opaque_signature_macros: HashSet<String>,
    templates: HashMap<String, Template>,
    macro_fns: Vec<String>,
    expansions: usize,
    emitted_items: usize,
    expanded_bytes: usize,
    incomplete: bool,
    // Macro and attribute names this file and its companions looked up in
    // the inherited scope chain. A revisited companion compares only these.
    queried: HashSet<String>,
}

fn has_attr(attrs: &[Attribute], name: &str) -> bool {
    attrs.iter().any(|attr| attr.path().get_ident().is_some_and(|id| ident(id) == name))
}

fn has_condition(attrs: &[Attribute]) -> bool {
    has_attr(attrs, "cfg") || has_attr(attrs, "cfg_attr")
}

fn inert_target_attr(attr: &Attribute) -> bool {
    let Some(name) = attr.path().get_ident() else { return false };
    match (&attr.meta, ident(name).as_str()) {
        (Meta::NameValue(meta), "doc") => matches!(meta.value, Expr::Lit(ExprLit { lit: Lit::Str(_), .. })),
        (Meta::List(_), "allow" | "expect" | "warn" | "deny" | "forbid") => true,
        _ => false,
    }
}

fn bare_cfg(attr: &Attribute, condition: &str) -> bool {
    matches!(&attr.meta, Meta::List(meta) if meta.path.is_ident("cfg")
        && syn::parse2::<Ident>(meta.tokens.clone()).is_ok_and(|name| name == condition))
}

// A source snapshot is optional; a bare span request never opens files. Paths
// are relative to the snapshot root, and ambiguous or missing edges refuse.
struct SpanSource<'a> {
    path: PathBuf,
    module_dir: PathBuf,
    sources: &'a serde_json::Map<String, Value>,
    observation_contract: Option<&'a Template>,
    included: bool,
    test_module: bool,
}

struct MacroNames<'a> {
    local: HashSet<String>,
    imports: &'a ImportPresence,
    parent: Option<&'a MacroNames<'a>>,
}

// The evidence a companion scan depended on. A second edge to the same file
// is admitted only when it would have supplied exactly the same evidence.
#[derive(PartialEq, Eq)]
struct CompanionContext {
    module_dir: PathBuf,
    test_module: bool,
    contract: Option<String>,
    // Names the companion subtree queried, with the parent chain's
    // (definition, import) evidence for each. None while the scan runs.
    conflicts: Option<Vec<(String, bool, bool)>>,
}

impl CompanionContext {
    fn conflicts(&mut self, queried: &HashSet<String>, parent: Option<&MacroNames<'_>>) {
        let mut conflicts: Vec<_> = queried
            .iter()
            .filter_map(|name| {
                let definition = parent.is_some_and(|names| names.contains(name));
                let import = parent.is_some_and(|names| names.imports.collides(name) || names.inherited_import(name));
                (definition || import).then(|| (name.clone(), definition, import))
            })
            .collect();
        conflicts.sort_unstable();
        self.conflicts = Some(conflicts);
    }
}

impl MacroNames<'_> {
    fn contains(&self, name: &str) -> bool {
        self.local.contains(name) || self.inherited(name)
    }

    fn inherited(&self, name: &str) -> bool {
        self.parent.is_some_and(|parent| parent.contains(name))
    }

    fn nonempty(&self) -> Option<&Self> {
        if self.local.is_empty() && self.imports.names.is_empty() && !self.imports.non_ascii { self.parent } else { Some(self) }
    }

    fn inherited_import(&self, name: &str) -> bool {
        self.parent.is_some_and(|parent| parent.imports.collides(name) || parent.inherited_import(name))
    }
}

fn source_path(path: &FsPath) -> Option<PathBuf> {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => clean.push(name),
            Component::CurDir => (),
            Component::ParentDir if clean.pop() => (),
            _ => return None,
        }
    }
    Some(clean)
}

#[derive(Default)]
struct ImportPresence {
    names: HashSet<String>,
    non_ascii: bool,
    glob: bool,
    root_glob: bool,
    other_glob: bool,
    includes: Vec<LitStr>,
    macro_names: HashSet<String>,
}

impl ImportPresence {
    fn use_tree(&mut self, tree: &UseTree, prefix: Option<&Ident>, from_super: bool) {
        let name = match tree {
            UseTree::Path(path) => {
                self.use_tree(&path.tree, Some(&path.ident), from_super && prefix.is_none() && path.ident == "super");
                return;
            }
            UseTree::Group(group) => {
                for item in &group.items {
                    self.use_tree(item, prefix, from_super);
                }
                return;
            }
            // Grouping does not change the name introduced by `path::{self}`.
            UseTree::Name(name) if name.ident == "self" => prefix.unwrap_or(&name.ident),
            UseTree::Name(name) => &name.ident,
            UseTree::Rename(rename) => &rename.rename,
            UseTree::Glob(_) => {
                self.glob = true;
                self.other_glob |= !from_super || prefix.is_none();
                return;
            }
        };
        let name = ident(name);
        self.non_ascii |= !name.is_ascii();
        self.names.insert(name);
    }

    fn collides(&self, name: &str) -> bool {
        self.non_ascii || self.names.contains(name)
    }
}

impl<'ast> Visit<'ast> for ImportPresence {
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        self.use_tree(&item.tree, None, item.leading_colon.is_none());
    }

    fn visit_item_macro(&mut self, item: &'ast ItemMacro) {
        if let Some(name) = &item.ident {
            self.macro_names.insert(ident(name));
        } else if item.mac.path.get_ident().is_some_and(|id| ident(id) == "include")
            && let Ok(path) = syn::parse2::<LitStr>(item.mac.tokens.clone())
        {
            self.includes.push(path);
        }
    }
}

fn include_path(file: &FsPath, literal: &LitStr) -> Option<PathBuf> {
    source_path(&file.parent()?.join(literal.value()))
}

struct SpanSnapshot<'a> {
    sources: &'a serde_json::Map<String, Value>,
    files: HashMap<PathBuf, File>,
}

impl SpanSnapshot<'_> {
    fn file(&mut self, path: &FsPath) -> Check<Option<&File>> {
        if !self.files.contains_key(path) {
            let Some(text) = path.to_str().and_then(|name| self.sources.get(name)).and_then(Value::as_str) else { return Ok(None) };
            let file = syn::parse_file(text).map_err(|e| format!("Rust parse failed in span companion: {e}"))?;
            self.files.insert(path.to_path_buf(), file);
        }
        Ok(self.files.get(path))
    }
}

// Gather possible item-splice imports before admitting surrounding calls.
// Discovery supplies vetoes only; the surface walk still admits each edge.
fn splice_imports(
    imports: &mut ImportPresence,
    includes: Vec<LitStr>,
    path: &FsPath,
    sources: &mut SpanSnapshot<'_>,
    seen: &mut HashSet<PathBuf>,
    depth: usize,
) -> Check<()> {
    if depth >= MAX_MACRO_DEPTH {
        return Ok(());
    }
    for literal in includes {
        let Some(path) = include_path(path, &literal) else { continue };
        if seen.insert(path.clone())
            && let Some(file) = sources.file(&path)?
        {
            imports.visit_file(file);
            let nested = std::mem::take(&mut imports.includes);
            splice_imports(imports, nested, &path, sources, seen, depth + 1)?;
        }
    }
    Ok(())
}

// Opaque tokens can contain scope-moving syntax even when the surrounding AST
// only sees macro arguments or metadata. Literals are never scanned as text.
fn opaque_surface(stream: TokenStream, output: bool, definition: bool) -> bool {
    let mut iter = stream.into_iter().peekable();
    while let Some(tree) = iter.next() {
        match tree {
            TokenTree::Ident(id) => {
                let name = ident(&id);
                // These tokens are data in the template. If instantiated,
                // the call itself must qualify for the stringify exception.
                if definition && name == "stringify" && matches!(iter.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '!') {
                    iter.next();
                    if matches!(iter.peek(), Some(TokenTree::Group(_))) {
                        iter.next();
                    }
                }
                if output && name == "use" || name == "macro_rules" && matches!(iter.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '!') {
                    return false;
                }
            }
            TokenTree::Punct(p) if p.as_char() == '#' => {
                if matches!(iter.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '!') {
                    iter.next();
                }
                if let Some(TokenTree::Group(g)) = iter.peek()
                    && g.delimiter() == Delimiter::Bracket
                    && !scope_free_meta(g.stream())
                {
                    return false;
                }
            }
            TokenTree::Group(group) if !opaque_surface(group.stream(), output, definition) => return false,
            _ => (),
        }
    }
    true
}

// The signature exception requires inert input and, for a visible local
// definition, a template with no nested invocation or scope-changing syntax.
fn inert_signature_tokens(stream: TokenStream) -> bool {
    let mut trees = stream.into_iter().peekable();
    while let Some(tree) = trees.next() {
        match tree {
            TokenTree::Ident(id) if matches!(ident(&id).as_str(), "use" | "mod" | "macro_rules") => return false,
            TokenTree::Ident(_) if matches!(trees.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '!') => return false,
            TokenTree::Group(group) if !inert_signature_tokens(group.stream()) => return false,
            _ => (),
        }
    }
    true
}

fn scope_free_meta(stream: TokenStream) -> bool {
    stream.into_iter().all(|tree| match tree {
        TokenTree::Ident(id) => !matches!(ident(&id).as_str(), "macro_use" | "macro_export"),
        TokenTree::Group(group) => scope_free_meta(group.stream()),
        _ => true,
    })
}

// Syntax-only discovery. A separate pass over each sibling list handles its
// root definitions/calls, so recursive calls in output use the same admission
// even when the original call was in a block, module or associated item.
struct SpanSurface<'a, 'src> {
    state: &'a mut FnSpansState,
    imports: &'a ImportPresence,
    file_has_glob: bool,
    source: Option<&'a SpanSource<'src>>,
    macro_names: &'a MacroNames<'a>,
    seen: &'a mut HashMap<(PathBuf, bool), (CompanionContext, HashSet<String>)>,
    inline_modules: &'a mut Vec<String>,
    depth: usize,
    output: bool,
    companion: bool,
    included: bool,
    signature: bool,
    test_module: bool,
    test_fn: bool,
    macro_arguments: bool,
    error: Check<()>,
}

impl SpanSurface<'_, '_> {
    fn items(&mut self, items: &[Item], root: bool) -> Check<()> {
        for item in items {
            if self.output {
                self.count_item()?;
            }
            match item {
                Item::Macro(m) if let Some(name) = &m.ident => {
                    let name = ident(name);
                    if !name.is_ascii() {
                        return Err("macro name identity cannot be verified".into());
                    }
                    if self.output && self.state.defined_macros.contains(&name) {
                        return Err("macro shadowing is unsupported".into());
                    }
                    self.state.incomplete |= !opaque_surface(m.mac.tokens.clone(), self.output, !self.output);
                    self.state.incomplete |= !root || self.included || self.output || has_condition(&m.attrs) || !m.mac.path.is_ident("macro_rules");
                    for attr in &m.attrs {
                        self.visit_attribute(attr);
                    }
                    reject_non_ascii_captures(m.mac.tokens.clone())?;
                    if root && !self.output {
                        self.state.collect_definition(m)?;
                    }
                }
                Item::Macro(m) => self.call(&m.mac, &m.attrs, root, false)?,
                Item::Fn(f) if root && self.output && !self.companion => {
                    self.state.macro_fns.push(ident(&f.sig.ident));
                    self.state.incomplete |= has_condition(&f.attrs);
                    visit::visit_item(self, item);
                }
                Item::Verbatim(_) => self.state.incomplete = true,
                Item::Use(item) if self.output || self.macro_arguments => {
                    self.state.incomplete = true;
                    for attr in &item.attrs {
                        self.visit_attribute(attr);
                    }
                }
                _ => visit::visit_item(self, item),
            }
            self.error.clone()?;
        }
        Ok(())
    }

    fn count_item(&mut self) -> Check<()> {
        self.state.emitted_items += 1;
        if self.state.emitted_items > MAX_MACRO_ITEMS {
            return Err("macro expansion budget exceeded".into());
        }
        Ok(())
    }

    fn call(&mut self, mac: &Macro, attrs: &[Attribute], root: bool, statement: bool) -> Check<()> {
        let path = mac.path.get_ident().map_or_else(|| tokens(&mac.path), ident);
        if !path.is_ascii() {
            return Err("non-ASCII item macro identity cannot be verified".into());
        }
        self.state.queried.insert(path.clone());
        let inherited = self.macro_names.inherited(&path);
        let local_definition = self.macro_names.local.contains(&path) || self.state.defined_macros.contains(&path);
        let collision = self.imports.collides(&path)
            || self.macro_names.inherited_import(&path)
            || inherited && (path != "observation_contract" || local_definition);
        let no_local_definition = !collision && !inherited && !local_definition;
        let ordinary_statement = statement && ordinary_macro(&path) && (!self.output || matches!(path.as_str(), "format" | "matches"));
        self.call_attrs(attrs, ordinary_statement && no_local_definition);
        if path == "include"
            && !root
            && !statement
            && !self.output
            && !self.macro_arguments
            && no_local_definition
            && !self.file_has_glob
            // The supplied test splice may import its inspected parent.
            // The glob still vetoes all surrounding below-root templates.
            && (!self.imports.glob || self.test_module && !self.imports.other_glob)
        {
            if let Ok(path) = syn::parse2::<LitStr>(mac.tokens.clone())
                && let Some(source) = self.source
                && let Some(path) = include_path(&source.path, &path)
            {
                let dir = path.parent().map(FsPath::to_path_buf);
                return self.companion_file(path, dir, true);
            }
            self.state.incomplete = true;
            return Ok(());
        }
        if no_local_definition {
            if ordinary_statement {
                return self.ordinary_arguments(&path, mac);
            }
            if root
                && self.companion
                && !self.included
                && path == "thread_local"
                && !self.imports.glob
                && !has_condition(attrs)
                && let Ok(item) = syn::parse2::<ItemStatic>(mac.tokens.clone())
                && item.attrs.is_empty()
            {
                self.visit_item_static(&item);
                return self.error.clone();
            }
        }
        if statement && !collision && !local_definition && self.observation_contract(&path, mac) {
            return Ok(());
        }
        let empty_contract = statement && path == "observation_contract" && self.state.templates.get(&path).is_some_and(|t| t.body.is_empty());
        if collision || self.imports.root_glob || !root && self.imports.glob && !empty_contract {
            self.state.incomplete = true;
            return Ok(());
        }
        let Some(template) = self.state.templates.get(&path) else {
            self.state.incomplete = true;
            return Ok(());
        };
        self.state.expansions += 1;
        if self.state.expansions > MAX_MACRO_EXPANSIONS {
            return Err("macro expansion budget exceeded".into());
        }
        if self.depth >= MAX_MACRO_DEPTH {
            return Err("macro expansion depth exceeded".into());
        }
        let budget = MAX_MACRO_EXPANSION_BYTES.min(MAX_MACRO_EXPANDED_BYTES.saturating_sub(self.state.expanded_bytes));
        let (expanded, spent) = instantiate_with_budget(template, Some(mac.tokens.clone()), budget).map_err(TemplateError::into_message)?;
        self.state.debit_expanded(spent)?;
        let mut surface = SpanSurface {
            state: self.state,
            imports: self.imports,
            file_has_glob: self.file_has_glob,
            source: self.source,
            seen: self.seen,
            macro_names: self.macro_names,
            inline_modules: self.inline_modules,
            depth: self.depth + 1,
            output: true,
            companion: self.companion,
            included: self.included,
            signature: false,
            test_module: self.test_module,
            test_fn: false,
            macro_arguments: self.macro_arguments,
            error: Ok(()),
        };
        match syn::parse2::<File>(expanded.clone()) {
            Ok(file) => {
                surface.state.incomplete |= has_condition(&file.attrs);
                for attr in &file.attrs {
                    surface.visit_attribute(attr);
                }
                surface.items(&file.items, root)
            }
            Err(_) if statement => match Block::parse_within.parse2(expanded) {
                Ok(stmts) => {
                    for stmt in &stmts {
                        surface.visit_stmt(stmt);
                    }
                    surface.error
                }
                Err(_) => {
                    surface.state.incomplete = true;
                    Ok(())
                }
            },
            Err(e) => Err(format!("unsupported item macro expansion: {e}")),
        }
    }

    fn call_attrs(&mut self, attrs: &[Attribute], ordinary: bool) {
        for attr in attrs {
            self.visit_attribute(attr);
        }
        if has_condition(attrs) {
            // Even in isolated tests only the Unix guard on an admitted
            // ordinary call is allowed. Its arguments still get visited.
            self.state.incomplete |= !(ordinary
                && self.companion
                && self.test_module
                && self.test_fn
                && !self.output
                && attrs.iter().all(|attr| bare_cfg(attr, "unix") || inert_target_attr(attr)));
        }
    }

    fn ordinary_arguments(&mut self, path: &str, mac: &Macro) -> Check<()> {
        let args = mac.tokens.clone();
        if path == "stringify" {
            self.state.incomplete |= self.imports.glob;
            return Ok(());
        }
        if path == "cfg" {
            self.state.incomplete |= syn::parse2::<Meta>(args).is_err() || !scope_free_meta(mac.tokens.clone());
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.macro_arguments, true);
        if path == "matches" {
            match matches_arguments.parse2(args) {
                Ok((value, pattern, guard)) => {
                    self.visit_expr(&value);
                    self.visit_pat(&pattern);
                    if let Some(guard) = &guard {
                        self.visit_expr(guard);
                    }
                }
                Err(_) => self.state.incomplete = true,
            }
        } else {
            match (|input: parse::ParseStream<'_>| expression_arguments(input, path == "vec")).parse2(args) {
                Ok(args) => {
                    for expr in &args {
                        self.visit_expr(expr);
                    }
                }
                Err(_) => self.state.incomplete = true,
            }
        }
        self.macro_arguments = previous;
        self.error.clone()
    }

    fn observation_contract(&self, path: &str, mac: &Macro) -> bool {
        if path != "observation_contract" || self.imports.root_glob {
            return false;
        }
        let Some(template) = self.source.and_then(|source| source.observation_contract) else {
            return false;
        };
        match_captures(template, Some(mac.tokens.clone())).is_ok()
    }

    fn companion_file(&mut self, path: PathBuf, module_dir: Option<PathBuf>, included: bool) -> Check<()> {
        let Some(source) = self.source else {
            self.state.incomplete = true;
            return Ok(());
        };
        let Some(text) = path.to_str().and_then(|path| source.sources.get(path)).and_then(Value::as_str) else {
            self.state.incomplete = true;
            return Ok(());
        };
        if self.depth >= MAX_MACRO_DEPTH {
            self.state.incomplete = true;
            return Ok(());
        }
        let contract = if self.macro_names.local.contains("observation_contract") {
            self.state.queried.insert("observation_contract".into());
            self.state.templates.get("observation_contract").filter(|t| t.body.is_empty() && !self.macro_names.inherited("observation_contract"))
        } else {
            source.observation_contract
        };
        let mut context = CompanionContext {
            module_dir: module_dir.unwrap_or_default(),
            test_module: self.test_module,
            contract: contract.map(|t| t.text.clone()),
            conflicts: None,
        };
        let key = (path.clone(), included);
        if let Some((previous, queried)) = self.seen.get(&key) {
            // An edge reached again while its first scan is still running is
            // a cycle; refuse it rather than compare partial evidence.
            let parent = self.macro_names.nonempty();
            context.conflicts(queried, parent);
            self.state.incomplete |= previous.conflicts.is_none() || previous != &context;
            self.state.queried.extend(queried.iter().cloned());
            return Ok(());
        }
        let file = syn::parse_file(text).map_err(|e| format!("Rust parse failed in span companion: {e}"))?;
        let child = SpanSource {
            path,
            module_dir: context.module_dir.clone(),
            sources: source.sources,
            included,
            test_module: self.test_module,
            observation_contract: contract,
        };
        self.seen.insert(key.clone(), (CompanionContext { conflicts: None, ..context }, HashSet::new()));
        let mut state = FnSpansState {
            expansions: self.state.expansions,
            emitted_items: self.state.emitted_items,
            expanded_bytes: self.state.expanded_bytes,
            ..FnSpansState::default()
        };
        // A companion's top-level functions do not belong to the audited
        // file. Its macros must independently pass the same presence checks.
        scan_span_file(&mut state, &file, Some(&child), self.seen, self.macro_names.nonempty(), self.depth + 1)?;
        self.state.expansions = state.expansions;
        self.state.emitted_items = state.emitted_items;
        self.state.expanded_bytes = state.expanded_bytes;
        if let Some((context, queried)) = self.seen.get_mut(&key) {
            context.conflicts(&state.queried, self.macro_names.nonempty());
            queried.clone_from(&state.queried);
        }
        self.state.queried.extend(state.queried);
        self.state.incomplete |= state.incomplete;
        Ok(())
    }

    fn module(&mut self, item: &ItemMod) -> Check<()> {
        let paths: Vec<_> = item.attrs.iter().filter(|attr| has_attr(std::slice::from_ref(attr), "path")).collect();
        if let Some((_, items)) = &item.content {
            self.state.incomplete |= !paths.is_empty() || has_attr(&item.attrs, "cfg_attr");
            if self.source.is_none() {
                return self.items(items, false);
            }
            self.inline_modules.push(ident(&item.ident));
            let result = self.items(items, false);
            self.inline_modules.pop();
            return result;
        }
        let Some(source) = self.source else {
            self.state.incomplete = true;
            return Ok(());
        };
        if self.output || self.macro_arguments || has_attr(&item.attrs, "cfg_attr") {
            self.state.incomplete = true;
            return Ok(());
        }
        let name = ident(&item.ident);
        let mut dir = source.module_dir.clone();
        dir.extend(self.inline_modules.iter());
        let exists = |path: &FsPath| path.to_str().is_some_and(|path| source.sources.contains_key(path));
        match paths.as_slice() {
            [] => {
                let flat = dir.join(format!("{name}.rs"));
                let nested_dir = dir.join(&name);
                let nested = nested_dir.join("mod.rs");
                match (exists(&flat), exists(&nested)) {
                    (true, false) => return self.companion_file(flat, Some(nested_dir), false),
                    (false, true) => return self.companion_file(nested, Some(nested_dir), false),
                    _ => (),
                }
            }
            [attr] => {
                if let Meta::NameValue(meta) = &attr.meta
                    && let Expr::Lit(ExprLit { lit: Lit::Str(path), .. }) = &meta.value
                    && let Some(base) = if self.inline_modules.is_empty() { source.path.parent() } else { Some(dir.as_path()) }
                    && let Some(path) = source_path(&base.join(path.value()))
                {
                    let module_dir = path.parent().map(FsPath::to_path_buf);
                    return self.companion_file(path, module_dir, false);
                }
            }
            _ => (),
        }
        self.state.incomplete = true;
        Ok(())
    }
}

fn ordinary_macro(path: &str) -> bool {
    matches!(
        path,
        "assert"
            | "assert_eq"
            | "assert_ne"
            | "cfg"
            | "concat"
            | "debug_assert"
            | "env"
            | "eprintln"
            | "format"
            | "include_str"
            | "matches"
            | "panic"
            | "println"
            | "stringify"
            | "vec"
            | "write"
            | "writeln"
    )
}

fn matches_arguments(input: parse::ParseStream<'_>) -> syn::Result<(Expr, Pat, Option<Expr>)> {
    let value = input.parse()?;
    input.parse::<Token![,]>()?;
    let pattern = Pat::parse_multi_with_leading_vert(input)?;
    let guard = if input.peek(Token![if]) {
        input.parse::<Token![if]>()?;
        Some(input.parse()?)
    } else {
        None
    };
    if input.peek(Token![,]) {
        input.parse::<Token![,]>()?;
    }
    Ok((value, pattern, guard))
}

fn expression_arguments(input: parse::ParseStream<'_>, vec_repeat: bool) -> syn::Result<Vec<Expr>> {
    if vec_repeat && !input.is_empty() {
        let first = input.parse()?;
        if input.peek(Token![;]) {
            input.parse::<Token![;]>()?;
            return Ok(vec![first, input.parse()?]);
        }
        let mut args = vec![first];
        if !input.is_empty() {
            input.parse::<Token![,]>()?;
            args.extend(Punctuated::<Expr, Token![,]>::parse_terminated(input)?);
        }
        return Ok(args);
    }
    Ok(Punctuated::<Expr, Token![,]>::parse_terminated(input)?.into_iter().collect())
}

impl<'ast> Visit<'ast> for SpanSurface<'_, '_> {
    fn visit_pat(&mut self, pat: &'ast Pat) {
        self.state.incomplete |= (self.macro_arguments || self.output) && matches!(pat, Pat::Macro(_) | Pat::Verbatim(_));
        visit::visit_pat(self, pat);
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        self.state.incomplete |= self.macro_arguments && matches!(expr, Expr::Verbatim(_));
        visit::visit_expr(self, expr);
    }

    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        self.state.incomplete |= !scope_free_meta(attr.meta.to_token_stream());
        if matches!(attr.style, AttrStyle::Inner(_)) {
            self.state.incomplete |= has_condition(std::slice::from_ref(attr));
        }
    }

    fn visit_token_stream(&mut self, stream: &'ast TokenStream) {
        self.state.incomplete |= !opaque_surface(stream.clone(), self.output, false);
    }

    fn visit_item(&mut self, item: &'ast Item) {
        if self.error.is_err() {
            return;
        }
        self.error = self.items(std::slice::from_ref(item), false);
    }

    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        for attr in &item.attrs {
            self.visit_attribute(attr);
        }
        if self.error.is_ok() {
            let previous = self.test_module;
            self.test_module |= item.attrs.iter().any(|attr| bare_cfg(attr, "test"));
            self.error = self.module(item);
            self.test_module = previous;
        }
    }

    fn visit_item_fn(&mut self, item: &'ast ItemFn) {
        let previous = self.test_fn;
        self.state.queried.insert("test".into());
        let bare_test = |attr: &Attribute| matches!(&attr.meta, Meta::Path(path) if path.is_ident("test"));
        self.test_fn = !self.imports.collides("test")
            && !self.macro_names.inherited_import("test")
            && item.attrs.iter().any(bare_test)
            && item.attrs.iter().all(|attr| bare_test(attr) || inert_target_attr(attr));
        visit::visit_item_fn(self, item);
        self.test_fn = previous;
    }

    fn visit_stmt_macro(&mut self, item: &'ast StmtMacro) {
        if self.error.is_ok() {
            self.error = self.call(&item.mac, &item.attrs, false, true);
        }
    }

    fn visit_impl_item_macro(&mut self, item: &'ast ImplItemMacro) {
        if self.error.is_ok() {
            self.error = self.call(&item.mac, &item.attrs, false, false);
        }
    }

    fn visit_trait_item_macro(&mut self, item: &'ast TraitItemMacro) {
        if self.error.is_ok() {
            self.error = self.call(&item.mac, &item.attrs, false, false);
        }
    }

    fn visit_foreign_item_macro(&mut self, item: &'ast ForeignItemMacro) {
        if self.error.is_ok() {
            self.error = self.call(&item.mac, &item.attrs, false, false);
        }
    }

    fn visit_expr_macro(&mut self, item: &'ast ExprMacro) {
        if self.error.is_err() {
            return;
        }
        let path = item.mac.path.get_ident().map_or_else(|| tokens(&item.mac.path), ident);
        self.state.queried.insert(path.clone());
        let ordinary = ordinary_macro(&path)
            && (!self.output || matches!(path.as_str(), "format" | "matches"))
            && !self.macro_names.contains(&path)
            && !self.state.defined_macros.contains(&path)
            && !self.imports.collides(&path)
            && !self.macro_names.inherited_import(&path);
        self.call_attrs(&item.attrs, ordinary);
        self.state.incomplete |= !ordinary;
        if ordinary {
            self.error = self.ordinary_arguments(&path, &item.mac);
        }
    }

    fn visit_type_macro(&mut self, item: &'ast TypeMacro) {
        if let Some(id) = item.mac.path.get_ident() {
            self.state.queried.insert(ident(id));
        }
        let allowed = self.signature
            && matches!(item.mac.delimiter, MacroDelimiter::Brace(_))
            && !self.imports.glob
            && !self.imports.non_ascii
            && item.mac.path.get_ident().is_some_and(|id| {
                let name = ident(id);
                name.is_ascii()
                    && !self.imports.names.contains(&name)
                    && !self.state.opaque_signature_macros.contains(&name)
                    && !self.macro_names.inherited(&name)
                    && name != "include"
            })
            && inert_signature_tokens(item.mac.tokens.clone());
        self.state.incomplete |= !allowed;
        self.visit_macro(&item.mac);
    }

    fn visit_signature(&mut self, sig: &'ast Signature) {
        let previous = std::mem::replace(&mut self.signature, true);
        visit::visit_signature(self, sig);
        self.signature = previous;
    }
}

fn scan_span_file(
    state: &mut FnSpansState,
    file: &File,
    source: Option<&SpanSource<'_>>,
    seen: &mut HashMap<(PathBuf, bool), (CompanionContext, HashSet<String>)>,
    parent_names: Option<&MacroNames<'_>>,
    depth: usize,
) -> Check<()> {
    let mut imports = ImportPresence::default();
    imports.visit_file(file);
    let file_has_glob = imports.glob;
    imports.root_glob = file.items.iter().any(|item| {
        let Item::Use(_) = item else { return false };
        let mut at_root = ImportPresence::default();
        at_root.visit_item(item);
        at_root.glob
    });
    if let Some(source) = source {
        let includes = std::mem::take(&mut imports.includes);
        let mut snapshot = SpanSnapshot { sources: source.sources, files: HashMap::new() };
        splice_imports(&mut imports, includes, &source.path, &mut snapshot, &mut HashSet::new(), depth)?;
    }
    let local = std::mem::take(&mut imports.macro_names);
    let macro_names = MacroNames { local, imports: &imports, parent: parent_names };
    let mut surface = SpanSurface {
        state,
        imports: &imports,
        file_has_glob,
        source,
        seen,
        macro_names: &macro_names,
        inline_modules: &mut Vec::new(),
        depth,
        output: false,
        companion: depth != 0,
        included: source.is_some_and(|source| source.included),
        signature: false,
        test_module: source.is_some_and(|source| source.test_module),
        test_fn: false,
        macro_arguments: false,
        error: Ok(()),
    };
    for attr in &file.attrs {
        surface.visit_attribute(attr);
    }
    surface.state.incomplete |= has_condition(&file.attrs);
    surface.items(&file.items, true)
}

// Capture names bind the items a template emits, so they carry the same
// identity risk as macro names: a capture declared with one spelling and used
// with a canonically equal different spelling is two names to this byte-based
// recognizer but one name to rustc, and the missed substitution silently
// drops the template. Apply the same ASCII-only admission as macro names:
// any non-ASCII capture name in a macro_rules definition (declared in the
// matcher or used in the body) fails closed.
fn reject_non_ascii_captures(stream: TokenStream) -> Check<()> {
    let mut trees = stream.into_iter().peekable();
    while let Some(tree) = trees.next() {
        match tree {
            TokenTree::Punct(p) if p.as_char() == '$' => {
                if let Some(TokenTree::Ident(name)) = trees.peek()
                    && !ident(name).is_ascii()
                {
                    return Err("macro capture name identity cannot be verified".into());
                }
            }
            TokenTree::Group(g) => reject_non_ascii_captures(g.stream())?,
            _ => {}
        }
    }
    Ok(())
}

impl FnSpansState {
    fn debit_expanded(&mut self, bytes: usize) -> Check<()> {
        self.expanded_bytes = self.expanded_bytes.saturating_add(bytes);
        if self.expanded_bytes > MAX_MACRO_EXPANDED_BYTES {
            return Err("macro expansion budget exceeded".into());
        }
        Ok(())
    }

    fn collect_definition(&mut self, m: &ItemMacro) -> Check<()> {
        if let Some(name) = &m.ident {
            let path = tokens(&m.mac.path);
            if path == "macro_rules" {
                let macro_name = ident(name);
                if !self.defined_macros.insert(macro_name.clone()) {
                    return Err("macro shadowing is unsupported".into());
                }
                if !inert_signature_tokens(m.mac.tokens.clone()) {
                    self.opaque_signature_macros.insert(macro_name.clone());
                }
                match template_checked(&m.mac) {
                    Ok((mut t, dummy_spent)) => {
                        // The definition-time dummy instantiation is
                        // substitution output too: debit it against the
                        // cumulative request budget.
                        self.debit_expanded(dummy_spent)?;
                        if macro_name == "observation_contract" && t.body.is_empty() {
                            t.cache_fixed_matcher();
                        }
                        self.templates.insert(macro_name, t);
                    }
                    Err((TemplateError::Identity(e), _)) => return Err(e),
                    Err((_, dummy_spent)) => {
                        // A discarded template's dummy probe still
                        // performed substitution work before it failed:
                        // debit what it spent, so a probe that emits a
                        // long prefix before an unsupported token cannot
                        // leave its charges behind and repeat off-ledger.
                        self.debit_expanded(dummy_spent)?;
                    }
                }
            } else if !path.is_ascii() {
                return Err("non-ASCII item macro identity cannot be verified".into());
            }
        }
        Ok(())
    }


}

// cannot certify unseen modules or source splices. A snapshot admits only
// the explicit edges inspected below; their functions never become spans
// of the requested file. Statement/value and braced signature controls
// have narrower exceptions than item invocations (see SpanSurface).
// Files outside the admitted surface receive no fn-span mutation coverage,
// and the audit says so instead of editing.
fn fn_spans(source: &str) -> Check<Value> {
    fn_spans_for(source, None, None)
}

fn fn_spans_for(source: &str, target: Option<&str>, snapshot: Option<SpanSource<'_>>) -> Check<Value> {
    if source.strip_prefix('\u{feff}').is_some_and(|rest| rest.starts_with('\u{feff}')) {
        return Err("Rust parse failed: duplicate UTF-8 BOM".into());
    }
    let bom_bytes = if source.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let file = syn::parse_file(source).map_err(|e| format!("Rust parse failed: {e}"))?;
    let prefix = bom_bytes + file.shebang.as_ref().map_or(0, String::len);
    let mut fns = Vec::new();
    let mut state = FnSpansState::default();
    let mut target_conditional = false;
    for item in &file.items {
        if let Item::Fn(f) = item {
            let name = ident(&f.sig.ident);
            if target == Some(name.as_str()) {
                target_conditional |= f.attrs.iter().any(|attr| !inert_target_attr(attr));
            }
            let open = prefix + f.block.brace_token.span.open().byte_range().end;
            let close = prefix + f.block.brace_token.span.close().byte_range().start;
            fns.push(json!([name, open, close]));
        }
    }
    scan_span_file(&mut state, &file, snapshot.as_ref(), &mut HashMap::new(), None, 0)?;
    if target_conditional && let Some(target) = target {
        let total = fns.iter().filter(|span| span[0].as_str() == Some(target)).count()
            + state.macro_fns.iter().filter(|name| name.as_str() == target).count();
        state.incomplete |= total == 1;
    }
    Ok(json!({"fns": fns, "macro_fns": state.macro_fns, "incomplete": state.incomplete}))
}

// Child files in the validator use an inherited, declaration-only macro. A
// snapshot can supply its observed definition; only the empty supported
// template is useful as evidence. It never contributes function spans.
fn snapshot_contract(sources: &serde_json::Map<String, Value>) -> Check<Option<Template>> {
    let Some(source) = sources.get("src/lib.rs").and_then(Value::as_str) else {
        return Ok(None);
    };
    let file = syn::parse_file(source).map_err(|e| format!("Rust parse failed in span snapshot: {e}"))?;
    let mut definitions = file.items.iter().filter_map(|item| match item {
        Item::Macro(m) if m.ident.as_ref().is_some_and(|id| ident(id) == "observation_contract") && tokens(&m.mac.path) == "macro_rules" => Some(m),
        _ => None,
    });
    let Some(definition) = definitions.next() else { return Ok(None) };
    if definitions.next().is_some() || !definition.attrs.iter().all(|attr| has_attr(std::slice::from_ref(attr), "doc")) {
        return Ok(None);
    }
    let mut contract = template(&definition.mac).ok().filter(|t| t.body.is_empty());
    if let Some(template) = &mut contract {
        template.cache_fixed_matcher();
    }
    Ok(contract)
}

fn dispatch(cache: &mut Cache, value: Value) -> Check<Value> {
    if let Some(array) = value.as_array() {
        return match array.as_slice() {
            [Value::String(op), Value::String(source)] if op == "fn_spans" => fn_spans(source),
            [Value::String(op), Value::String(source), Value::String(target)] if op == "fn_spans" => fn_spans_for(source, Some(target), None),
            [Value::String(op), Value::String(source), target, Value::String(path), Value::Object(sources)] if op == "fn_spans" => {
                let target = match target {
                    Value::Null => None,
                    Value::String(target) => Some(target.as_str()),
                    _ => return Err("expected fn_spans target name".into()),
                };
                let path = source_path(FsPath::new(path)).ok_or("invalid span source path")?;
                let module_dir = if path.file_name().is_some_and(|name| matches!(name.to_str(), Some("lib.rs" | "mod.rs" | "main.rs"))) {
                    path.parent().unwrap_or(FsPath::new("")).to_path_buf()
                } else {
                    path.with_extension("")
                };
                let contract = if path == FsPath::new("src/lib.rs") { None } else { snapshot_contract(sources)? };
                let snapshot = SpanSource { path, module_dir, sources, observation_contract: contract.as_ref(), included: false, test_module: false };
                fn_spans_for(source, target, Some(snapshot))
            }
            _ => Err("expected fn_spans request".into()),
        };
    }
    cache.request(value)
}

fn run() -> Check<()> {
    let mut cache = Cache::default();
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let response = match line
            .map_err(|e| e.to_string())
            .and_then(|line| serde_json::from_str(&line).map_err(|e| e.to_string()))
            .and_then(|value| dispatch(&mut cache, value))
        {
            Ok(value) => json!({"ok":value}),
            Err(e) => json!({"error":e}),
        };
        proc_macro2::extra::invalidate_current_thread_spans();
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
    fn macro_identity_is_checked_before_a_template_can_seed_another_file() {
        let mut cache = Cache::default();
        let lib = "macro_rules! K { () => {} }";
        let child = "macro_rules! K { () => {} }";
        let good = json!({"lib.rs": lib, "child.rs": "K!();"});
        let expected = cache.request(good.clone()).unwrap();
        for (request, file) in [
            (json!({"lib.rs": child, "child.rs": "K!();"}), "lib.rs"),
            (json!({"lib.rs": lib, "child.rs": child}), "child.rs"),
            (json!({"lib.rs": lib, "child.rs": "K!();"}), "child.rs"),
            (json!({"lib.rs": "fn check() { let _ = K!(); }"}), "lib.rs"),
            (json!({"lib.rs": format!("{lib} {child}")}), "lib.rs"),
            (json!({"lib.rs": "macro_rules! café { () => {} } café!();"}), "lib.rs"),
            (json!({"lib.rs": "macro_rules! unused { () => { macro_rules! K { () => {} } } }"}), "lib.rs"),
        ] {
            assert_eq!(cache.request(request).unwrap_err(), format!("{file}: macro name identity cannot be verified"));
            assert_eq!(cache.request(good.clone()).unwrap(), expected);
        }
    }

    #[test]
    fn capture_identity_is_checked_before_expansion_or_argument_matching() {
        let mut cache = Cache::default();
        for definition in [
            "macro_rules! f { ($é:ident) => { fn $é() {} } }",
            "macro_rules! f { ($K:ident) => { fn f() { let _ = ($K); } } }",
            "macro_rules! f { (tag $K:ident) => { fn $K() {} } } f!(other item);",
            "macro_rules! f { ($r#K:literal) => {} }",
        ] {
            assert_eq!(cache.request(json!({"lib.rs": definition})).unwrap_err(), "lib.rs: macro capture identity cannot be verified");
        }
        // Raw ASCII names keep their identity. A substituted argument is not a capture name.
        cache.request(json!({"lib.rs": "macro_rules! r#make { ($r#x:ident) => { fn $x() {} } } make!(naïve);"})).unwrap();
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
}

#[cfg(test)]
mod fn_spans_tests {
    use super::*;

    fn extract(source: &str) -> (Vec<(String, String)>, Vec<String>) {
        let value = fn_spans(source).unwrap();
        let fns = value["fns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                let name = entry[0].as_str().unwrap().to_owned();
                let open = entry[1].as_u64().unwrap() as usize;
                let close = entry[2].as_u64().unwrap() as usize;
                (name, source[open..close].to_owned())
            })
            .collect();
        let macro_fns = value["macro_fns"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect();
        (fns, macro_fns)
    }

    #[test]
    fn extracts_only_top_level_fns_and_accepts_general_rust_2024() {
        let source = concat!(
            "macro_rules! ty { ($($t:tt)*) => { bool } }\n",
            "mod inner { fn check_rels() { let _ = 1; } }\n",
            "impl Foo { fn check_rels() { let _ = 2; } }\n",
            "trait Bar { fn check_rels() { let _ = 3; } }\n",
            "unsafe extern \"C\" { fn check_rels(); }\n",
            "fn wrapper() { fn check_rels() { let _ = 4; } }\n",
            "struct r#fn;\n",
            "fn r#check_rels() -> ty!{ let _ = 5; } { let _ = stringify!(1r\"\\\"\"); }\n",
            "fn never_ptr() -> *const ! { loop {} }\n",
        );
        let (fns, macro_fns) = extract(source);
        assert_eq!(
            fns,
            vec![
                ("wrapper".into(), " fn check_rels() { let _ = 4; } ".into()),
                ("check_rels".into(), " let _ = stringify!(1r\"\\\"\"); ".into()),
                ("never_ptr".into(), " loop {} ".into()),
            ]
        );
        assert!(macro_fns.is_empty());
    }

    #[test]
    fn bom_shebang_inner_attr_and_multibyte_offsets_are_exact() {
        for source in [
            "\u{feff}// café — 日本語\nfn check_rels() { /* résumé */ 42 }\n",
            "#!/bin/sh # }\n// 日本語\nfn check_rels() { /* résumé */ 42 }\n",
            "#!/bin/sh # }\r\n// 日本語\r\nfn check_rels() { /* résumé */ 42 }\r\n",
            "\u{feff}#!/bin/sh # }\n// 日本語\nfn check_rels() { /* résumé */ 42 }\n",
            "\u{feff}#!/bin/sh # }\r\n// 日本語\r\nfn check_rels() { /* résumé */ 42 }\r\n",
            "#!/* } */\n[allow(unused)]\n// 日本語\nfn check_rels() { /* résumé */ 42 }\n",
            "#!/* } */\n// 日本語\npub fn check_rels() { /* résumé */ 42 }\n",
        ] {
            let (fns, macro_fns) = extract(source);
            assert_eq!(fns, vec![("check_rels".into(), " /* résumé */ 42 ".into())], "failed for: {source:?}");
            assert!(macro_fns.is_empty());
        }
        let err = fn_spans("\u{feff}\u{feff}fn check_rels() {}").unwrap_err();
        assert_eq!(err, "Rust parse failed: duplicate UTF-8 BOM");
    }

    #[test]
    fn macro_expanded_fns_and_fail_closed_expansion_limits() {
        let source =
            concat!("macro_rules! make { ($name:ident) => { fn $name() {} }; }\n", "make!(check_rels);\n", "#[cfg(any())] fn check_rels() { 1 }\n",);
        let (fns, macro_fns) = extract(source);
        assert_eq!(fns, vec![("check_rels".into(), " 1 ".into())]);
        assert_eq!(macro_fns, vec!["check_rels".to_owned()]);

        let recursive = "macro_rules! loop_mac { ($n:ident) => { loop_mac!($n); }; }\nloop_mac!(a);\n";
        let err = fn_spans(recursive).unwrap_err();
        assert_eq!(err, "macro expansion depth exceeded");

        let bad_expand = "macro_rules! bad { ($n:ident) => { let $n = 1; }; }\nbad!(a);\n";
        let err = fn_spans(bad_expand).unwrap_err();
        assert!(err.starts_with("unsupported item macro expansion:"), "got: {err}");
    }

    #[test]
    fn dispatch_routes_objects_and_fn_spans_arrays() {
        let mut cache = Cache::default();
        let spans = dispatch(&mut cache, json!(["fn_spans", "fn f() { 1 }"])).unwrap();
        assert_eq!(spans, json!({"fns": [["f", 8, 11]], "macro_fns": []}));
        let audit_res = dispatch(&mut cache, json!({"lib.rs": "fn f() {}"})).unwrap();
        assert!(audit_res["lib.rs"]["units"].is_array());
        assert_eq!(dispatch(&mut cache, json!(["unknown", "fn f() {}"])).unwrap_err(), "expected fn_spans request");
        assert_eq!(dispatch(&mut cache, json!(42)).unwrap_err(), "expected source map");
    }

    #[test]
    fn invalidate_current_thread_spans_preserves_cached_templates_and_outputs() {
        let mut cache = Cache::default();
        let lib = "macro_rules! make { ($name:ident) => { fn $name() -> u8 { 1 } }; }";
        let child_a = "make!(alpha);";
        let child_b = "make!(beta);";
        let expected_a = Cache::default().request(json!({"lib.rs": lib, "child.rs": child_a})).unwrap();
        let expected_b = Cache::default().request(json!({"lib.rs": lib, "child.rs": child_b})).unwrap();

        let first = dispatch(&mut cache, json!({"lib.rs": lib, "child.rs": child_a})).unwrap();
        assert_eq!(first, expected_a);
        let spans_src = "\u{feff}#!/bin/sh # }\nfn check_rels() { 42 }\n";
        let first_spans = dispatch(&mut cache, json!(["fn_spans", spans_src])).unwrap();
        proc_macro2::extra::invalidate_current_thread_spans();

        // Cached Template tokens must have call-site spans (never invalidated SOURCE_MAP indices).
        let lib_hash = sha256(lib.as_bytes());
        let cached = &cache.lib_templates[&lib_hash]["make"];
        for tree in &cached.matcher {
            assert_eq!(tree.span().byte_range(), 0..0);
        }
        for tree in cached.body.clone() {
            assert_eq!(tree.span().byte_range(), 0..0);
        }

        for _ in 0..5 {
            let res_b = dispatch(&mut cache, json!({"lib.rs": lib, "child.rs": child_b})).unwrap();
            assert_eq!(res_b, expected_b);
            proc_macro2::extra::invalidate_current_thread_spans();

            let res_a = dispatch(&mut cache, json!({"lib.rs": lib, "child.rs": child_a})).unwrap();
            assert_eq!(res_a, expected_a);
            proc_macro2::extra::invalidate_current_thread_spans();

            let spans = dispatch(&mut cache, json!(["fn_spans", spans_src])).unwrap();
            assert_eq!(spans, first_spans);
            proc_macro2::extra::invalidate_current_thread_spans();
        }
    }

    #[test]
    fn macro_shadowing_and_non_ascii_macro_identity_fail_closed() {
        // DELTA2 Blocker 1: two canonically equivalent non-ASCII macro_rules! definitions.
        let two_spelling = concat!(
            "macro_rules! cafe\u{0301} { ($n:ident) => { fn other() {} }; }\n",
            "macro_rules! caf\u{00e9} { ($n:ident) => { fn $n() {} }; }\n",
            "cafe\u{0301}!(check_rels);\n",
            "#[cfg(any())] fn check_rels() { 1 }\n",
        );
        assert_eq!(fn_spans(two_spelling).unwrap_err(), "macro name identity cannot be verified");

        // DELTA2 Major 2: ASCII macro_rules! redefinition (including #[cfg(any())], unsupported, raw, or expanded).
        for shadowing in [
            concat!(
                "macro_rules! make { ($n:ident) => { fn $n() {} }; }\n",
                "#[cfg(any())] macro_rules! make { ($n:ident) => { fn other() {} }; }\n",
                "make!(check_rels);\n",
            ),
            concat!(
                "macro_rules! make { ($n:ident) => { fn $n() {} }; }\n",
                "#[cfg(any())] macro_rules! make { ($($t:tt)*) => {}; }\n",
                "make!(check_rels);\n",
            ),
            concat!("macro_rules! make { ($n:ident) => { fn $n() {} }; }\n", "macro_rules! r#make { ($n:ident) => { fn other() {} }; }\n",),
            concat!(
                "macro_rules! outer { () => { macro_rules! make { () => { fn other() {} }; } }; }\n",
                "macro_rules! make { () => { fn check_rels() {} }; }\n",
                "outer!();\n",
                "make!();\n",
            ),
        ] {
            assert_eq!(fn_spans(shadowing).unwrap_err(), "macro shadowing is unsupported", "failed for: {shadowing}");
        }

        // A single non-ASCII macro_rules! definition is refused at the
        // definition, before any invocation is matched against it — whether
        // the invocation uses the other normalization (direct or via wrapper)
        // or the exact same bytes.
        let direct_mismatch = concat!("macro_rules! caf\u{00e9} { ($n:ident) => { fn $n() {} }; }\n", "cafe\u{0301}!(check_rels);\n",);
        assert_eq!(fn_spans(direct_mismatch).unwrap_err(), "macro name identity cannot be verified");

        let wrapped_mismatch = concat!(
            "macro_rules! caf\u{00e9} { ($n:ident) => { fn $n() {} }; }\n",
            "macro_rules! wrap { ($n:ident) => { cafe\u{0301}!($n); }; }\n",
            "wrap!(check_rels);\n",
        );
        assert_eq!(fn_spans(wrapped_mismatch).unwrap_err(), "macro name identity cannot be verified");

        let exact_non_ascii = concat!("macro_rules! caf\u{00e9} { ($n:ident) => { fn $n() {} }; }\n", "caf\u{00e9}!(check_rels);\n",);
        assert_eq!(fn_spans(exact_non_ascii).unwrap_err(), "macro name identity cannot be verified");

        // A non-ASCII invocation path that no definition in the file can
        // satisfy is refused, directly and inside a wrapper expansion.
        let direct_undefined = "cafe\u{0301}!(check_rels);\n";
        assert_eq!(fn_spans(direct_undefined).unwrap_err(), "non-ASCII item macro identity cannot be verified");

        let wrapped_undefined = concat!("macro_rules! wrap { ($n:ident) => { cafe\u{0301}!($n); }; }\n", "wrap!(check_rels);\n",);
        assert_eq!(fn_spans(wrapped_undefined).unwrap_err(), "non-ASCII item macro identity cannot be verified");

        // CONFIRM3 Blocker 1: the Kelvin sign U+212A NFC-normalizes to ASCII
        // K, so the ASCII and Kelvin definitions are one macro to rustc and
        // the K invocation expands the Kelvin template. The non-ASCII
        // definition is refused, so the expansion can no longer hide the
        // generated check_rels behind the disabled direct definition.
        let kelvin_pair = concat!(
            "macro_rules! K { ($n:ident) => { fn other() {} }; }\n",
            "macro_rules! \u{212a} { ($n:ident) => { fn $n() {} }; }\n",
            "K!(check_rels);\n",
            "#[cfg(any())] fn check_rels() { 1 }\n",
        );
        assert_eq!(fn_spans(kelvin_pair).unwrap_err(), "macro name identity cannot be verified");

        // A sole Kelvin definition invoked with the ASCII spelling is refused
        // at the definition, before the lookup can silently miss it.
        let kelvin_sole = concat!("macro_rules! \u{212a} { ($n:ident) => { fn $n() {} }; }\n", "K!(check_rels);\n",);
        assert_eq!(fn_spans(kelvin_sole).unwrap_err(), "macro name identity cannot be verified");

        // A non-ASCII definition emitted by an expansion is refused the same way.
        let kelvin_emitted = concat!("macro_rules! gen { () => { macro_rules! \u{212a} { () => { fn check_rels() {} }; } }; }\n", "gen!();\n",);
        assert_eq!(fn_spans(kelvin_emitted).unwrap_err(), "macro name identity cannot be verified");

        // Capture name identity: NFC in matcher, NFD in body; or two distinct non-ASCII captures.
        let capture_mismatch = concat!("macro_rules! make { ($caf\u{00e9}:ident) => { fn $cafe\u{0301}() {} }; }\n", "make!(check_rels);\n",);
        assert_eq!(fn_spans(capture_mismatch).unwrap_err(), "macro capture name identity cannot be verified");

        let two_non_ascii_captures =
            concat!("macro_rules! make { ($caf\u{00e9}:ident, $cafe\u{0301}:ident) => { fn $caf\u{00e9}() {} }; }\n", "make!(a, b);\n",);
        assert_eq!(fn_spans(two_non_ascii_captures).unwrap_err(), "macro capture name identity cannot be verified");

        // An exact non-ASCII capture name is refused too: capture identity is
        // admitted ASCII-only, like macro names.
        let exact_non_ascii_capture = concat!("macro_rules! make { ($caf\u{00e9}:ident) => { fn $caf\u{00e9}() {} }; }\n", "make!(check_rels);\n",);
        assert_eq!(fn_spans(exact_non_ascii_capture).unwrap_err(), "macro capture name identity cannot be verified");

        // CONFIRM3 capture variant: a capture declared with the Kelvin
        // spelling and used with the ASCII spelling is one capture to rustc
        // but a missing substitution to a byte-based recognizer; the
        // non-ASCII capture name is refused at the definition.
        let kelvin_capture = concat!("macro_rules! make { ($\u{212a}:ident) => { fn $K() {} }; }\n", "make!(check_rels);\n",);
        assert_eq!(fn_spans(kelvin_capture).unwrap_err(), "macro capture name identity cannot be verified");

        // Ordinary ASCII macros and capture names are unaffected.
        let ascii_capture = concat!("macro_rules! make { ($K:ident) => { fn $K() {} }; }\n", "make!(check_rels);\n",);
        let (_, macro_fns) = extract(ascii_capture);
        assert_eq!(macro_fns, vec!["check_rels".to_owned()]);
    }

    #[test]
    fn macro_expansion_size_budget_rejects_oversized_substitution() {
        // FredApps #10792 / CR 4904686217: one item whose body re-uses a
        // ~64 KiB captured literal 64 times expands to ~4 MiB; the item
        // and expansion counts never approach their caps, so only the
        // expanded-size budget can reject it, before the bytes are copied.
        let literal = format!("\"{}\"", "a".repeat(65_536));
        let uses = vec!["$s"; 64].join(", ");
        let oversized =
            format!("macro_rules! big {{ ($s:literal) => {{ const X: &[&str] = &[{uses}]; }}; }}\nbig!({literal});\nfn check_rels() {{}}\n");
        assert_eq!(fn_spans(&oversized).unwrap_err(), "macro expansion budget exceeded");

        // The same template with a short literal still expands.
        let short = format!("macro_rules! big {{ ($s:literal) => {{ const X: &[&str] = &[{uses}]; }}; }}\nbig!(\"hi\");\nfn check_rels() {{}}\n");
        assert!(fn_spans(&short).is_ok());
    }

    #[test]
    fn macro_expansion_size_budget_counts_raw_spelling_and_cumulative_output() {
        // Raw spelling: 300,000 uses of a captured ident charge 3 bytes
        // per use for `r#x` plus the comma (1.2M > 1 MiB budget) but 2
        // bytes per use for `x`, which fits (DELTA-FIX5 Major).
        let uses = vec!["$i"; 300_000].join(", ");
        let template = format!("macro_rules! rep {{ ($i:ident) => {{ const X: &[u8] = &[{uses}]; }}; }}\n");
        let raw = format!("{template}rep!(r#x);\nfn check_rels() {{}}\n");
        assert_eq!(fn_spans(&raw).unwrap_err(), "macro expansion budget exceeded");
        let plain = format!("{template}rep!(x);\nfn check_rels() {{}}\n");
        assert!(fn_spans(&plain).is_ok());

        // Cumulative-only: each invocation expands ~824 KB (under the
        // per-substitution cap); nine of them fit the 8 MiB request
        // total, eleven do not.
        let uses = vec!["$s"; 8_000].join(", ");
        let literal = format!("\"{}\"", "a".repeat(100));
        let mut nine = format!("macro_rules! big {{ ($s:literal) => {{ const X: &[&str] = &[{uses}]; }}; }}\n");
        for _ in 0..9 {
            nine.push_str(&format!("big!({literal});\n"));
        }
        nine.push_str("fn check_rels() {}\n");
        assert!(fn_spans(&nine).is_ok());
        let mut eleven_src = format!("macro_rules! big {{ ($s:literal) => {{ const X: &[&str] = &[{uses}]; }}; }}\n");
        for _ in 0..11 {
            eleven_src.push_str(&format!("big!({literal});\n"));
        }
        eleven_src.push_str("fn check_rels() {}\n");
        assert_eq!(fn_spans(&eleven_src).unwrap_err(), "macro expansion budget exceeded");
    }

    #[test]
    fn failed_dummy_probes_debit_their_spent_bytes() {
        // CONFIRM-FIX6 Major: each unused template below emits a ~960 KB
        // prefix before its dummy instantiation fails on the unsupported
        // `$crate` token. The spent bytes are debited even though the
        // probe failed and the definition is discarded: eight probes fit
        // the cumulative budget, nine exhaust it.
        let build = |n: usize| {
            let mut source = String::new();
            for i in 0..n {
                source.push_str(&format!("macro_rules! d{i} {{ ($x:ident) => {{const _: &str=stringify!({}$crate);}};}}\n", "$x ".repeat(60_000)));
            }
            source.push_str("fn check_rels() {}\n");
            source
        };
        assert!(fn_spans(&build(8)).is_ok());
        assert_eq!(fn_spans(&build(9)).unwrap_err(), "macro expansion budget exceeded");
    }

    #[test]
    fn macro_expansion_budget_errors_without_poisoning_subsequent_audit() {
        let mut cache = Cache::default();
        let baseline_audit = dispatch(&mut cache, json!({"lib.rs": "fn f() -> u8 { 1 }"})).unwrap();
        proc_macro2::extra::invalidate_current_thread_spans();

        // DELTA2 Minor 4 binary-tree probe (m0..m16): depth 17 <= 32, 131,071 expansions > 10,000.
        let mut tree = String::from("macro_rules! m0 { () => { const _: () = (); }; }\n");
        for level in 1..=16 {
            let prev = level - 1;
            tree.push_str(&format!("macro_rules! m{level} {{ () => {{ m{prev}!(); m{prev}!(); }}; }}\n"));
        }
        tree.push_str("m16!();\nfn f() {}\n");

        let err = dispatch(&mut cache, json!(["fn_spans", tree])).unwrap_err();
        assert_eq!(err, "macro expansion budget exceeded");
        proc_macro2::extra::invalidate_current_thread_spans();

        // Wide emitted-item fan-out (101 expansions x 1,000 items = 101,000 > 100,000).
        let mut wide = String::from("macro_rules! emit { () => { ");
        for _ in 0..1_000 {
            wide.push_str("const _: () = (); ");
        }
        wide.push_str("}; }\n");
        for _ in 0..101 {
            wide.push_str("emit!();\n");
        }
        wide.push_str("fn f() {}\n");
        let err = dispatch(&mut cache, json!(["fn_spans", wide])).unwrap_err();
        assert_eq!(err, "macro expansion budget exceeded");
        proc_macro2::extra::invalidate_current_thread_spans();

        // Normal audit and span requests on the same cache/process still succeed afterwards.
        let after_audit = dispatch(&mut cache, json!({"lib.rs": "fn f() -> u8 { 1 }"})).unwrap();
        assert_eq!(after_audit, baseline_audit);
        proc_macro2::extra::invalidate_current_thread_spans();
        let after_spans = dispatch(&mut cache, json!(["fn_spans", "fn f() { 1 }"])).unwrap();
        assert_eq!(after_spans, json!({"fns": [["f", 8, 11]], "macro_fns": []}));
        proc_macro2::extra::invalidate_current_thread_spans();
    }
}
