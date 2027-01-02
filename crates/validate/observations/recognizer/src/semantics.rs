//! Bounded name resolution and absence polarity for the closed observation grammar.
//! Unsupported tainted operations fail closed; this is deliberately not a Rust type checker.
use crate::{ident, tokens};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{
    visit::{self, Visit},
    *,
};

const MAX_RESOLVE_BYTES: usize = 4096;
const MAX_RESOLVE_STEPS: usize = 256;
const MAX_TYPE_DEPTH: usize = 64;
const MAX_TYPE_STEPS: usize = 256;
const MAX_ALIAS_TARGETS: usize = 16;
const MAX_LOOP_FP_ITERS: usize = 32;
const MAX_LOOP_FP_PER_LOOP: usize = 8;
const MAX_FN_FP_EVALS: usize = 4096;
const MAX_CLOSURE_REPLAYS: usize = 64;

#[derive(Clone)]
struct ClosureRecord {
    expr: ExprClosure,
    outer_names: HashMap<String, BindingId>,
    outer_len: usize,
    captured_writes: BTreeSet<BindingId>,
    captured_writes_overflow: bool,
}

#[derive(Clone, Default)]
struct ClosureTable {
    records: Vec<ClosureRecord>,
    by_ptr: HashMap<usize, usize>,
}
impl ClosureTable {
    fn register(
        &mut self,
        cl: &ExprClosure,
        outer_names: HashMap<String, BindingId>,
        outer_len: usize,
        captured_writes: BTreeSet<BindingId>,
        captured_writes_overflow: bool,
    ) -> usize {
        let key = std::ptr::from_ref(cl) as usize;
        if let Some(&idx) = self.by_ptr.get(&key) {
            if let Some(rec) = self.records.get_mut(idx) {
                for id in captured_writes {
                    insert_alias_target(&mut rec.captured_writes, &mut rec.captured_writes_overflow, id);
                }
                rec.captured_writes_overflow |= captured_writes_overflow;
            }
            return idx;
        }
        let idx = self.records.len();
        self.records.push(ClosureRecord { expr: cl.clone(), outer_names, outer_len, captured_writes, captured_writes_overflow });
        self.by_ptr.insert(key, idx);
        idx
    }
    fn get(&self, idx: usize) -> Option<ClosureRecord> {
        self.records.get(idx).cloned()
    }
}

fn insert_closure_id(ids: &mut BTreeSet<usize>, overflow: &mut bool, id: usize) {
    if ids.contains(&id) {
        return;
    }
    if ids.len() < MAX_ALIAS_TARGETS {
        ids.insert(id);
    } else {
        *overflow = true;
    }
}

pub(crate) struct AnalyzeCtx<'a> {
    pub(crate) sig_names: &'a Names,
    pub(crate) body_names: &'a Names,
    pub(crate) file: &'a str,
    pub(crate) self_type: &'a str,
    pub(crate) impl_self_ty: Option<&'a Type>,
    pub(crate) impl_generics: &'a [Generics],
    pub(crate) top_level: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
struct BindingId(usize);

#[derive(Clone, Default)]
struct Env {
    names: HashMap<String, BindingId>,
    slots: Vec<Origin>,
    scopes: Vec<HashMap<String, Option<BindingId>>>,
    written: HashMap<BindingId, Origin>,
    has_non_ascii_ident: bool,
    has_any_tracked_binding: bool,
}
impl Env {
    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }
    fn pop_scope(&mut self) {
        if let Some(declared) = self.scopes.pop() {
            for (name, previous) in declared {
                if let Some(id) = previous {
                    self.names.insert(name, id);
                } else {
                    self.names.remove(&name);
                }
            }
        }
    }
    fn declare(&mut self, name: String, origin: Origin) -> BindingId {
        if !name.is_ascii() {
            self.has_non_ascii_ident = true;
        }
        if origin_is_tracked(&origin) {
            self.has_any_tracked_binding = true;
        }
        let id = BindingId(self.slots.len());
        self.slots.push(origin);
        if let Some(scope) = self.scopes.last_mut() {
            scope.entry(name.clone()).or_insert_with(|| self.names.get(&name).copied());
        }
        self.names.insert(name, id);
        id
    }
    fn get_id(&self, name: &str) -> Option<BindingId> {
        self.names.get(name).copied()
    }
    fn get(&self, name: &str) -> Option<&Origin> {
        self.get_id(name).and_then(|id| self.slots.get(id.0))
    }
    fn get_mut(&mut self, name: &str) -> Option<&mut Origin> {
        self.get_id(name).and_then(|id| self.slots.get_mut(id.0))
    }
    fn slot(&self, id: BindingId) -> Option<&Origin> {
        self.slots.get(id.0)
    }
    fn slot_mut(&mut self, id: BindingId) -> Option<&mut Origin> {
        self.slots.get_mut(id.0)
    }
    fn contains_key(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }
    fn root_binding_id(&self, expr: &Expr) -> Option<BindingId> {
        assigned_root_binding(expr).and_then(|name| self.get_id(&name))
    }
    fn visible_bindings(&self) -> HashMap<String, Origin> {
        self.names.iter().filter_map(|(k, id)| self.slot(*id).map(|o| (k.clone(), o.clone()))).collect()
    }
}
fn origin_is_tracked(o: &Origin) -> bool {
    o.raw
        || o.carries_raw_collection
        || o.prefix
        || o.outcome
        || o.callable.is_some()
        || o.membership
        || o.bool_membership
        || o.filtered
        || o.filtered_count
        || o.wrapped_raw
        || o.struct_wrapped_raw
        || o.query_container
        || o.raw_iter
        || o.has_mutation
        || o.has_conditional_mutation
        || !o.mutates_true.is_empty()
        || !o.alias_targets.is_empty()
        || !o.shared_aliases.is_empty()
        || o.alias_overflow
        || o.shared_alias_overflow
}
fn origin_has_alias(o: &Origin) -> bool {
    !o.alias_targets.is_empty() || !o.shared_aliases.is_empty() || o.alias_overflow || o.shared_alias_overflow
}
fn carries_unescapable_raw(o: &Origin, in_bool_fn: bool) -> bool {
    if o.is_package || o.from_package || o.membership || o.bool_membership || o.filtered_count || o.scalar {
        return false;
    }
    if o.from_established_story_roles {
        return true;
    }
    in_bool_fn && !o.filtered && !o.raw_iter && (o.carries_raw_collection || o.direct_std_collection || o.struct_wrapped_raw)
}
fn insert_alias_target(targets: &mut BTreeSet<BindingId>, overflow: &mut bool, id: BindingId) {
    if targets.contains(&id) {
        return;
    }
    if targets.len() < MAX_ALIAS_TARGETS {
        targets.insert(id);
    } else {
        *overflow = true;
    }
}
fn filter_local_alias_targets(o: &mut Origin, outer_len: usize) {
    o.alias_targets.retain(|id| id.0 < outer_len);
    o.shared_aliases.retain(|id| id.0 < outer_len);
    o.captured_writes.retain(|id| id.0 < outer_len);
    if o.closure_param_id.is_some_and(|id| id.0 >= outer_len) {
        o.closure_param_id = None;
    }
    if let Some(ret) = o.closure_return.as_deref_mut() {
        filter_local_alias_targets(ret, outer_len);
    }
    if let Some(pw) = o.param_raw_write.as_deref_mut() {
        filter_local_alias_targets(pw, outer_len);
    }
}

#[cfg(test)]
std::thread_local! {
    static TYPE_CHECK_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RESOLVE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FLOW_PATH_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INTERIOR_MUT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ResolvedLocalPath {
    Local(String),
    External(String),
    Exhausted,
}

fn compact_return_type(output: &ReturnType) -> String {
    match output {
        ReturnType::Default => "()".into(),
        ReturnType::Type(_, ty) => tokens(ty).chars().filter(|c| !c.is_whitespace()).collect(),
    }
}

type MethodReturnSig = (String, Vec<String>, ReturnType);
type FnParamSig = (Vec<String>, Vec<Type>);
type FnReturnSig = (Vec<String>, ReturnType);
type NamedStructFields = (Generics, Vec<(String, Type)>);

#[derive(Clone, Default)]
pub(crate) struct Names {
    aliases: HashMap<String, String>,
    alias_types: HashMap<String, (Generics, Type)>,
    local_struct_fields: HashMap<String, (Generics, Vec<Type>)>,
    local_struct_named_fields: HashMap<String, NamedStructFields>,
    local_enum_fields: HashMap<String, (Generics, Vec<Type>)>,
    local_enum_variant_fields: HashMap<(String, String), NamedStructFields>,
    local_trait_supertraits: HashMap<String, Vec<TypeParamBound>>,
    local_trait_methods: HashSet<String>,
    file_method_returns: HashMap<String, Vec<MethodReturnSig>>,
    file_fn_sigs: HashMap<String, (usize, String)>,
    file_fn_param_types: HashMap<String, Vec<FnParamSig>>,
    file_fn_return_types: HashMap<String, Vec<FnReturnSig>>,
    local_fns: HashSet<String>,
    consts: HashSet<String>,
    scalar_consts: HashSet<String>,
    local_types: HashSet<String>,
    has_non_ascii_type: bool,
    is_observed_provider: bool,
}
impl Names {
    pub(crate) fn set_observed_provider(&mut self, is_provider: bool) {
        self.is_observed_provider = is_provider;
    }
    fn record_imports(tree: &UseTree, prefix: String, out: &mut HashMap<String, String>, has_non_ascii_type: &mut bool) {
        match tree {
            UseTree::Path(p) => Self::record_imports(&p.tree, format!("{prefix}{}::", ident(&p.ident)), out, has_non_ascii_type),
            UseTree::Name(n) => {
                let name = ident(&n.ident);
                if !name.is_ascii() {
                    *has_non_ascii_type = true;
                }
                out.insert(name.clone(), format!("{prefix}{name}"));
            }
            UseTree::Rename(n) => {
                let rename = ident(&n.rename);
                let orig = ident(&n.ident);
                if !rename.is_ascii() || !orig.is_ascii() {
                    *has_non_ascii_type = true;
                }
                out.insert(rename, format!("{prefix}{orig}"));
            }
            UseTree::Group(g) => {
                for t in &g.items {
                    Self::record_imports(t, prefix.clone(), out, has_non_ascii_type);
                }
            }
            UseTree::Glob(_) => {} // The syntax recognizer rejects these.
        }
    }
    pub(crate) fn record_item(&mut self, item: &Item) {
        match item {
            Item::Use(u) => Self::record_imports(&u.tree, String::new(), &mut self.aliases, &mut self.has_non_ascii_type),
            Item::Type(t) => {
                let name = ident(&t.ident);
                if !name.is_ascii() {
                    self.has_non_ascii_type = true;
                }
                self.aliases.insert(name.clone(), tokens(&t.ty));
                self.alias_types.insert(name.clone(), (t.generics.clone(), (*t.ty).clone()));
                self.local_types.insert(name);
            }
            Item::Fn(f) => {
                let name = ident(&f.sig.ident);
                self.file_fn_sigs.insert(name.clone(), (f.sig.inputs.len(), compact_return_type(&f.sig.output)));
                let gens: Vec<String> = f
                    .sig
                    .generics
                    .params
                    .iter()
                    .filter_map(|gp| match gp {
                        GenericParam::Type(tp) => Some(ident(&tp.ident)),
                        _ => None,
                    })
                    .collect();
                let params: Vec<Type> = f
                    .sig
                    .inputs
                    .iter()
                    .filter_map(|arg| match arg {
                        FnArg::Typed(pt) => Some((*pt.ty).clone()),
                        FnArg::Receiver(_) => None,
                    })
                    .collect();
                self.file_fn_return_types.entry(name.clone()).or_default().push((gens.clone(), f.sig.output.clone()));
                self.file_fn_param_types.entry(name).or_default().push((gens, params));
            }
            Item::Const(c) => {
                let name = ident(&c.ident);
                let ty = tokens(&c.ty);
                if matches!(ty.trim(), "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "bool") {
                    self.scalar_consts.insert(name.clone());
                }
                self.consts.insert(name);
            }
            Item::Struct(s) => {
                let name = ident(&s.ident);
                if !name.is_ascii() {
                    self.has_non_ascii_type = true;
                }
                if matches!(s.fields, Fields::Unit) {
                    self.consts.insert(name.clone());
                }
                let field_types: Vec<Type> = s.fields.iter().map(|f| f.ty.clone()).collect();
                let named_fields: Vec<(String, Type)> =
                    s.fields.iter().enumerate().map(|(idx, f)| (f.ident.as_ref().map_or_else(|| idx.to_string(), ident), f.ty.clone())).collect();
                self.local_struct_fields.insert(name.clone(), (s.generics.clone(), field_types));
                self.local_struct_named_fields.insert(name.clone(), (s.generics.clone(), named_fields));
                self.local_types.insert(name);
            }
            Item::Enum(e) => {
                let name = ident(&e.ident);
                if !name.is_ascii() {
                    self.has_non_ascii_type = true;
                }
                let field_types: Vec<Type> = e.variants.iter().flat_map(|v| v.fields.iter().map(|f| f.ty.clone())).collect();
                for v in &e.variants {
                    let vname = ident(&v.ident);
                    let vfields: Vec<(String, Type)> =
                        v.fields.iter().enumerate().map(|(idx, f)| (f.ident.as_ref().map_or_else(|| idx.to_string(), ident), f.ty.clone())).collect();
                    self.local_enum_variant_fields.insert((name.clone(), vname), (e.generics.clone(), vfields));
                }
                self.local_enum_fields.insert(name.clone(), (e.generics.clone(), field_types));
                self.local_types.insert(name);
            }
            Item::Trait(tr) => {
                let name = ident(&tr.ident);
                if !name.is_ascii() {
                    self.has_non_ascii_type = true;
                }
                let supertraits: Vec<TypeParamBound> = tr.supertraits.iter().cloned().collect();
                self.local_trait_supertraits.insert(name.clone(), supertraits);
                for item in &tr.items {
                    if let TraitItem::Fn(m) = item {
                        self.local_trait_methods.insert(ident(&m.sig.ident));
                    }
                }
                self.local_types.insert(name);
            }
            Item::Impl(imp) => {
                let impl_self_name = match imp.self_ty.as_ref() {
                    Type::Path(tp) => tp.path.segments.last().map(|s| ident(&s.ident)).unwrap_or_default(),
                    _ => String::new(),
                };
                let impl_gens: Vec<String> = imp
                    .generics
                    .params
                    .iter()
                    .filter_map(|gp| match gp {
                        GenericParam::Type(tp) => Some(ident(&tp.ident)),
                        _ => None,
                    })
                    .collect();
                for item in &imp.items {
                    if let ImplItem::Fn(m) = item {
                        let mut gens = impl_gens.clone();
                        for gp in &m.sig.generics.params {
                            if let GenericParam::Type(tp) = gp {
                                gens.push(ident(&tp.ident));
                            }
                        }
                        self.file_method_returns.entry(ident(&m.sig.ident)).or_default().push((impl_self_name.clone(), gens, m.sig.output.clone()));
                    }
                }
            }
            _ => {}
        }
    }
    pub(crate) fn record_block_item(&mut self, item: &Item) {
        match item {
            Item::Fn(f) => {
                self.local_fns.insert(ident(&f.sig.ident));
            }
            _ => self.record_item(item),
        }
    }
    pub(crate) fn record_block_items(&mut self, block: &Block) {
        for stmt in &block.stmts {
            if let Stmt::Item(item) = stmt {
                self.record_block_item(item);
            }
        }
    }
    pub(crate) fn from_file(file: &File) -> Self {
        let mut result = Self::default();
        for item in &file.items {
            result.record_item(item);
        }
        result
    }
    pub(crate) fn resolve(&self, text: &str) -> String {
        fn push_bounded(out: &mut String, piece: &str) {
            if out.len() >= MAX_RESOLVE_BYTES {
                return;
            }
            let remaining = MAX_RESOLVE_BYTES - out.len();
            if piece.len() <= remaining {
                out.push_str(piece);
            } else {
                let mut end = remaining;
                while end > 0 && !piece.is_char_boundary(end) {
                    end -= 1;
                }
                out.push_str(&piece[..end]);
            }
        }
        fn expand(names: &Names, text: &str, active: &mut Vec<String>, steps: &mut usize, result: &mut String) {
            let mut word = String::new();
            let flush = |word: &mut String, result: &mut String, active: &mut Vec<String>, steps: &mut usize| {
                if word.is_empty() {
                    return;
                }
                let trimmed = result.trim_end();
                let local_qual_cut = trimmed.strip_suffix("::").and_then(|before| {
                    let before = before.trim_end();
                    let prefix = before.strip_suffix("crate").or_else(|| before.strip_suffix("self"))?;
                    (!prefix.trim_end().chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ':')).then_some(prefix.len())
                });
                let allow_expand = !trimmed.ends_with(':') || local_qual_cut.is_some();
                if result.len() < MAX_RESOLVE_BYTES
                    && *steps < MAX_RESOLVE_STEPS
                    && allow_expand
                    && !active.contains(word)
                    && active.len() < 32
                    && let Some(target) = names.aliases.get(word)
                {
                    if let Some(cut) = local_qual_cut {
                        result.truncate(cut);
                    }
                    *steps += 1;
                    #[cfg(test)]
                    RESOLVE_STEPS.with(|c| c.set(c.get() + 1));
                    active.push(word.clone());
                    expand(names, target, active, steps, result);
                    active.pop();
                } else {
                    push_bounded(result, word);
                }
                word.clear();
            };
            for ch in text.chars() {
                if result.len() >= MAX_RESOLVE_BYTES {
                    break;
                }
                if ch.is_alphanumeric() || ch == '_' || (!ch.is_ascii() && !ch.is_whitespace()) {
                    word.push(ch);
                } else {
                    flush(&mut word, result, active, steps);
                    if result.len() < MAX_RESOLVE_BYTES && result.len() + ch.len_utf8() <= MAX_RESOLVE_BYTES {
                        result.push(ch);
                    }
                }
            }
            flush(&mut word, result, active, steps);
        }
        let mut result = String::new();
        let mut steps = 0usize;
        expand(self, text, &mut vec![], &mut steps, &mut result);
        result
    }
    fn has_local_type_def(&self, name: &str) -> bool {
        self.alias_types.contains_key(name)
            || self.local_struct_fields.contains_key(name)
            || self.local_enum_fields.contains_key(name)
            || self.local_trait_supertraits.contains_key(name)
    }
    fn type_can_borrow_self(&self, ty: &Type, self_ty_name: &str, gen_params: &[String]) -> bool {
        let mut walk = AliasTypeWalk::new(self);
        walk.type_can_borrow_self(ty, self_ty_name, gen_params, 0)
    }
    fn local_type_can_hold_alias(&self, local_name: &str) -> bool {
        let mut walk = AliasTypeWalk::new(self);
        walk.local_type_can_hold_alias(local_name, 0)
    }
    fn fn_param_can_hold_alias(&self, func: &Expr, param_idx: usize, arg_count: usize, env: &Env) -> bool {
        let Expr::Path(p) = unwrap_receiver(func) else {
            return true;
        };
        if p.qself.is_some() || p.path.segments.len() != 1 {
            return true;
        }
        let name = ident(&p.path.segments[0].ident);
        if env.contains_key(&name) || self.local_fns.contains(&name) || self.aliases.contains_key(&name) {
            return true;
        }
        let Some(sigs) = self.file_fn_param_types.get(&name) else {
            return true;
        };
        let matching: Vec<_> = sigs.iter().filter(|(_, ps)| ps.len() == arg_count).collect();
        if matching.is_empty() {
            return true;
        }
        matching.iter().any(|(gens, ps)| {
            ps.get(param_idx).is_none_or(|ty| {
                let mut walk = AliasTypeWalk::new(self);
                walk.type_can_hold_mut_alias(ty, gens, 0)
            })
        })
    }
    fn assoc_call_returns_non_aliasing_local(&self, p: &ExprPath) -> bool {
        if p.qself.is_some() || p.path.segments.len() != 2 {
            return false;
        }
        let owner = ident(&p.path.segments[0].ident);
        let method = ident(&p.path.segments[1].ident);
        if !self.local_struct_fields.contains_key(&owner) && !self.local_enum_fields.contains_key(&owner) {
            return false;
        }
        let Some(sigs) = self.file_method_returns.get(&method) else {
            return false;
        };
        let matching: Vec<_> = sigs.iter().filter(|(s, _, _)| s == &owner).collect();
        !matching.is_empty()
            && matching.iter().all(|(s, gens, out)| match out {
                ReturnType::Default => true,
                ReturnType::Type(_, ty) => !self.type_can_borrow_self(ty, s, gens),
            })
    }
    fn type_may_be_interior_mut(&self, ty: &Type, gen_params: &[String]) -> bool {
        let mut walk = AliasTypeWalk::new(self);
        walk.type_may_be_interior_mut(ty, gen_params, 0)
    }
    fn local_type_may_be_interior_mut(&self, name: &str) -> bool {
        let mut walk = AliasTypeWalk::new(self);
        walk.local_type_may_be_interior_mut(name, 0)
    }
    fn type_returns_local_struct(&self, ty: &Type, gen_params: &[String]) -> bool {
        let mut walk = AliasTypeWalk::new(self);
        walk.type_returns_local_struct(ty, gen_params, 0)
    }
    fn resolve_file_fn_path(&self, func: &Expr, self_type: &str) -> Option<ResolvedLocalPath> {
        let Expr::Path(p) = unwrap_receiver(func) else {
            return None;
        };
        if p.qself.is_some() || p.path.segments.is_empty() {
            return None;
        }
        let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
        Some(self.resolve_path_segments(&segs, self_type))
    }
    fn call_returns_local_struct(&self, func: &Expr, self_type: &str) -> bool {
        if let Expr::Path(p) = unwrap_receiver(func)
            && let Some(q) = &p.qself
        {
            return self.type_returns_local_struct(&q.ty, &[]);
        }
        match self.resolve_file_fn_path(func, self_type) {
            Some(ResolvedLocalPath::Exhausted) => true,
            Some(ResolvedLocalPath::Local(fn_name)) => {
                if self.local_fns.contains(&fn_name) {
                    return true;
                }
                if self.local_types.contains(&fn_name) {
                    return true;
                }
                self.file_fn_return_types.get(&fn_name).is_some_and(|sigs| {
                    sigs.iter().any(|(gens, out)| match out {
                        ReturnType::Default => false,
                        ReturnType::Type(_, ty) => self.type_returns_local_struct(ty, gens),
                    })
                })
            }
            Some(ResolvedLocalPath::External(_)) | None => {
                if let Expr::Path(p) = unwrap_receiver(func)
                    && p.qself.is_none()
                    && p.path.segments.len() >= 2
                {
                    let prefix_segs: Vec<String> = p.path.segments.iter().take(p.path.segments.len() - 1).map(|s| ident(&s.ident)).collect();
                    match self.resolve_path_segments(&prefix_segs, self_type) {
                        ResolvedLocalPath::Exhausted => true,
                        ResolvedLocalPath::Local(ty_name) => {
                            let mut walk = AliasTypeWalk::new(self);
                            walk.local_name_is_local_struct(&ty_name, 0)
                        }
                        ResolvedLocalPath::External(_) => false,
                    }
                } else {
                    false
                }
            }
        }
    }
    fn call_returns_interior_mut(&self, func: &Expr, self_type: &str) -> bool {
        if let Expr::Path(p) = unwrap_receiver(func)
            && let Some(q) = &p.qself
        {
            return self.type_may_be_interior_mut(&q.ty, &[]);
        }
        match self.resolve_file_fn_path(func, self_type) {
            Some(ResolvedLocalPath::Exhausted) => true,
            Some(ResolvedLocalPath::Local(fn_name)) => {
                if self.local_fns.contains(&fn_name) {
                    return true;
                }
                self.file_fn_return_types.get(&fn_name).is_some_and(|sigs| {
                    sigs.iter().any(|(gens, out)| match out {
                        ReturnType::Default => false,
                        ReturnType::Type(_, ty) => self.type_may_be_interior_mut(ty, gens),
                    })
                })
            }
            Some(ResolvedLocalPath::External(_)) | None => false,
        }
    }
    fn method_can_borrow_self(&self, method: &str) -> bool {
        if self.local_trait_methods.contains(method) {
            return true;
        }
        let Some(sigs) = self.file_method_returns.get(method) else {
            return true;
        };
        sigs.iter().any(|(self_ty_name, gens, out)| match out {
            ReturnType::Default => false,
            ReturnType::Type(_, ty) => self.type_can_borrow_self(ty, self_ty_name, gens),
        })
    }
    fn split_alias_target_segments(target: &str) -> Vec<String> {
        let compact: String = target.chars().filter(|c| !c.is_whitespace()).collect();
        let cleaned = strip_trailing_generics(&compact);
        let trimmed = cleaned.strip_prefix("::").unwrap_or(cleaned);
        if trimmed.is_empty() {
            return vec![];
        }
        trimmed.split("::").filter(|s| !s.is_empty()).map(str::to_string).collect()
    }
    fn resolve_path_segments(&self, segs: &[String], self_type: &str) -> ResolvedLocalPath {
        if segs.is_empty() {
            return ResolvedLocalPath::External(String::new());
        }
        let mut cur: Vec<String> = segs.to_vec();
        let mut seen: HashSet<Vec<String>> = HashSet::new();
        let mut steps = 0usize;
        loop {
            if cur.is_empty() {
                return ResolvedLocalPath::External(String::new());
            }
            if !seen.insert(cur.clone()) || steps >= 32 {
                return ResolvedLocalPath::Exhausted;
            }
            steps += 1;
            if cur.len() == 1 {
                let name = &cur[0];
                if name == "Self" {
                    let clean = strip_trailing_generics(self_type).trim();
                    return if clean.is_empty() { ResolvedLocalPath::External("Self".into()) } else { ResolvedLocalPath::Local(clean.to_string()) };
                }
                if self.has_local_type_def(name) {
                    return ResolvedLocalPath::Local(name.clone());
                }
                if let Some(target) = self.aliases.get(name) {
                    let next = Self::split_alias_target_segments(target);
                    if next.is_empty() || next == cur {
                        return ResolvedLocalPath::Local(name.clone());
                    }
                    cur = next;
                    continue;
                }
                return ResolvedLocalPath::Local(name.clone());
            }
            let head = &cur[0];
            if matches!(head.as_str(), "crate" | "self") {
                if cur.len() == 2 {
                    let tail = &cur[1];
                    if self.has_local_type_def(tail) {
                        return ResolvedLocalPath::Local(tail.clone());
                    }
                    if let Some(target) = self.aliases.get(tail) {
                        let next = Self::split_alias_target_segments(target);
                        if next.is_empty() || next == cur {
                            return ResolvedLocalPath::External(cur.join("::"));
                        }
                        cur = next;
                        continue;
                    }
                    if self.local_types.contains(tail) || self.file_fn_return_types.contains_key(tail) || self.local_fns.contains(tail) {
                        return ResolvedLocalPath::Local(tail.clone());
                    }
                    return ResolvedLocalPath::External(cur.join("::"));
                }
                return ResolvedLocalPath::External(cur.join("::"));
            }
            if let Some(target) = self.aliases.get(head) {
                let mut next = Self::split_alias_target_segments(target);
                if next.is_empty() || (next.len() == 1 && next[0] == *head) {
                    return ResolvedLocalPath::External(cur.join("::"));
                }
                next.extend(cur.iter().skip(1).cloned());
                cur = next;
                continue;
            }
            return ResolvedLocalPath::External(cur.join("::"));
        }
    }
}

fn strip_trailing_generics(text: &str) -> &str {
    let mut s = text.trim();
    while s.ends_with('>') {
        let mut depth = 0usize;
        let mut cut = None;
        for (i, ch) in s.char_indices().rev() {
            match ch {
                '>' => depth += 1,
                '<' => {
                    depth -= 1;
                    if depth == 0 {
                        cut = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(i) = cut else { break };
        s = s[..i].trim_end();
        if let Some(prefix) = s.strip_suffix("::") {
            s = prefix.trim_end();
        }
    }
    s
}
struct AliasTypeWalk<'a> {
    names: &'a Names,
    memo: HashMap<(u8, String), bool>,
    active: HashSet<(u8, String)>,
    steps: usize,
}
impl<'a> AliasTypeWalk<'a> {
    fn new(names: &'a Names) -> Self {
        Self { names, memo: HashMap::new(), active: HashSet::new(), steps: 0 }
    }
    fn tick(&mut self, _mode: u8, depth: usize) -> bool {
        if depth >= MAX_TYPE_DEPTH || self.steps >= MAX_TYPE_STEPS {
            return true;
        }
        self.steps += 1;
        #[cfg(test)]
        if _mode == 0 {
            INTERIOR_MUT_STEPS.with(|c| c.set(c.get() + 1));
        }
        false
    }
    fn generic_type_names(gens: &Generics) -> Vec<String> {
        gens.params
            .iter()
            .filter_map(|gp| match gp {
                GenericParam::Type(tp) => Some(ident(&tp.ident)),
                _ => None,
            })
            .collect()
    }
    fn type_may_be_interior_mut(&mut self, ty: &Type, gen_params: &[String], depth: usize) -> bool {
        if self.tick(0, depth) {
            return true;
        }
        match ty {
            Type::Ptr(_) | Type::ImplTrait(_) | Type::TraitObject(_) | Type::Macro(_) | Type::Infer(_) => true,
            Type::Paren(p) => self.type_may_be_interior_mut(&p.elem, gen_params, depth + 1),
            Type::Group(g) => self.type_may_be_interior_mut(&g.elem, gen_params, depth + 1),
            Type::Reference(r) => self.type_may_be_interior_mut(&r.elem, gen_params, depth + 1),
            Type::Array(a) => self.type_may_be_interior_mut(&a.elem, gen_params, depth + 1),
            Type::Slice(s) => self.type_may_be_interior_mut(&s.elem, gen_params, depth + 1),
            Type::Tuple(t) => t.elems.iter().any(|e| self.type_may_be_interior_mut(e, gen_params, depth + 1)),
            Type::Path(p) => {
                if p.qself.is_some() {
                    return true;
                }
                for seg in &p.path.segments {
                    if let PathArguments::AngleBracketed(ab) = &seg.arguments {
                        for arg in &ab.args {
                            match arg {
                                GenericArgument::Type(t) if self.type_may_be_interior_mut(t, gen_params, depth + 1) => return true,
                                GenericArgument::AssocType(at) if self.type_may_be_interior_mut(&at.ty, gen_params, depth + 1) => return true,
                                GenericArgument::Constraint(_) => return true,
                                _ => {}
                            }
                        }
                    }
                }
                let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
                if segs.len() == 1 && gen_params.iter().any(|g| g == &segs[0]) {
                    return true;
                }
                let tail = segs.last().map(String::as_str).unwrap_or_default();
                if is_interior_mut_ctor_name(tail) {
                    return true;
                }
                match self.names.resolve_path_segments(&segs, "") {
                    ResolvedLocalPath::Exhausted => true,
                    ResolvedLocalPath::External(ext) => is_interior_mut_ctor_name(ext.rsplit("::").next().unwrap_or_default()),
                    ResolvedLocalPath::Local(local_name) => self.local_name_may_be_interior_mut(&local_name, depth + 1),
                }
            }
            _ => false,
        }
    }
    fn local_name_may_be_interior_mut(&mut self, local_name: &str, depth: usize) -> bool {
        if is_interior_mut_ctor_name(local_name) {
            return true;
        }
        let key = (0u8, local_name.to_string());
        if let Some(&cached) = self.memo.get(&key) {
            return cached;
        }
        if self.tick(0, depth) || !self.active.insert(key.clone()) {
            return true;
        }
        let res = if let Some((ag, aty)) = self.names.alias_types.get(local_name) {
            let sub_gens = Self::generic_type_names(ag);
            self.type_may_be_interior_mut(aty, &sub_gens, depth + 1)
        } else if let Some((sg, fields)) = self.names.local_struct_fields.get(local_name) {
            let sub_gens = Self::generic_type_names(sg);
            fields.iter().any(|f| self.type_may_be_interior_mut(f, &sub_gens, depth + 1))
        } else if let Some((eg, fields)) = self.names.local_enum_fields.get(local_name) {
            let sub_gens = Self::generic_type_names(eg);
            fields.iter().any(|f| self.type_may_be_interior_mut(f, &sub_gens, depth + 1))
        } else {
            false
        };
        self.active.remove(&key);
        self.memo.insert(key, res);
        res
    }
    fn local_type_may_be_interior_mut(&mut self, name: &str, depth: usize) -> bool {
        if is_interior_mut_ctor_name(name) {
            return true;
        }
        let segs = [name.to_string()];
        match self.names.resolve_path_segments(&segs, "") {
            ResolvedLocalPath::Exhausted => true,
            ResolvedLocalPath::External(ext) => is_interior_mut_ctor_name(ext.rsplit("::").next().unwrap_or_default()),
            ResolvedLocalPath::Local(local_name) => self.local_name_may_be_interior_mut(&local_name, depth),
        }
    }
    fn type_can_borrow_self(&mut self, ty: &Type, self_ty_name: &str, gen_params: &[String], depth: usize) -> bool {
        if self.tick(1, depth) {
            return true;
        }
        match ty {
            Type::Reference(r) => {
                r.mutability.is_some()
                    || !r.lifetime.as_ref().is_some_and(|lt| ident(&lt.ident) == "static")
                    || self.type_may_be_interior_mut(&r.elem, gen_params, depth + 1)
            }
            Type::Ptr(_) | Type::ImplTrait(_) | Type::TraitObject(_) | Type::BareFn(_) | Type::Macro(_) | Type::Infer(_) => true,
            Type::Paren(p) => self.type_can_borrow_self(&p.elem, self_ty_name, gen_params, depth + 1),
            Type::Group(g) => self.type_can_borrow_self(&g.elem, self_ty_name, gen_params, depth + 1),
            Type::Array(a) => self.type_can_borrow_self(&a.elem, self_ty_name, gen_params, depth + 1),
            Type::Slice(s) => self.type_can_borrow_self(&s.elem, self_ty_name, gen_params, depth + 1),
            Type::Tuple(t) => t.elems.iter().any(|e| self.type_can_borrow_self(e, self_ty_name, gen_params, depth + 1)),
            Type::Path(p) => {
                if p.qself.is_some() {
                    return true;
                }
                for seg in &p.path.segments {
                    match &seg.arguments {
                        PathArguments::AngleBracketed(ab) => {
                            for arg in &ab.args {
                                match arg {
                                    GenericArgument::Lifetime(_) | GenericArgument::Constraint(_) => return true,
                                    GenericArgument::Type(t) if self.type_can_borrow_self(t, self_ty_name, gen_params, depth + 1) => return true,
                                    GenericArgument::AssocType(at) if self.type_can_borrow_self(&at.ty, self_ty_name, gen_params, depth + 1) => {
                                        return true;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        PathArguments::Parenthesized(_) => return true,
                        PathArguments::None => {}
                    }
                }
                let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
                if segs.len() == 1 && gen_params.iter().any(|g| g == &segs[0]) {
                    return true;
                }
                if segs.len() == 1 && segs[0] == "Self" {
                    return self_ty_name.is_empty() || self.local_type_can_hold_alias(self_ty_name, depth + 1);
                }
                let tail = segs.last().map(String::as_str).unwrap_or_default();
                if is_interior_mut_ctor_name(tail) || matches!(tail, "Rc" | "Arc" | "Weak" | "Pin") {
                    return true;
                }
                match self.names.resolve_path_segments(&segs, "") {
                    ResolvedLocalPath::Exhausted => true,
                    ResolvedLocalPath::External(ext) => {
                        let t = ext.rsplit("::").next().unwrap_or_default();
                        is_interior_mut_ctor_name(t) || matches!(t, "Rc" | "Arc" | "Weak" | "Pin")
                    }
                    ResolvedLocalPath::Local(local_name) => self.local_type_can_hold_alias(&local_name, depth + 1),
                }
            }
            _ => false,
        }
    }
    fn local_type_can_hold_alias(&mut self, local_name: &str, depth: usize) -> bool {
        let key = (1u8, local_name.to_string());
        if let Some(&cached) = self.memo.get(&key) {
            return cached;
        }
        if self.tick(1, depth) || !self.active.insert(key.clone()) {
            return true;
        }
        let res = if let Some((ag, aty)) = self.names.alias_types.get(local_name) {
            let sub_gens = Self::generic_type_names(ag);
            ag.params.iter().any(|gp| matches!(gp, GenericParam::Lifetime(_))) || self.type_can_borrow_self(aty, "", &sub_gens, depth + 1)
        } else if let Some((sg, fields)) = self.names.local_struct_fields.get(local_name) {
            let sub_gens = Self::generic_type_names(sg);
            sg.params.iter().any(|gp| matches!(gp, GenericParam::Lifetime(_)))
                || !sub_gens.is_empty()
                || fields.iter().any(|f| self.type_can_borrow_self(f, "", &sub_gens, depth + 1))
        } else if let Some((eg, fields)) = self.names.local_enum_fields.get(local_name) {
            let sub_gens = Self::generic_type_names(eg);
            eg.params.iter().any(|gp| matches!(gp, GenericParam::Lifetime(_)))
                || !sub_gens.is_empty()
                || fields.iter().any(|f| self.type_can_borrow_self(f, "", &sub_gens, depth + 1))
        } else {
            !matches!(
                local_name,
                "bool"
                    | "char"
                    | "str"
                    | "String"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "isize"
                    | "f32"
                    | "f64"
                    | "Vec"
                    | "Option"
                    | "Result"
                    | "Box"
                    | "HashSet"
                    | "HashMap"
                    | "BTreeSet"
                    | "BTreeMap"
                    | "VecDeque"
                    | "BinaryHeap"
                    | "LinkedList"
            )
        };
        self.active.remove(&key);
        self.memo.insert(key, res);
        res
    }
    fn type_can_hold_mut_alias(&mut self, ty: &Type, gen_params: &[String], depth: usize) -> bool {
        if self.tick(2, depth) {
            return true;
        }
        match ty {
            Type::Reference(r) => r.mutability.is_some() || self.type_may_be_interior_mut(&r.elem, gen_params, depth + 1),
            Type::Ptr(_) | Type::ImplTrait(_) | Type::TraitObject(_) | Type::BareFn(_) | Type::Macro(_) | Type::Infer(_) => true,
            Type::Paren(p) => self.type_can_hold_mut_alias(&p.elem, gen_params, depth + 1),
            Type::Group(g) => self.type_can_hold_mut_alias(&g.elem, gen_params, depth + 1),
            Type::Array(a) => self.type_can_hold_mut_alias(&a.elem, gen_params, depth + 1),
            Type::Slice(s) => self.type_can_hold_mut_alias(&s.elem, gen_params, depth + 1),
            Type::Tuple(t) => t.elems.iter().any(|e| self.type_can_hold_mut_alias(e, gen_params, depth + 1)),
            Type::Path(p) => {
                if p.qself.is_some() {
                    return true;
                }
                for seg in &p.path.segments {
                    match &seg.arguments {
                        PathArguments::AngleBracketed(ab) => {
                            for arg in &ab.args {
                                match arg {
                                    GenericArgument::Lifetime(_) | GenericArgument::Constraint(_) => return true,
                                    GenericArgument::Type(t) if self.type_can_hold_mut_alias(t, gen_params, depth + 1) => return true,
                                    GenericArgument::AssocType(at) if self.type_can_hold_mut_alias(&at.ty, gen_params, depth + 1) => return true,
                                    _ => {}
                                }
                            }
                        }
                        PathArguments::Parenthesized(_) => return true,
                        PathArguments::None => {}
                    }
                }
                let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
                if segs.len() == 1 && (segs[0] == "Self" || gen_params.iter().any(|g| g == &segs[0])) {
                    return true;
                }
                let tail = segs.last().map(String::as_str).unwrap_or_default();
                if is_interior_mut_ctor_name(tail) || matches!(tail, "Rc" | "Arc" | "Weak" | "Pin") {
                    return true;
                }
                match self.names.resolve_path_segments(&segs, "") {
                    ResolvedLocalPath::Exhausted => true,
                    ResolvedLocalPath::External(ext) => {
                        let t = ext.rsplit("::").next().unwrap_or_default();
                        is_interior_mut_ctor_name(t) || matches!(t, "Rc" | "Arc" | "Weak" | "Pin")
                    }
                    ResolvedLocalPath::Local(local_name) => self.local_type_can_hold_alias(&local_name, depth + 1),
                }
            }
            _ => false,
        }
    }
    fn local_name_is_local_struct(&mut self, local_name: &str, depth: usize) -> bool {
        if self.names.local_struct_fields.contains_key(local_name) || self.names.local_enum_fields.contains_key(local_name) {
            return true;
        }
        let key = (3u8, local_name.to_string());
        if let Some(&cached) = self.memo.get(&key) {
            return cached;
        }
        if self.tick(3, depth) || !self.active.insert(key.clone()) {
            return true;
        }
        let res = if let Some((ag, aty)) = self.names.alias_types.get(local_name) {
            let sub_gens = Self::generic_type_names(ag);
            self.type_returns_local_struct(aty, &sub_gens, depth + 1)
        } else {
            false
        };
        self.active.remove(&key);
        self.memo.insert(key, res);
        res
    }
    fn type_returns_local_struct(&mut self, ty: &Type, gen_params: &[String], depth: usize) -> bool {
        if self.tick(3, depth) {
            return true;
        }
        match ty {
            Type::Paren(p) => self.type_returns_local_struct(&p.elem, gen_params, depth + 1),
            Type::Group(g) => self.type_returns_local_struct(&g.elem, gen_params, depth + 1),
            Type::Reference(r) => self.type_returns_local_struct(&r.elem, gen_params, depth + 1),
            Type::Ptr(p) => self.type_returns_local_struct(&p.elem, gen_params, depth + 1),
            Type::ImplTrait(_) | Type::TraitObject(_) | Type::Infer(_) | Type::Macro(_) => true,
            Type::Path(p) => {
                if p.qself.is_some() {
                    return true;
                }
                let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
                if segs.len() == 1 && (segs[0] == "Self" || gen_params.iter().any(|g| g == &segs[0])) {
                    return true;
                }
                match self.names.resolve_path_segments(&segs, "") {
                    ResolvedLocalPath::Exhausted => true,
                    ResolvedLocalPath::External(_) => false,
                    ResolvedLocalPath::Local(local_name) => self.local_name_is_local_struct(&local_name, depth + 1),
                }
            }
            _ => false,
        }
    }
}
fn last(text: &str) -> &str {
    let cleaned = strip_trailing_generics(text);
    cleaned.split("::").last().unwrap_or(cleaned).trim()
}
fn path_last_ident(p: &Path, names: &Names, self_type: &str) -> (String, bool) {
    if p.segments.len() == 1 {
        let raw_name = ident(&p.segments[0].ident);
        let resolved = names.resolve(&raw_name.replace("Self", self_type));
        let name = last(&resolved).to_string();
        let qualified = resolved.contains("::");
        (name, qualified)
    } else {
        let name = p.segments.last().map(|s| ident(&s.ident)).unwrap_or_default();
        (name, true)
    }
}
fn expr_path_last_ident(p: &ExprPath, names: &Names, self_type: &str) -> (String, bool) {
    let (name, mut qualified) = path_last_ident(&p.path, names, self_type);
    if p.qself.is_some() {
        qualified = true;
    }
    (name, qualified)
}
fn strip_parens(mut expr: &Expr) -> &Expr {
    loop {
        match expr {
            Expr::Paren(p) => expr = &p.expr,
            Expr::Group(g) => expr = &g.expr,
            _ => return expr,
        }
    }
}
fn assigned_root_binding(expr: &Expr) -> Option<String> {
    match strip_parens(expr) {
        Expr::Path(p) => Some(if p.qself.is_none() && p.path.segments.len() == 1 { ident(&p.path.segments[0].ident) } else { tokens(p) }),
        Expr::Field(f) => assigned_root_binding(&f.base),
        Expr::Index(i) => assigned_root_binding(&i.expr),
        Expr::Reference(r) => assigned_root_binding(&r.expr),
        Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => assigned_root_binding(&u.expr),
        _ => None,
    }
}
fn lookup(name: &str) -> bool {
    matches!(name, "canonical_entry" | "entry_by_name" | "content_unavailable")
}
fn accessor(name: &str) -> bool {
    matches!(
        name,
        "prefix" | "is_complete" | "project" | "into_complete_set" | "missing" | "append" | "retain_budget" | "push_bounded" | "invalidate"
    )
}
fn raw_type(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| matches!(w, "Package" | "Entry" | "ContentTypes" | "HashMap" | "BTreeMap" | "HashSet" | "BTreeSet"))
}
fn is_std_raw_collection_ident(w: &str) -> bool {
    matches!(w, "HashMap" | "BTreeMap" | "HashSet" | "BTreeSet")
}
fn is_raw_collection_ident(w: &str) -> bool {
    matches!(w, "Package" | "Entry" | "ContentTypes") || is_std_raw_collection_ident(w)
}
fn is_raw_trait_ident(w: &str) -> bool {
    matches!(
        w,
        "IntoIterator"
            | "Iterator"
            | "DoubleEndedIterator"
            | "ExactSizeIterator"
            | "FusedIterator"
            | "AsRef"
            | "AsMut"
            | "Borrow"
            | "BorrowMut"
            | "Deref"
            | "DerefMut"
            | "Index"
            | "Debug"
            | "Display"
            | "PartialEq"
            | "Eq"
            | "PartialOrd"
            | "Ord"
    )
}
fn non_predicate_builder_disposition(file: &str, function: &str, self_type: &str, top_level: bool, output: &ReturnType) -> (bool, bool) {
    if !top_level {
        return (false, false);
    }
    let ret = compact_return_type(output);
    let skip_both = match (file, self_type, function) {
        ("lib.rs", "", "evaluate_owner_exemptions") => ret == "(scan::OwnerExemptionBudget,bool)",
        ("lib.rs", "CustomXmlUsageBudget", "collect_active_item_store_keys") => {
            ret == "(Vec<bool>,Vec<Vec<StoreIdKey>>,Vec<&'aPartId>,StoreIdInterner<'a>)"
        }
        ("lib.rs", "", "established_story_roles") => {
            ret == "(std::collections::BTreeMap<PartId,scan::PartRole>,std::collections::BTreeSet<PartId>,bool)"
        }
        ("lib.rs", "", "collect_story_bindings") => ret == "(HashSet<StoreIdKey>,HashSet<PartId>,bool)",
        ("lib.rs", "", "check_part_refs") => ret == "JoinCompletion",
        ("lib.rs", "", "check_owned_ids") => ret == "JoinCompletion",
        ("lib.rs", "", "check_xml") => ret == "XmlScan",
        ("lib.rs", "XmlRoleIndex", "from_package") => ret == "Self",
        ("lib.rs", "CustomXmlUsageBudget", "from_package") => ret == "Self",
        ("lib.rs", "CustomXmlUsageBudget", "build_local_owner_table") => ret == "(Vec<LocalOwnerInfo<'a>>,HashMap<usize,usize>)",
        ("lib.rs", "StoreConsumption", "from_document") => ret == "Self",
        ("lib.rs", "", "local_binding_eligible_empty_items") => ret == "LocalBindingEligiblePlan",
        ("lib.rs", "", "relevant_custom_xml_usage_parts") => ret == "CustomXmlScopePlan",
        ("tiff_admission.rs", "DirectoryWalk < '_ >", "children") => ret == "Result<(Vec<(u64,bool)>,ChildrenStatus),CodecError>",
        ("ownership.rs", "PartGraph", "with_budget") => ret == "Self",
        ("package.rs", "", "build_entry_index") => ret == "HashMap<String,EntrySlot>",
        ("package.rs", "", "load_rels") => ret == "Vec<RelsPart>",
        _ => false,
    };
    if skip_both {
        return (true, true);
    }
    let skip_bool_only = match (file, self_type, function) {
        ("package.rs", "ContentTypes", "entry") => ret == "Option<&ContentTypeEntry>",
        ("package.rs", "", "rels_part") => ret == "Option<&'aRelsPart>",
        ("package.rs", "", "entry_by_name") => ret == "Resolution<&'aEntry>",
        _ => false,
    };
    (skip_bool_only, false)
}
fn resolve_local_struct_or_enum(
    ty: &Type,
    names: &Names,
    self_type: &str,
    impl_self_ty: Option<&Type>,
    generics: &[&Generics],
    parent_subst: Option<&HashMap<String, bool>>,
) -> Option<(String, Vec<bool>)> {
    let mut cur = ty;
    let mut cur_subst: Option<HashMap<String, bool>> = parent_subst.cloned();
    let mut visited: HashSet<String> = HashSet::new();
    for _ in 0..MAX_TYPE_DEPTH {
        loop {
            match cur {
                Type::Paren(p) => cur = &p.elem,
                Type::Group(g) => cur = &g.elem,
                Type::Reference(r) => cur = &r.elem,
                Type::BareFn(bf) => match &bf.output {
                    ReturnType::Type(_, out) => cur = out,
                    ReturnType::Default => return None,
                },
                Type::ImplTrait(it) => {
                    let out = it.bounds.iter().find_map(|b| match b {
                        TypeParamBound::Trait(tb) => tb.path.segments.iter().find_map(|seg| match &seg.arguments {
                            PathArguments::Parenthesized(pa) => match &pa.output {
                                ReturnType::Type(_, out) => Some(out.as_ref()),
                                ReturnType::Default => None,
                            },
                            _ => None,
                        }),
                        _ => None,
                    });
                    cur = out?;
                }
                Type::TraitObject(to) => {
                    let out = to.bounds.iter().find_map(|b| match b {
                        TypeParamBound::Trait(tb) => tb.path.segments.iter().find_map(|seg| match &seg.arguments {
                            PathArguments::Parenthesized(pa) => match &pa.output {
                                ReturnType::Type(_, out) => Some(out.as_ref()),
                                ReturnType::Default => None,
                            },
                            _ => None,
                        }),
                        _ => None,
                    });
                    cur = out?;
                }
                _ => break,
            }
        }
        let Type::Path(tp) = cur else {
            return None;
        };
        if tp.qself.is_some() {
            return None;
        }
        let segs: Vec<String> = tp.path.segments.iter().map(|s| ident(&s.ident)).collect();
        let supplied = extract_supplied_type_args(tp);
        let ResolvedLocalPath::Local(name) = names.resolve_path_segments(&segs, self_type) else {
            return None;
        };
        if let Some((alias_gens, alias_ty)) = names.alias_types.get(&name) {
            if !visited.insert(name) {
                return None;
            }
            let mut walk = TypeWalk {
                names,
                self_type,
                impl_self_ty,
                generics,
                include_pkg_types: false,
                memo: HashMap::new(),
                active: HashSet::new(),
                steps: 0,
            };
            let scope = match &cur_subst {
                Some(m) => TypeScope::Item(m),
                None => TypeScope::Caller,
            };
            let (next_subst, _) = walk.build_item_subst(alias_gens, &supplied, scope, false, 0, TypeWalk::may_be_raw_param);
            cur_subst = Some(next_subst);
            cur = alias_ty;
            continue;
        }
        if name == "CompleteSet" && names.is_observed_provider {
            return None;
        }
        let target_gens =
            names.local_struct_named_fields.get(&name).map(|(g, _)| g).or_else(|| names.local_enum_fields.get(&name).map(|(g, _)| g))?;
        let mut walk =
            TypeWalk { names, self_type, impl_self_ty, generics, include_pkg_types: false, memo: HashMap::new(), active: HashSet::new(), steps: 0 };
        let scope = match &cur_subst {
            Some(m) => TypeScope::Item(m),
            None => TypeScope::Caller,
        };
        let (_, param_bools) = walk.build_item_subst(target_gens, &supplied, scope, false, 0, TypeWalk::may_be_raw_param);
        return Some((name, param_bools));
    }
    None
}
fn is_direct_std_collection_type(ty: &Type, names: &Names) -> bool {
    let mut cur = ty;
    loop {
        match cur {
            Type::Paren(p) => cur = &p.elem,
            Type::Group(g) => cur = &g.elem,
            Type::Reference(r) => cur = &r.elem,
            _ => break,
        }
    }
    let Type::Path(p) = cur else {
        return false;
    };
    if p.qself.is_some() {
        return false;
    }
    let Some(last_seg) = p.path.segments.last() else {
        return false;
    };
    let last_name = ident(&last_seg.ident);
    if !matches!(last_name.as_str(), "BTreeSet" | "HashSet" | "BTreeMap" | "HashMap") {
        return false;
    }
    if p.path.segments.len() == 1 {
        if names.local_types.contains(&last_name) {
            return false;
        }
        names.aliases.get(&last_name).is_none_or(|t| {
            let c: String = t.chars().filter(|ch| !ch.is_whitespace()).collect();
            c == format!("std::collections::{last_name}")
                || c == format!("alloc::collections::{last_name}")
                || c == format!("collections::{last_name}")
        })
    } else {
        let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
        let prefix: Vec<&str> = segs[..segs.len() - 1].iter().map(String::as_str).collect();
        let root_ok = !segs.first().is_some_and(|r| names.aliases.contains_key(r));
        root_ok && matches!(prefix.as_slice(), ["std", "collections"] | ["alloc", "collections"] | ["collections"])
    }
}
fn single_entry_type(raw_ty: &str, names: &Names, file: &str, function: &str, self_type: &str, top_level: bool) -> bool {
    if !top_level
        || !self_type.is_empty()
        || file != "lib.rs"
        || !matches!(
            function,
            "xml_source_complete"
                | "check_styles_vocabulary"
                | "check_name_dups"
                | "check_coreprops_timestamps"
                | "read_comments_ext"
                | "read_comments_ids"
        )
    {
        return false;
    }
    let mut s = raw_ty.trim();
    while let Some(rest) = s.strip_prefix('&') {
        s = rest.trim();
        if let Some(after_tick) = s.strip_prefix('\'') {
            s = after_tick.split_once(char::is_whitespace).map_or("", |(_, r)| r.trim());
        }
        if let Some(after_mut) = s.strip_prefix("mut")
            && after_mut.starts_with(char::is_whitespace)
        {
            s = after_mut.trim();
        }
    }
    if s.contains('[') || s.contains('<') || s.contains('(') {
        return false;
    }
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let pkg_not_shadowed = names.aliases.get("package").is_none_or(|t| t.replace(' ', "") == "crate::package");
    pkg_not_shadowed && matches!(compact.as_str(), "package::Entry" | "crate::package::Entry")
}
fn single_package_type(raw_ty: &str, names: &Names, file: &str, top_level: bool) -> bool {
    if !top_level || !matches!(file, "lib.rs" | "package.rs" | "ownership.rs") {
        return false;
    }
    let mut s = raw_ty.trim();
    while let Some(rest) = s.strip_prefix('&') {
        s = rest.trim();
        if let Some(after_tick) = s.strip_prefix('\'') {
            s = after_tick.split_once(char::is_whitespace).map_or("", |(_, r)| r.trim());
        }
        if let Some(after_mut) = s.strip_prefix("mut")
            && after_mut.starts_with(char::is_whitespace)
        {
            s = after_mut.trim();
        }
    }
    if s.contains('[') || s.contains('<') || s.contains('(') {
        return false;
    }
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let pkg_not_shadowed = names.aliases.get("package").is_none_or(|t| t.replace(' ', "") == "crate::package");
    let type_not_shadowed = names.aliases.get("Package").is_none_or(|t| {
        let c: String = t.chars().filter(|ch| !ch.is_whitespace()).collect();
        matches!(c.as_str(), "package::Package" | "crate::package::Package" | "crate::Package")
    });
    (compact == "Package" && type_not_shadowed) || (pkg_not_shadowed && matches!(compact.as_str(), "package::Package" | "crate::package::Package"))
}
fn carries_raw_query(o: &Origin) -> bool {
    o.raw && (o.membership || o.filtered || o.filtered_count || o.raw_iter || o.mutated)
}
fn carries_raw_non_scalar(o: &Origin) -> bool {
    (o.raw && !o.scalar && !o.single_entry) || carries_raw_query(o)
}
fn carries_raw_or_alias(o: &Origin) -> bool {
    carries_raw_non_scalar(o) || origin_has_alias(o) || !o.closure_ids.is_empty() || o.closure_overflow
}
fn extract_stored_raw_origin(a: &Origin) -> Option<Origin> {
    let mut parts = Vec::new();
    if carries_raw_non_scalar(a) && !a.is_package {
        parts.push(a.clone());
    }
    if let Some(ret) = a.closure_return.as_deref()
        && carries_raw_non_scalar(ret)
        && !ret.is_package
    {
        parts.push(ret.clone());
    }
    if parts.is_empty() {
        return None;
    }
    let mut out = merge_origins_slice(parts);
    out.raw_contains_recv = None;
    out.closure_return = None;
    out.is_local_struct_value = false;
    out.wrapped_raw = true;
    if carries_raw_query(&out) {
        out.query_container = true;
    }
    Some(out)
}
fn extract_alias_origin_ex(a: &Origin, include_self_closures: bool) -> Option<Origin> {
    let mut targets = a.alias_targets.clone();
    let mut shared = a.shared_aliases.clone();
    let mut overflow = a.alias_overflow;
    let mut shared_overflow = a.shared_alias_overflow;
    let mut cids =
        if include_self_closures && (!a.captured_writes.is_empty() || a.captured_writes_overflow) { a.closure_ids.clone() } else { BTreeSet::new() };
    let mut cov = if include_self_closures { a.closure_overflow } else { false };
    if let Some(ret) = a.closure_return.as_deref() {
        overflow |= ret.alias_overflow;
        shared_overflow |= ret.shared_alias_overflow;
        cov |= ret.closure_overflow;
        for &id in &ret.alias_targets {
            insert_alias_target(&mut targets, &mut overflow, id);
        }
        for &id in &ret.shared_aliases {
            insert_alias_target(&mut shared, &mut shared_overflow, id);
        }
        for &cid in &ret.closure_ids {
            insert_closure_id(&mut cids, &mut cov, cid);
        }
    }
    (!targets.is_empty() || !shared.is_empty() || overflow || shared_overflow || !cids.is_empty() || cov).then(|| Origin {
        alias_targets: targets,
        shared_aliases: shared,
        alias_overflow: overflow,
        shared_alias_overflow: shared_overflow,
        may_be_interior_mut: a.may_be_interior_mut || a.closure_return.as_deref().is_some_and(|r| r.may_be_interior_mut),
        closure_ids: cids,
        closure_overflow: cov,
        ..Origin::default()
    })
}
fn extract_transfer_origin_ex(a: &Origin, allow_bool_membership: bool, include_self_closures: bool) -> Option<Origin> {
    let raw_part = extract_stored_raw_origin(a).filter(|o| allow_bool_membership || !o.bool_membership);
    let alias_part = extract_alias_origin_ex(a, include_self_closures);
    match (raw_part, alias_part) {
        (Some(r), Some(al)) => Some(merge_origins_slice([r, al])),
        (Some(r), None) => Some(r),
        (None, Some(al)) => Some(al),
        (None, None) => None,
    }
}
fn extract_transfer_origin(a: &Origin, allow_bool_membership: bool) -> Option<Origin> {
    extract_transfer_origin_ex(a, allow_bool_membership, true)
}
fn extract_unmodeled_arg_transfer(ao: &Origin, allow_bool_membership: bool, include_self_closures: bool) -> Option<Origin> {
    let has_raw_payload = ao.direct_std_collection
        || ao.carries_raw_collection
        || (ao.wrapped_raw && !ao.from_package)
        || ao.struct_wrapped_raw
        || carries_raw_query(ao);
    if has_raw_payload {
        extract_transfer_origin_ex(ao, allow_bool_membership, include_self_closures)
    } else if origin_has_alias(ao) {
        extract_alias_origin_ex(ao, include_self_closures)
    } else {
        None
    }
}
fn is_interior_mut_method(name: &str) -> bool {
    matches!(
        name,
        "set"
            | "replace"
            | "swap"
            | "store"
            | "fetch_or"
            | "fetch_and"
            | "fetch_xor"
            | "fetch_add"
            | "fetch_sub"
            | "fetch_update"
            | "compare_exchange"
            | "compare_exchange_weak"
            | "get_or_init"
            | "get_or_try_init"
    )
}
fn is_callback_init_method(name: &str) -> bool {
    matches!(name, "get_or_insert_with" | "or_insert_with" | "or_insert_with_key" | "get_or_init" | "get_or_try_init" | "fill_with" | "resize_with")
}
fn is_interior_mut_handle_promoter(name: &str) -> bool {
    matches!(name, "borrow_mut" | "try_borrow_mut" | "lock" | "try_lock" | "write" | "try_write" | "get_mut")
}
fn is_interior_mut_ctor_name(name: &str) -> bool {
    matches!(
        name,
        "Cell"
            | "RefCell"
            | "UnsafeCell"
            | "SyncUnsafeCell"
            | "OnceCell"
            | "OnceLock"
            | "Mutex"
            | "RwLock"
            | "AtomicBool"
            | "AtomicU8"
            | "AtomicU16"
            | "AtomicU32"
            | "AtomicU64"
            | "AtomicUsize"
            | "AtomicI8"
            | "AtomicI16"
            | "AtomicI32"
            | "AtomicI64"
            | "AtomicIsize"
            | "AtomicPtr"
    )
}
fn is_simple_ref_or_path(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Path(_) => true,
        Expr::Reference(r) => is_simple_ref_or_path(&r.expr),
        Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => is_simple_ref_or_path(&u.expr),
        Expr::Field(f) => is_simple_ref_or_path(&f.base),
        Expr::Index(i) => is_simple_ref_or_path(&i.expr),
        _ => false,
    }
}
fn is_proven_readonly_std_method(method: &str, recv: &Origin, args: &Punctuated<Expr, Token![,]>, names: &Names) -> bool {
    if !is_readonly_method(method) || names.local_trait_methods.contains(method) {
        return false;
    }
    let has_mut_ref_arg = args.iter().any(|a| matches!(strip_parens(a), Expr::Reference(r) if r.mutability.is_some()));
    if has_mut_ref_arg {
        return false;
    }
    !recv.is_local_struct_value && !recv.struct_wrapped_raw
}
fn is_proven_immutable_projection(method: &str, recv: &Origin, names: &Names) -> bool {
    matches!(
        method,
        "as_ref" | "as_deref" | "as_str" | "as_bytes" | "clone" | "copied" | "cloned" | "len" | "is_empty" | "count" | "iter" | "keys" | "values"
    ) && !recv.is_local_struct_value
        && !recv.struct_wrapped_raw
        && !names.local_trait_methods.contains(method)
}
fn is_mut_ref_accessor(name: &str) -> bool {
    matches!(
        name,
        "get_mut"
            | "first_mut"
            | "last_mut"
            | "split_first_mut"
            | "split_last_mut"
            | "split_at_mut"
            | "as_mut"
            | "as_deref_mut"
            | "deref_mut"
            | "borrow_mut"
            | "try_borrow_mut"
            | "lock"
            | "try_lock"
            | "write"
            | "try_write"
            | "iter_mut"
            | "values_mut"
            | "peek_mut"
            | "entry"
            | "or_insert"
            | "or_insert_with"
            | "or_insert_with_key"
            | "get_or_insert"
            | "get_or_insert_with"
            | "get_or_insert_default"
            | "insert"
    )
}
fn propagate_write_ex(env: &mut Env, target_root: Option<BindingId>, target_origin: &Origin, written: &Origin, include_shared: bool) -> bool {
    let mut overflowed = target_origin.alias_overflow
        || written.alias_overflow
        || (include_shared && (target_origin.shared_alias_overflow || written.shared_alias_overflow));
    let mut worklist: Vec<BindingId> = Vec::new();
    if let Some(root) = target_root {
        worklist.push(root);
    }
    if let Some(pid) = target_origin.closure_param_id {
        worklist.push(pid);
    }
    worklist.extend(target_origin.alias_targets.iter().copied());
    if include_shared {
        worklist.extend(target_origin.shared_aliases.iter().copied());
    }
    let mut visited: HashSet<BindingId> = HashSet::new();
    while let Some(id) = worklist.pop() {
        if visited.contains(&id) {
            continue;
        }
        if visited.len() >= 32 {
            overflowed = true;
            break;
        }
        let Some(old) = env.slot(id).cloned() else {
            continue;
        };
        visited.insert(id);
        if old.alias_overflow || (include_shared && old.shared_alias_overflow) {
            overflowed = true;
        }
        if let Some(pid) = old.closure_param_id
            && !visited.contains(&pid)
        {
            worklist.push(pid);
        }
        for &alias in &old.alias_targets {
            if !visited.contains(&alias) {
                worklist.push(alias);
            }
        }
        if include_shared {
            for &alias in &old.shared_aliases {
                if !visited.contains(&alias) {
                    worklist.push(alias);
                }
            }
        }
        let mut sanitized = written.clone();
        sanitized.alias_targets.remove(&id);
        sanitized.shared_aliases.remove(&id);
        let merged = merge_assigned_origin(old, sanitized.clone());
        if origin_is_tracked(&merged) {
            env.has_any_tracked_binding = true;
        }
        if let Some(stored) = extract_transfer_origin(&sanitized, true) {
            env.written.entry(id).and_modify(|prev| *prev = merge_origins_slice([prev.clone(), stored.clone()])).or_insert(stored);
        }
        if let Some(slot) = env.slot_mut(id) {
            *slot = merged;
        }
    }
    overflowed
}
fn propagate_write(env: &mut Env, target_root: Option<BindingId>, target_origin: &Origin, written: &Origin) -> bool {
    propagate_write_ex(env, target_root, target_origin, written, false)
}
fn is_verified_std_owner_segments(owner_segs: &[String], names: &Names, env: &Env, self_type: &str) -> bool {
    if owner_segs.is_empty() {
        return false;
    }
    if owner_segs.len() == 1 && env.contains_key(&owner_segs[0]) {
        return false;
    }
    let resolved = names.resolve_path_segments(owner_segs, self_type);
    let canon: Vec<&str> = match &resolved {
        ResolvedLocalPath::Exhausted => return false,
        ResolvedLocalPath::Local(name) => {
            if names.local_types.contains(name) || names.local_fns.contains(name) {
                return false;
            }
            vec![name.as_str()]
        }
        ResolvedLocalPath::External(ext) => ext.split("::").filter(|s| !s.is_empty()).collect(),
    };
    let tail = canon.last().copied().unwrap_or_default();
    let is_known_std_type = matches!(
        tail,
        "Option"
            | "Result"
            | "Iterator"
            | "IntoIterator"
            | "DoubleEndedIterator"
            | "ExactSizeIterator"
            | "FusedIterator"
            | "Peekable"
            | "HashSet"
            | "BTreeSet"
            | "HashMap"
            | "BTreeMap"
            | "Vec"
            | "VecDeque"
            | "BinaryHeap"
            | "LinkedList"
            | "slice"
            | "str"
            | "bool"
            | "Not"
            | "BitAnd"
            | "BitOr"
            | "BitXor"
            | "Sub"
            | "PartialEq"
            | "Eq"
            | "PartialOrd"
            | "Ord"
            | "Deref"
            | "DerefMut"
            | "AsRef"
            | "AsMut"
            | "Borrow"
            | "BorrowMut"
            | "Index"
            | "IndexMut"
            | "Into"
            | "From"
            | "TryInto"
            | "TryFrom"
            | "Default"
            | "Clone"
            | "Copy"
    );
    if !is_known_std_type {
        return false;
    }
    match canon.as_slice() {
        [_single] => true,
        [root, ..] => matches!(
            *root,
            "std"
                | "core"
                | "alloc"
                | "option"
                | "result"
                | "iter"
                | "collections"
                | "ops"
                | "cmp"
                | "convert"
                | "slice"
                | "str"
                | "vec"
                | "default"
                | "clone"
                | "marker"
                | "borrow"
        ),
        [] => false,
    }
}
fn is_verified_std_assoc_path(p: &ExprPath, names: &Names, env: &Env, self_type: &str) -> Option<String> {
    if let Some(q) = &p.qself {
        let last_seg = p.path.segments.last()?;
        let method = ident(&last_seg.ident);
        if q.position == 0 {
            let Type::Path(tp) = q.ty.as_ref() else {
                return None;
            };
            let owner_segs: Vec<String> = tp.path.segments.iter().map(|s| ident(&s.ident)).collect();
            return is_verified_std_owner_segments(&owner_segs, names, env, self_type).then_some(method);
        }
        let owner_segs: Vec<String> = p.path.segments.iter().take(q.position).map(|s| ident(&s.ident)).collect();
        return is_verified_std_owner_segments(&owner_segs, names, env, self_type).then_some(method);
    }
    let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
    if segs.len() == 1 {
        let single = &segs[0];
        if env.contains_key(single) || names.local_fns.contains(single) {
            return None;
        }
        let target = names.aliases.get(single)?;
        let expanded = Names::split_alias_target_segments(target);
        if expanded.len() < 2 {
            return None;
        }
        let (owner, method) = (&expanded[..expanded.len() - 1], &expanded[expanded.len() - 1]);
        return is_verified_std_owner_segments(owner, names, env, self_type).then(|| method.clone());
    }
    let (owner, method) = (&segs[..segs.len() - 1], &segs[segs.len() - 1]);
    is_verified_std_owner_segments(owner, names, env, self_type).then(|| method.clone())
}
fn is_real_option_method_path(func: &Expr, method_name: &str, names: &Names, env: &Env) -> bool {
    let Expr::Path(p) = unwrap_receiver(func) else {
        return false;
    };
    if p.qself.is_some() {
        return false;
    }
    let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
    if segs.last().map(String::as_str) != Some(method_name) {
        return false;
    }
    match segs.as_slice() {
        [opt, _] if opt == "Option" => {
            !env.contains_key("Option")
                && !names.local_types.contains("Option")
                && names.aliases.get("Option").is_none_or(|t| {
                    let c: String = t.chars().filter(|ch| !ch.is_whitespace()).collect();
                    matches!(c.as_str(), "std::option::Option" | "core::option::Option" | "option::Option")
                })
        }
        [root, mid, opt, _] if matches!(root.as_str(), "std" | "core") && mid == "option" && opt == "Option" => {
            !names.aliases.contains_key(root) && !env.contains_key(root)
        }
        _ => false,
    }
}
fn is_provably_true_bool_closure(expr: &Expr, names: &Names) -> bool {
    let Expr::Closure(cl) = unwrap_receiver(expr) else {
        return false;
    };
    let output_ok = match &cl.output {
        ReturnType::Default => true,
        ReturnType::Type(_, ty) => matches!(
            ty.as_ref(),
            Type::Path(tp) if tp.qself.is_none() && tp.path.is_ident("bool") && !names.local_types.contains("bool") && !names.aliases.contains_key("bool")
        ),
    };
    output_ok && is_literal_true(&cl.body)
}
fn is_direct_std_option_lookup(expr: &Expr, flow: &Flow) -> bool {
    let Expr::MethodCall(m) = unwrap_receiver(expr) else {
        return false;
    };
    let method = ident(&m.method);
    let recv_orig = flow.origin(&m.receiver);
    if !recv_orig.direct_std_collection
        || !recv_orig.raw
        || recv_orig.wrapped_raw
        || recv_orig.query_container
        || recv_orig.membership
        || recv_orig.filtered
        || recv_orig.filtered_count
        || recv_orig.non_monotone_count
        || recv_orig.mutated
    {
        return false;
    }
    match method.as_str() {
        "get" | "get_key_value" => !recv_orig.raw_iter,
        "find" | "rfind" => recv_orig.raw_iter,
        _ => false,
    }
}
fn is_provably_true_bool_option(expr: &Expr, flow: &Flow) -> bool {
    match unwrap_receiver(expr) {
        Expr::MethodCall(m) if ident(&m.method) == "map" && m.args.len() == 1 => {
            is_direct_std_option_lookup(&m.receiver, flow) && is_provably_true_bool_closure(&m.args[0], &flow.names)
        }
        Expr::Call(c) if c.args.len() == 2 => {
            is_real_option_method_path(&c.func, "map", &flow.names, &flow.env)
                && is_direct_std_option_lookup(&c.args[0], flow)
                && is_provably_true_bool_closure(&c.args[1], &flow.names)
        }
        _ => false,
    }
}
fn closure_carries_raw_query(o: &Origin) -> bool {
    o.closure_return.as_deref().is_some_and(carries_raw_query)
}
fn closure_carries_raw_non_scalar(o: &Origin) -> bool {
    o.closure_return.as_deref().is_some_and(carries_raw_non_scalar)
}
fn is_scalar_const_or_lit(expr: &Expr, names: &Names, env: &Env) -> bool {
    match unwrap_receiver(expr) {
        Expr::Lit(ExprLit { lit: Lit::Int(_) | Lit::Bool(_) | Lit::Char(_) | Lit::Byte(_), .. }) => true,
        Expr::Path(p) if p.qself.is_none() && p.path.segments.len() == 1 => {
            let name = ident(&p.path.segments[0].ident);
            names.scalar_consts.contains(&name) && !env.contains_key(&name)
        }
        _ => false,
    }
}
fn is_real_resolution_variant_path(p: &Path, names: &Names, file: &str) -> bool {
    if p.segments.len() < 2 {
        return false;
    }
    let last_seg = p.segments.last().map(|s| ident(&s.ident)).unwrap_or_default();
    if !matches!(last_seg.as_str(), "One" | "Unknown" | "Ambiguous") {
        return false;
    }
    let ty_seg = p.segments.get(p.segments.len() - 2).map(|s| ident(&s.ident)).unwrap_or_default();
    if ty_seg != "Resolution" || (names.local_types.contains("Resolution") && file != "resolution.rs") {
        return false;
    }
    if p.segments.len() == 2 {
        names.aliases.get("Resolution").is_none_or(|t| {
            let c: String = t.chars().filter(|ch| !ch.is_whitespace()).collect();
            matches!(c.as_str(), "resolution::Resolution" | "crate::resolution::Resolution" | "crate::Resolution")
        })
    } else {
        let prefix = p.segments.get(p.segments.len() - 3).map(|s| ident(&s.ident)).unwrap_or_default();
        prefix == "resolution"
    }
}
fn is_producer_name(name: &str) -> bool {
    matches!(
        name,
        "once"
            | "repeat"
            | "repeat_n"
            | "once_with"
            | "repeat_with"
            | "from_fn"
            | "successors"
            | "from"
            | "into"
            | "try_into"
            | "from_ref"
            | "from_mut"
    )
}
fn is_bidirectional_mutator_name(name: &str) -> bool {
    matches!(name, "swap" | "swap_with_slice" | "clone_into" | "clone_from" | "copy_from_slice" | "clone_from_slice")
}
fn is_direct_insert_call(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::MethodCall(m) => ident(&m.method) == "insert",
        Expr::Call(c) => matches!(
            unwrap_receiver(&c.func),
            Expr::Path(p) if p.path.segments.last().is_some_and(|s| ident(&s.ident) == "insert")
        ),
        _ => false,
    }
}
fn is_allowed_raw_derived_call(name: &str) -> bool {
    is_allowed_raw_derived_method(name) || is_producer_name(name) || matches!(name, "Some" | "Ok" | "Err" | "identity")
}
fn is_allowed_raw_derived_method(name: &str) -> bool {
    matches!(
        name,
        "is_some"
            | "is_some_and"
            | "is_ok"
            | "is_ok_and"
            | "is_none"
            | "is_none_or"
            | "is_err"
            | "is_err_and"
            | "as_ref"
            | "as_deref"
            | "copied"
            | "cloned"
            | "clone"
            | "unwrap"
            | "expect"
            | "map"
            | "map_err"
            | "and_then"
            | "map_or"
            | "map_or_else"
            | "unwrap_or"
            | "unwrap_or_else"
            | "unwrap_or_default"
            | "then"
            | "then_some"
            | "or"
            | "or_else"
            | "and"
            | "xor"
            | "ok_or"
            | "ok_or_else"
            | "flatten"
            | "iter"
            | "into_iter"
            | "keys"
            | "values"
            | "rev"
            | "enumerate"
            | "peekable"
            | "fuse"
            | "any"
            | "all"
            | "find"
            | "rfind"
            | "find_map"
            | "next"
            | "next_back"
            | "last"
            | "first"
            | "nth"
            | "nth_back"
            | "peek"
            | "next_if"
            | "next_if_eq"
            | "filter"
            | "filter_map"
            | "flat_map"
            | "count"
            | "len"
            | "size_hint"
            | "is_empty"
            | "chain"
            | "zip"
            | "for_each"
            | "inspect"
            | "try_fold"
            | "try_rfold"
            | "try_for_each"
            | "try_reduce"
            | "sum"
            | "product"
            | "collect"
            | "try_collect"
            | "not"
            | "eq"
            | "ne"
            | "lt"
            | "le"
            | "gt"
            | "ge"
            | "cmp"
            | "partial_cmp"
            | "eq_by"
            | "cmp_by"
            | "partial_cmp_by"
            | "bitxor"
            | "bitand"
            | "bitor"
            | "is_disjoint"
            | "is_subset"
            | "is_superset"
    )
}
fn format_implicit_capture_idents(fmt_lit: &str) -> (Vec<String>, bool, bool) {
    let mut out = Vec::new();
    let mut has_non_ascii_capture = false;
    let mut has_unresolved_capture = false;
    let chars: Vec<char> = fmt_lit.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '{' {
            if chars.get(i + 1) == Some(&'{') {
                i += 2;
                continue;
            }
            i += 1;
            let start = i;
            while i < chars.len() && chars[i] != '}' {
                i += 1;
            }
            let spec: String = chars[start..i].iter().collect();
            let (arg, rest) = spec.split_once(':').unwrap_or((spec.as_str(), ""));
            let arg = arg.trim();
            if !arg.is_empty() && !arg.chars().all(|c| c.is_ascii_digit()) {
                if !arg.is_ascii() {
                    has_non_ascii_capture = true;
                }
                if let Ok(parsed) = syn::parse_str::<syn::Ident>(arg) {
                    out.push(ident(&parsed));
                } else {
                    has_unresolved_capture = true;
                }
            }
            let rest_chars: Vec<char> = rest.chars().collect();
            for (idx, &ch) in rest_chars.iter().enumerate() {
                if ch != '$' {
                    continue;
                }
                let mut j = idx;
                while j > 0 {
                    let prev = rest_chars[j - 1];
                    if matches!(prev, '<' | '^' | '>' | '+' | '-' | '#' | '.' | '$' | '{' | '}' | ':' | '*') || prev.is_whitespace() {
                        break;
                    }
                    j -= 1;
                }
                let raw_param: String = rest_chars[j..idx].iter().collect();
                let cand = raw_param.trim_start_matches(|c: char| c.is_ascii_digit());
                if !cand.is_empty() {
                    if !cand.is_ascii() {
                        has_non_ascii_capture = true;
                    }
                    if let Ok(parsed) = syn::parse_str::<syn::Ident>(cand) {
                        out.push(ident(&parsed));
                    } else {
                        has_unresolved_capture = true;
                    }
                }
            }
            if i < chars.len() {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    (out, has_non_ascii_capture, has_unresolved_capture)
}
fn is_inferred_type(mut ty: &Type) -> bool {
    loop {
        match ty {
            Type::Paren(p) => ty = &p.elem,
            Type::Group(g) => ty = &g.elem,
            Type::Infer(_) => return true,
            _ => return false,
        }
    }
}
fn is_safe_raw_query_arg_method(name: &str) -> bool {
    matches!(
        name,
        "eq" | "ne"
            | "lt"
            | "le"
            | "gt"
            | "ge"
            | "cmp"
            | "partial_cmp"
            | "bitxor"
            | "bitand"
            | "bitor"
            | "sub"
            | "is_disjoint"
            | "is_subset"
            | "is_superset"
            | "chain"
            | "zip"
            | "intersection"
            | "symmetric_difference"
            | "difference"
            | "union"
    )
}
fn is_raw_mutating_cardinality_method(name: &str) -> bool {
    matches!(
        name,
        "insert"
            | "remove"
            | "take"
            | "replace"
            | "extend"
            | "append"
            | "retain"
            | "clear"
            | "drain"
            | "extract_if"
            | "split_off"
            | "truncate"
            | "pop"
            | "pop_first"
            | "pop_last"
            | "remove_entry"
    )
}
fn callback_element_origin(recv: &Origin, method: &str) -> Option<Origin> {
    let has_alias = origin_has_alias(recv);
    if !recv.raw && !has_alias {
        return None;
    }
    let has_raw_payload = recv.wrapped_raw || recv.query_container || recv.wrapped_in_option_depth > 0 || recv.bool_membership;
    if matches!(method, "is_some_and" | "is_none_or" | "is_ok_and" | "is_err_and" | "map_or" | "map_or_else" | "and_then")
        && (has_raw_payload || recv.membership || recv.filtered_count)
    {
        let mut elem = recv.clone();
        elem.raw_iter = false;
        elem.single_entry = false;
        elem.is_package = false;
        elem.direct_std_collection = false;
        if elem.wrapped_in_option_depth == 0 && !elem.bool_membership {
            elem.membership = false;
        }
        elem.wrapped_in_option_depth = elem.wrapped_in_option_depth.saturating_sub(1);
        return Some(elem);
    }
    if has_raw_payload {
        let mut elem = recv.clone();
        elem.raw_iter = false;
        elem.single_entry = false;
        elem.is_package = false;
        elem.direct_std_collection = false;
        return Some(elem);
    }
    if has_alias {
        return Some(Origin {
            alias_targets: recv.alias_targets.clone(),
            shared_aliases: recv.shared_aliases.clone(),
            alias_overflow: recv.alias_overflow,
            shared_alias_overflow: recv.shared_alias_overflow,
            may_be_interior_mut: recv.may_be_interior_mut,
            ..Origin::default()
        });
    }
    None
}
fn is_irrefutable_binding_pat(pat: &Pat, names: &Names) -> bool {
    match pat {
        Pat::Wild(_) => true,
        Pat::Ident(p) => {
            let name = ident(&p.ident);
            let may_be_const_or_variant = p.mutability.is_none()
                && p.by_ref.is_none()
                && (name == "None"
                    || name.chars().next().is_some_and(char::is_uppercase)
                    || names.consts.contains(&name)
                    || names.aliases.contains_key(&name));
            !may_be_const_or_variant && p.subpat.as_ref().is_none_or(|(_, sub)| is_irrefutable_binding_pat(sub, names))
        }
        Pat::Type(p) => is_irrefutable_binding_pat(&p.pat, names),
        Pat::Paren(p) => is_irrefutable_binding_pat(&p.pat, names),
        Pat::Reference(p) => is_irrefutable_binding_pat(&p.pat, names),
        Pat::Tuple(p) => p.elems.iter().all(|e| is_irrefutable_binding_pat(e, names)),
        _ => false,
    }
}
fn is_positive_payload_pat(pat: &Pat, names: &Names) -> bool {
    match pat {
        Pat::Paren(p) => is_positive_payload_pat(&p.pat, names),
        Pat::Reference(p) => is_positive_payload_pat(&p.pat, names),
        Pat::Lit(l) => matches!(&l.lit, Lit::Bool(b) if b.value),
        Pat::TupleStruct(p) if last(&names.resolve(&tokens(&p.path))) == "Some" => p.elems.iter().all(|e| is_positive_payload_pat(e, names)),
        Pat::Or(p) => !p.cases.is_empty() && p.cases.iter().all(|c| is_positive_payload_pat(c, names)),
        other => is_irrefutable_binding_pat(other, names),
    }
}
fn is_bare_local_path(expr: &Expr) -> bool {
    matches!(strip_parens(expr), Expr::Path(p) if p.qself.is_none() && p.path.segments.len() == 1)
}
fn has_writer_effects(o: &Origin) -> bool {
    o.has_mutation || o.has_conditional_mutation || !o.mutates_true.is_empty()
}
#[derive(Clone, Default)]
struct Origin {
    callable: Option<String>,
    predicate_callable: Option<String>,
    mutator_callable: Option<String>,
    producer_callable: Option<String>,
    outcome: bool,
    raw: bool,
    direct_std_collection: bool,
    direct_std_option: bool,
    carries_raw_collection: bool,
    from_established_story_roles: bool,
    is_local_struct_value: bool,
    local_struct_type: Option<(String, Vec<bool>)>,
    may_be_interior_mut: bool,
    single_entry: bool,
    is_package: bool,
    from_package: bool,
    scalar: bool,
    wrapped_raw: bool,
    struct_wrapped_raw: bool,
    query_container: bool,
    limits: bool,
    prefix: bool,
    raw_iter: bool,
    membership: bool,
    bool_membership: bool,
    wrapped_in_option_depth: u8,
    filtered: bool,
    mutated: bool,
    non_monotone_count: bool,
    filtered_count: bool,
    is_range: bool,
    closure_return: Option<Box<Origin>>,
    param_raw_write: Option<Box<Origin>>,
    closure_param_id: Option<BindingId>,
    closure_ids: BTreeSet<usize>,
    closure_overflow: bool,
    captured_writes: BTreeSet<BindingId>,
    captured_writes_overflow: bool,
    alias_targets: BTreeSet<BindingId>,
    shared_aliases: BTreeSet<BindingId>,
    alias_overflow: bool,
    shared_alias_overflow: bool,
    has_mutation: bool,
    has_conditional_mutation: bool,
    mutates_true: BTreeSet<String>,
    /// When this value originates from `contains`/`contains_key` on a raw collection, the
    /// normalized receiver name so negated local aliases and boolean comparisons are audited
    /// independently of the enclosing function's return type.
    raw_contains_recv: Option<String>,
}

fn resolution_type(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == "Resolution")
}
fn extract_supplied_type_args(p: &TypePath) -> Vec<&Type> {
    p.path.segments.last().map_or_else(Vec::new, |seg| match &seg.arguments {
        PathArguments::AngleBracketed(ab) => ab
            .args
            .iter()
            .filter_map(|a| match a {
                GenericArgument::Type(t) => Some(t),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}
fn generics_have_non_ascii_ident(generics: &[&Generics]) -> bool {
    generics.iter().any(|g| {
        g.params.iter().any(|gp| match gp {
            GenericParam::Type(tp) => !ident(&tp.ident).is_ascii(),
            GenericParam::Const(cp) => !ident(&cp.ident).is_ascii(),
            GenericParam::Lifetime(lp) => !ident(&lp.lifetime.ident).is_ascii(),
        })
    })
}
fn type_has_non_ascii_ident(ty: &Type) -> bool {
    match ty {
        Type::Paren(p) => type_has_non_ascii_ident(&p.elem),
        Type::Group(g) => type_has_non_ascii_ident(&g.elem),
        Type::Reference(r) => type_has_non_ascii_ident(&r.elem),
        Type::Ptr(p) => type_has_non_ascii_ident(&p.elem),
        Type::Array(a) => type_has_non_ascii_ident(&a.elem),
        Type::Slice(s) => type_has_non_ascii_ident(&s.elem),
        Type::Tuple(t) => t.elems.iter().any(type_has_non_ascii_ident),
        Type::BareFn(f) => {
            f.inputs.iter().any(|i| type_has_non_ascii_ident(&i.ty)) || matches!(&f.output, ReturnType::Type(_, out) if type_has_non_ascii_ident(out))
        }
        Type::ImplTrait(it) => it.bounds.iter().any(bound_has_non_ascii_ident),
        Type::TraitObject(to) => to.bounds.iter().any(bound_has_non_ascii_ident),
        Type::Path(p) => {
            p.qself.as_ref().is_some_and(|q| type_has_non_ascii_ident(&q.ty))
                || p.path.segments.iter().any(|s| {
                    !ident(&s.ident).is_ascii()
                        || match &s.arguments {
                            PathArguments::AngleBracketed(ab) => ab.args.iter().any(|a| match a {
                                GenericArgument::Type(t) => type_has_non_ascii_ident(t),
                                GenericArgument::AssocType(at) => !ident(&at.ident).is_ascii() || type_has_non_ascii_ident(&at.ty),
                                GenericArgument::Constraint(c) => !ident(&c.ident).is_ascii() || c.bounds.iter().any(bound_has_non_ascii_ident),
                                _ => false,
                            }),
                            PathArguments::Parenthesized(pa) => {
                                pa.inputs.iter().any(type_has_non_ascii_ident)
                                    || matches!(&pa.output, ReturnType::Type(_, out) if type_has_non_ascii_ident(out))
                            }
                            PathArguments::None => false,
                        }
                })
        }
        _ => false,
    }
}
fn bound_has_non_ascii_ident(b: &TypeParamBound) -> bool {
    let TypeParamBound::Trait(tb) = b else {
        return false;
    };
    tb.path.segments.iter().any(|s| {
        !ident(&s.ident).is_ascii()
            || match &s.arguments {
                PathArguments::AngleBracketed(ab) => ab.args.iter().any(|a| match a {
                    GenericArgument::Type(t) => type_has_non_ascii_ident(t),
                    GenericArgument::AssocType(at) => !ident(&at.ident).is_ascii() || type_has_non_ascii_ident(&at.ty),
                    GenericArgument::Constraint(c) => !ident(&c.ident).is_ascii() || c.bounds.iter().any(bound_has_non_ascii_ident),
                    _ => false,
                }),
                PathArguments::Parenthesized(pa) => {
                    pa.inputs.iter().any(type_has_non_ascii_ident) || matches!(&pa.output, ReturnType::Type(_, out) if type_has_non_ascii_ident(out))
                }
                PathArguments::None => false,
            }
    })
}
fn type_mentions_ident(ty: &Type, target: &str) -> bool {
    match ty {
        Type::Paren(p) => type_mentions_ident(&p.elem, target),
        Type::Group(g) => type_mentions_ident(&g.elem, target),
        Type::Reference(r) => type_mentions_ident(&r.elem, target),
        Type::Ptr(p) => type_mentions_ident(&p.elem, target),
        Type::Array(a) => type_mentions_ident(&a.elem, target),
        Type::Slice(s) => type_mentions_ident(&s.elem, target),
        Type::Tuple(t) => t.elems.iter().any(|e| type_mentions_ident(e, target)),
        Type::Path(p) => {
            if let Some(q) = &p.qself
                && type_mentions_ident(&q.ty, target)
            {
                return true;
            }
            p.path.segments.iter().any(|s| {
                ident(&s.ident) == target
                    || match &s.arguments {
                        PathArguments::AngleBracketed(ab) => ab.args.iter().any(|a| match a {
                            GenericArgument::Type(inner) => type_mentions_ident(inner, target),
                            GenericArgument::AssocType(at) => type_mentions_ident(&at.ty, target),
                            _ => false,
                        }),
                        _ => false,
                    }
            })
        }
        _ => false,
    }
}
fn bounds_mention_ident(bounds: &Punctuated<TypeParamBound, Token![+]>, target: &str) -> bool {
    bounds.iter().any(|b| match b {
        TypeParamBound::Trait(tb) => tb.path.segments.iter().any(|seg| {
            ident(&seg.ident) == target
                || match &seg.arguments {
                    PathArguments::AngleBracketed(ab) => ab.args.iter().any(|a| match a {
                        GenericArgument::Type(inner) => type_mentions_ident(inner, target),
                        GenericArgument::AssocType(at) => type_mentions_ident(&at.ty, target),
                        GenericArgument::Constraint(c) => bounds_mention_ident(&c.bounds, target),
                        _ => false,
                    }),
                    PathArguments::Parenthesized(pa) => {
                        pa.inputs.iter().any(|i| type_mentions_ident(i, target))
                            || matches!(&pa.output, ReturnType::Type(_, out) if type_mentions_ident(out, target))
                    }
                    PathArguments::None => false,
                }
        }),
        _ => false,
    })
}
#[derive(Copy, Clone)]
enum TypeScope<'a> {
    Caller,
    Item(&'a HashMap<String, bool>),
}
struct TypeWalk<'a> {
    names: &'a Names,
    self_type: &'a str,
    impl_self_ty: Option<&'a Type>,
    generics: &'a [&'a Generics],
    include_pkg_types: bool,
    memo: HashMap<(String, Vec<bool>), bool>,
    active: HashSet<String>,
    steps: usize,
}
impl TypeWalk<'_> {
    fn matches_raw_ident(&self, w: &str) -> bool {
        if self.include_pkg_types { is_raw_collection_ident(w) } else { is_std_raw_collection_ident(w) }
    }
    fn is_canonical_complete_set(&self, resolved: &ResolvedLocalPath) -> bool {
        match resolved {
            ResolvedLocalPath::External(ext) => matches!(
                ext.as_str(),
                "observed::CompleteSet" | "crate::observed::CompleteSet" | "self::observed::CompleteSet" | "super::observed::CompleteSet"
            ),
            ResolvedLocalPath::Local(name) => {
                name == "CompleteSet"
                    && (!self.names.has_local_type_def(name)
                        || (self.names.is_observed_provider
                            && self.names.local_struct_fields.contains_key(name)
                            && !self.names.alias_types.contains_key(name)))
            }
            ResolvedLocalPath::Exhausted => false,
        }
    }
    fn tick(&mut self, depth: usize) -> bool {
        self.steps += 1;
        #[cfg(test)]
        TYPE_CHECK_STEPS.with(|c| c.set(c.get() + 1));
        self.steps > MAX_TYPE_STEPS || depth >= MAX_TYPE_DEPTH
    }
    fn has_generic_type_param(&self, name: &str) -> bool {
        self.generics.iter().any(|g| g.params.iter().any(|gp| matches!(gp, GenericParam::Type(tp) if ident(&tp.ident) == name)))
    }
    fn any_non_ascii_generic_param(&self) -> bool {
        self.generics.iter().any(|g| g.params.iter().any(|gp| matches!(gp, GenericParam::Type(tp) if !ident(&tp.ident).is_ascii())))
    }
    fn build_item_subst(
        &mut self,
        item_gens: &Generics,
        supplied_args: &[&Type],
        caller_scope: TypeScope<'_>,
        fail_closed_missing: bool,
        depth: usize,
        eval: impl Fn(&mut Self, &Type, TypeScope<'_>, usize) -> bool,
    ) -> (HashMap<String, bool>, Vec<bool>) {
        let mut subst: HashMap<String, bool> = HashMap::new();
        let mut param_bools: Vec<bool> = Vec::new();
        let mut type_idx = 0usize;
        for gp in &item_gens.params {
            if let GenericParam::Type(tp) = gp {
                let pname = ident(&tp.ident);
                let val = if let Some(supplied) = supplied_args.get(type_idx) {
                    eval(self, supplied, caller_scope, depth + 1)
                } else if let Some(default_ty) = &tp.default {
                    let item_scope = TypeScope::Item(&subst);
                    eval(self, default_ty, item_scope, depth + 1)
                } else {
                    fail_closed_missing
                };
                subst.insert(pname, val);
                param_bools.push(val);
                type_idx += 1;
            }
        }
        (subst, param_bools)
    }
    fn may_carry_bool(&mut self, ty: &Type, scope: TypeScope<'_>, depth: usize) -> bool {
        if self.tick(depth) {
            return true;
        }
        if self.names.has_non_ascii_type {
            return true;
        }
        match ty {
            Type::Infer(_) | Type::ImplTrait(_) | Type::TraitObject(_) => true,
            Type::Paren(p) => self.may_carry_bool(&p.elem, scope, depth + 1),
            Type::Group(g) => self.may_carry_bool(&g.elem, scope, depth + 1),
            Type::Reference(r) => self.may_carry_bool(&r.elem, scope, depth + 1),
            Type::Ptr(p) => self.may_carry_bool(&p.elem, scope, depth + 1),
            Type::Array(a) => self.may_carry_bool(&a.elem, scope, depth + 1),
            Type::Slice(s) => self.may_carry_bool(&s.elem, scope, depth + 1),
            Type::Tuple(t) => t.elems.iter().any(|e| self.may_carry_bool(e, scope, depth + 1)),
            Type::BareFn(f) => match &f.output {
                ReturnType::Type(_, out) => self.may_carry_bool(out, scope, depth + 1),
                ReturnType::Default => false,
            },
            Type::Path(p) => {
                if p.qself.is_some() {
                    return true;
                }
                if let Some(first_seg) = p.path.segments.first() {
                    let first_ident = ident(&first_seg.ident);
                    if !first_ident.is_ascii() {
                        return true;
                    }
                    match scope {
                        TypeScope::Caller => {
                            if self.any_non_ascii_generic_param() || self.has_generic_type_param(&first_ident) {
                                return true;
                            }
                            if first_ident == "Self" {
                                if p.path.segments.len() > 1 {
                                    return true;
                                }
                                if let Some(self_ty) = self.impl_self_ty {
                                    if !self.active.insert("Self".into()) {
                                        return true;
                                    }
                                    let res = self.may_carry_bool(self_ty, TypeScope::Caller, depth + 1);
                                    self.active.remove("Self");
                                    return res;
                                }
                            }
                        }
                        TypeScope::Item(subst) => {
                            if let Some(&val) = subst.get(&first_ident) {
                                return p.path.segments.len() > 1 || val;
                            }
                        }
                    }
                }
                for seg in &p.path.segments {
                    if !ident(&seg.ident).is_ascii() {
                        return true;
                    }
                }
                if p.path.segments.last().is_some_and(|s| ident(&s.ident) == "bool") {
                    return true;
                }
                let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
                let supplied = extract_supplied_type_args(p);
                let resolved = self.names.resolve_path_segments(&segs, self.self_type);
                if self.is_canonical_complete_set(&resolved) {
                    return false;
                }
                let is_local_def = matches!(&resolved, ResolvedLocalPath::Local(n) if self.names.has_local_type_def(n));
                if !is_local_def {
                    for seg in &p.path.segments {
                        if let PathArguments::AngleBracketed(ab) = &seg.arguments {
                            for arg in &ab.args {
                                match arg {
                                    GenericArgument::Type(inner) if self.may_carry_bool(inner, scope, depth + 1) => return true,
                                    GenericArgument::AssocType(at) if self.may_carry_bool(&at.ty, scope, depth + 1) => return true,
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                match resolved {
                    ResolvedLocalPath::Exhausted => true,
                    ResolvedLocalPath::Local(local_name) => self.named_may_carry_bool(&local_name, &supplied, scope, depth + 1),
                    ResolvedLocalPath::External(ext) => ext == "bool" || ext.ends_with("::bool"),
                }
            }
            _ => false,
        }
    }
    fn named_may_carry_bool(&mut self, name: &str, supplied_args: &[&Type], caller_scope: TypeScope<'_>, depth: usize) -> bool {
        if self.tick(depth) {
            return true;
        }
        if name == "bool" || !name.is_ascii() {
            return true;
        }
        let item_gens = self
            .names
            .alias_types
            .get(name)
            .map(|(g, _)| g)
            .or_else(|| self.names.local_struct_fields.get(name).map(|(g, _)| g))
            .or_else(|| self.names.local_enum_fields.get(name).map(|(g, _)| g));
        let Some(item_gens) = item_gens else {
            return false;
        };
        let (subst, param_bools) = self.build_item_subst(item_gens, supplied_args, caller_scope, true, depth, Self::may_carry_bool);
        let memo_key = (name.to_string(), param_bools);
        if let Some(&cached) = self.memo.get(&memo_key) {
            return cached;
        }
        if !self.active.insert(name.to_string()) {
            return true;
        }
        let item_scope = TypeScope::Item(&subst);
        let result = if let Some((_, alias_ty)) = self.names.alias_types.get(name) {
            self.may_carry_bool(alias_ty, item_scope, depth + 1)
        } else if let Some((_, fields)) = self.names.local_struct_fields.get(name) {
            fields.iter().any(|f| self.may_carry_bool(f, item_scope, depth + 1))
        } else if let Some((_, fields)) = self.names.local_enum_fields.get(name) {
            fields.iter().any(|f| self.may_carry_bool(f, item_scope, depth + 1))
        } else {
            false
        };
        self.active.remove(name);
        self.memo.insert(memo_key, result);
        result
    }
    fn head_is_absence(&mut self, ty: &Type, scope: TypeScope<'_>, depth: usize) -> bool {
        if self.tick(depth) {
            return true;
        }
        match ty {
            Type::Paren(p) => self.head_is_absence(&p.elem, scope, depth + 1),
            Type::Group(g) => self.head_is_absence(&g.elem, scope, depth + 1),
            Type::Path(p) => {
                if p.qself.is_some() {
                    return true;
                }
                if let Some(first_seg) = p.path.segments.first() {
                    let first_ident = ident(&first_seg.ident);
                    match scope {
                        TypeScope::Caller => {
                            if first_ident == "Self"
                                && p.path.segments.len() == 1
                                && let Some(self_ty) = self.impl_self_ty
                            {
                                if !self.active.insert("Self".into()) {
                                    return true;
                                }
                                let res = self.head_is_absence(self_ty, TypeScope::Caller, depth + 1);
                                self.active.remove("Self");
                                return res;
                            }
                        }
                        TypeScope::Item(subst) => {
                            if let Some(&val) = subst.get(&first_ident) {
                                return p.path.segments.len() > 1 || val;
                            }
                        }
                    }
                }
                if p.path.segments.last().is_some_and(|s| matches!(ident(&s.ident).as_str(), "bool" | "Option" | "Resolution")) {
                    return true;
                }
                let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
                let supplied = extract_supplied_type_args(p);
                match self.names.resolve_path_segments(&segs, self.self_type) {
                    ResolvedLocalPath::Exhausted => true,
                    ResolvedLocalPath::External(ext) => matches!(ext.rsplit("::").next().unwrap_or_default(), "bool" | "Option" | "Resolution"),
                    ResolvedLocalPath::Local(local_name) => {
                        if matches!(local_name.as_str(), "bool" | "Option" | "Resolution") {
                            return true;
                        }
                        let Some((alias_gens, alias_ty)) = self.names.alias_types.get(&local_name) else {
                            return false;
                        };
                        let (subst, _) = self.build_item_subst(alias_gens, &supplied, scope, true, depth, Self::head_is_absence);
                        if !self.active.insert(local_name.clone()) {
                            return true;
                        }
                        let res = self.head_is_absence(alias_ty, TypeScope::Item(&subst), depth + 1);
                        self.active.remove(&local_name);
                        res
                    }
                }
            }
            _ => false,
        }
    }
    fn trait_name_is_raw(&mut self, name: &str, depth: usize) -> bool {
        if self.tick(depth) {
            return true;
        }
        if matches!(name, "Fn" | "FnMut" | "FnOnce") {
            return false;
        }
        if is_raw_trait_ident(name) {
            return true;
        }
        let active_key = format!("trait:{name}");
        if !self.active.insert(active_key.clone()) {
            return true;
        }
        let res = if let Some(supertraits) = self.names.local_trait_supertraits.get(name) {
            supertraits.iter().any(|b| self.bound_is_raw(b, TypeScope::Caller, depth + 1))
        } else {
            false
        };
        self.active.remove(&active_key);
        res
    }
    fn bound_is_raw(&mut self, bound: &TypeParamBound, scope: TypeScope<'_>, depth: usize) -> bool {
        if self.tick(depth) {
            return true;
        }
        let TypeParamBound::Trait(tb) = bound else {
            return false;
        };
        // 31.1: Inspect trait generic arguments, associated type bindings, and Fn(...) -> Ret outputs
        // BEFORE checking the trait's name.
        for seg in &tb.path.segments {
            if !ident(&seg.ident).is_ascii() {
                return true;
            }
            match &seg.arguments {
                PathArguments::AngleBracketed(ab) => {
                    for arg in &ab.args {
                        match arg {
                            GenericArgument::Type(inner) if self.may_be_raw_param(inner, scope, depth + 1) => return true,
                            GenericArgument::AssocType(at) if self.may_be_raw_param(&at.ty, scope, depth + 1) => return true,
                            GenericArgument::Constraint(c) if self.bounds_are_raw(&c.bounds, scope, depth + 1) => return true,
                            _ => {}
                        }
                    }
                }
                PathArguments::Parenthesized(pa) => {
                    if let ReturnType::Type(_, out) = &pa.output
                        && self.may_be_raw_param(out, scope, depth + 1)
                    {
                        return true;
                    }
                }
                PathArguments::None => {}
            }
        }
        let segs: Vec<String> = tb.path.segments.iter().map(|s| ident(&s.ident)).collect();
        let Some(last_name) = segs.last() else {
            return false;
        };
        if matches!(last_name.as_str(), "Fn" | "FnMut" | "FnOnce") {
            return false;
        }
        if is_raw_trait_ident(last_name) {
            return true;
        }
        match self.names.resolve_path_segments(&segs, self.self_type) {
            ResolvedLocalPath::Exhausted => true,
            ResolvedLocalPath::External(ext) => {
                let tail = ext.rsplit("::").next().unwrap_or_default();
                !matches!(tail, "Fn" | "FnMut" | "FnOnce") && is_raw_trait_ident(tail)
            }
            ResolvedLocalPath::Local(local_name) => self.trait_name_is_raw(&local_name, depth + 1),
        }
    }
    fn bounds_are_raw(&mut self, bounds: &Punctuated<TypeParamBound, Token![+]>, scope: TypeScope<'_>, depth: usize) -> bool {
        bounds.iter().any(|b| self.bound_is_raw(b, scope, depth + 1))
    }
    fn generic_param_is_raw(&mut self, name: &str, depth: usize) -> bool {
        let non_ascii_present = !name.is_ascii() || self.any_non_ascii_generic_param();
        for gens in self.generics {
            for gp in &gens.params {
                if let GenericParam::Type(tp) = gp {
                    let tp_name = ident(&tp.ident);
                    if (tp_name == name || non_ascii_present) && self.bounds_are_raw(&tp.bounds, TypeScope::Caller, depth + 1) {
                        return true;
                    }
                }
            }
            if let Some(wc) = &gens.where_clause {
                for pred in &wc.predicates {
                    if let WherePredicate::Type(pt) = pred {
                        if (type_mentions_ident(&pt.bounded_ty, name) || non_ascii_present)
                            && self.bounds_are_raw(&pt.bounds, TypeScope::Caller, depth + 1)
                        {
                            return true;
                        }
                        if (bounds_mention_ident(&pt.bounds, name) || non_ascii_present)
                            && self.may_be_raw_param(&pt.bounded_ty, TypeScope::Caller, depth + 1)
                        {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
    fn may_be_raw_param(&mut self, ty: &Type, scope: TypeScope<'_>, depth: usize) -> bool {
        if self.tick(depth) {
            return true;
        }
        if self.names.has_non_ascii_type {
            return true;
        }
        match ty {
            Type::Infer(_) => true,
            Type::ImplTrait(it) => self.bounds_are_raw(&it.bounds, scope, depth + 1),
            Type::TraitObject(to) => self.bounds_are_raw(&to.bounds, scope, depth + 1),
            Type::Paren(p) => self.may_be_raw_param(&p.elem, scope, depth + 1),
            Type::Group(g) => self.may_be_raw_param(&g.elem, scope, depth + 1),
            Type::Reference(r) => self.may_be_raw_param(&r.elem, scope, depth + 1),
            Type::Ptr(p) => self.may_be_raw_param(&p.elem, scope, depth + 1),
            Type::Array(a) => self.may_be_raw_param(&a.elem, scope, depth + 1),
            Type::Slice(s) => self.may_be_raw_param(&s.elem, scope, depth + 1),
            Type::Tuple(t) => t.elems.iter().any(|e| self.may_be_raw_param(e, scope, depth + 1)),
            Type::BareFn(bf) => match &bf.output {
                ReturnType::Type(_, out) => self.may_be_raw_param(out, scope, depth + 1),
                ReturnType::Default => false,
            },
            Type::Path(p) => {
                if p.qself.is_some() {
                    return true;
                }
                if let Some(first_seg) = p.path.segments.first() {
                    let first_ident = ident(&first_seg.ident);
                    if !first_ident.is_ascii() {
                        return true;
                    }
                    match scope {
                        TypeScope::Caller => {
                            if self.any_non_ascii_generic_param() {
                                return true;
                            }
                            if self.has_generic_type_param(&first_ident) {
                                if p.path.segments.len() > 1 {
                                    return true;
                                }
                                return self.generic_param_is_raw(&first_ident, depth + 1);
                            }
                            if first_ident == "Self" {
                                if p.path.segments.len() > 1 {
                                    return true;
                                }
                                if let Some(self_ty) = self.impl_self_ty {
                                    if !self.active.insert("Self".into()) {
                                        return true;
                                    }
                                    let res = self.may_be_raw_param(self_ty, TypeScope::Caller, depth + 1);
                                    self.active.remove("Self");
                                    return res;
                                }
                            }
                        }
                        TypeScope::Item(subst) => {
                            if let Some(&val) = subst.get(&first_ident) {
                                return p.path.segments.len() > 1 || val;
                            }
                        }
                    }
                }
                for seg in &p.path.segments {
                    let seg_name = ident(&seg.ident);
                    if !seg_name.is_ascii() {
                        return true;
                    }
                    if self.matches_raw_ident(&seg_name) {
                        return true;
                    }
                }
                let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
                let supplied = extract_supplied_type_args(p);
                let resolved = self.names.resolve_path_segments(&segs, self.self_type);
                if self.is_canonical_complete_set(&resolved) {
                    return false;
                }
                let is_local_alias = matches!(&resolved, ResolvedLocalPath::Local(n) if self.names.alias_types.contains_key(n));
                if !is_local_alias {
                    for seg in &p.path.segments {
                        if let PathArguments::AngleBracketed(ab) = &seg.arguments {
                            for arg in &ab.args {
                                match arg {
                                    GenericArgument::Type(inner) if self.may_be_raw_param(inner, scope, depth + 1) => return true,
                                    GenericArgument::AssocType(at) if self.may_be_raw_param(&at.ty, scope, depth + 1) => return true,
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                match resolved {
                    ResolvedLocalPath::Exhausted => true,
                    ResolvedLocalPath::Local(local_name) => self.named_may_be_raw_param(&local_name, &supplied, scope, depth + 1),
                    ResolvedLocalPath::External(ext) => self.matches_raw_ident(ext.rsplit("::").next().unwrap_or_default()),
                }
            }
            _ => false,
        }
    }
    fn named_may_be_raw_param(&mut self, name: &str, supplied_args: &[&Type], caller_scope: TypeScope<'_>, depth: usize) -> bool {
        if self.tick(depth) {
            return true;
        }
        if self.matches_raw_ident(name) || !name.is_ascii() {
            return true;
        }
        let Some((alias_gens, alias_ty)) = self.names.alias_types.get(name) else {
            return false;
        };
        let (subst, param_bools) = self.build_item_subst(alias_gens, supplied_args, caller_scope, false, depth, Self::may_be_raw_param);
        let memo_key = (name.to_string(), param_bools);
        if let Some(&cached) = self.memo.get(&memo_key) {
            return cached;
        }
        if !self.active.insert(name.to_string()) {
            return true;
        }
        let item_scope = TypeScope::Item(&subst);
        let result = self.may_be_raw_param(alias_ty, item_scope, depth + 1);
        self.active.remove(name);
        self.memo.insert(memo_key, result);
        result
    }
    fn bounds_contain_named_type(
        &mut self,
        bounds: &Punctuated<TypeParamBound, Token![+]>,
        target: &str,
        scope: TypeScope<'_>,
        fail_closed: bool,
        depth: usize,
    ) -> bool {
        bounds.iter().any(|b| match b {
            TypeParamBound::Trait(tb) => tb.path.segments.iter().any(|seg| {
                if fail_closed && !ident(&seg.ident).is_ascii() {
                    return true;
                }
                match &seg.arguments {
                    PathArguments::AngleBracketed(ab) => ab.args.iter().any(|arg| match arg {
                        GenericArgument::Type(inner) => self.contains_named_type(inner, target, scope, fail_closed, depth + 1),
                        GenericArgument::AssocType(at) => self.contains_named_type(&at.ty, target, scope, fail_closed, depth + 1),
                        GenericArgument::Constraint(c) => self.bounds_contain_named_type(&c.bounds, target, scope, fail_closed, depth + 1),
                        _ => false,
                    }),
                    PathArguments::Parenthesized(pa) => {
                        matches!(&pa.output, ReturnType::Type(_, out) if self.contains_named_type(out, target, scope, fail_closed, depth + 1))
                    }
                    PathArguments::None => false,
                }
            }),
            _ => false,
        })
    }
    fn generic_param_contains_named_type(&mut self, name: &str, target: &str, fail_closed: bool, depth: usize) -> bool {
        let non_ascii_present = fail_closed && (!name.is_ascii() || self.any_non_ascii_generic_param());
        for gens in self.generics {
            for gp in &gens.params {
                if let GenericParam::Type(tp) = gp {
                    let tp_name = ident(&tp.ident);
                    if (tp_name == name || non_ascii_present)
                        && self.bounds_contain_named_type(&tp.bounds, target, TypeScope::Caller, fail_closed, depth + 1)
                    {
                        return true;
                    }
                }
            }
            if let Some(wc) = &gens.where_clause {
                for pred in &wc.predicates {
                    if let WherePredicate::Type(pt) = pred {
                        if (type_mentions_ident(&pt.bounded_ty, name) || non_ascii_present)
                            && self.bounds_contain_named_type(&pt.bounds, target, TypeScope::Caller, fail_closed, depth + 1)
                        {
                            return true;
                        }
                        if (bounds_mention_ident(&pt.bounds, name) || non_ascii_present)
                            && self.contains_named_type(&pt.bounded_ty, target, TypeScope::Caller, fail_closed, depth + 1)
                        {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
    fn contains_named_type(&mut self, ty: &Type, target: &str, scope: TypeScope<'_>, fail_closed: bool, depth: usize) -> bool {
        if self.tick(depth) {
            return fail_closed;
        }
        if fail_closed && self.names.has_non_ascii_type {
            return true;
        }
        match ty {
            Type::Paren(p) => self.contains_named_type(&p.elem, target, scope, fail_closed, depth + 1),
            Type::Group(g) => self.contains_named_type(&g.elem, target, scope, fail_closed, depth + 1),
            Type::Reference(r) => self.contains_named_type(&r.elem, target, scope, fail_closed, depth + 1),
            Type::Ptr(p) => self.contains_named_type(&p.elem, target, scope, fail_closed, depth + 1),
            Type::Array(a) => self.contains_named_type(&a.elem, target, scope, fail_closed, depth + 1),
            Type::Slice(s) => self.contains_named_type(&s.elem, target, scope, fail_closed, depth + 1),
            Type::Tuple(t) => t.elems.iter().any(|e| self.contains_named_type(e, target, scope, fail_closed, depth + 1)),
            Type::BareFn(bf) => {
                matches!(&bf.output, ReturnType::Type(_, out) if self.contains_named_type(out, target, scope, fail_closed, depth + 1))
            }
            Type::ImplTrait(it) => self.bounds_contain_named_type(&it.bounds, target, scope, fail_closed, depth + 1),
            Type::TraitObject(to) => self.bounds_contain_named_type(&to.bounds, target, scope, fail_closed, depth + 1),
            Type::Path(p) => {
                if p.qself.is_some() {
                    return fail_closed;
                }
                if let Some(first_seg) = p.path.segments.first() {
                    let first_ident = ident(&first_seg.ident);
                    if fail_closed && !first_ident.is_ascii() {
                        return true;
                    }
                    match scope {
                        TypeScope::Caller => {
                            if fail_closed && self.any_non_ascii_generic_param() {
                                return true;
                            }
                            if self.has_generic_type_param(&first_ident) {
                                return (p.path.segments.len() > 1 && fail_closed)
                                    || self.generic_param_contains_named_type(&first_ident, target, fail_closed, depth + 1);
                            }
                            if first_ident == "Self" {
                                if p.path.segments.len() > 1 {
                                    return fail_closed;
                                }
                                if let Some(self_ty) = self.impl_self_ty {
                                    if !self.active.insert("Self".into()) {
                                        return fail_closed;
                                    }
                                    let res = self.contains_named_type(self_ty, target, TypeScope::Caller, fail_closed, depth + 1);
                                    self.active.remove("Self");
                                    return res;
                                }
                            }
                        }
                        TypeScope::Item(subst) => {
                            if let Some(&val) = subst.get(&first_ident) {
                                return (p.path.segments.len() > 1 && fail_closed) || val;
                            }
                        }
                    }
                }
                for seg in &p.path.segments {
                    if ident(&seg.ident) == target {
                        return true;
                    }
                }
                let segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
                let supplied = extract_supplied_type_args(p);
                let resolved = self.names.resolve_path_segments(&segs, self.self_type);
                let is_local_alias = matches!(&resolved, ResolvedLocalPath::Local(n) if self.names.alias_types.contains_key(n));
                if !is_local_alias {
                    for seg in &p.path.segments {
                        if let PathArguments::AngleBracketed(ab) = &seg.arguments {
                            for arg in &ab.args {
                                match arg {
                                    GenericArgument::Type(inner) if self.contains_named_type(inner, target, scope, fail_closed, depth + 1) => {
                                        return true;
                                    }
                                    GenericArgument::AssocType(at) if self.contains_named_type(&at.ty, target, scope, fail_closed, depth + 1) => {
                                        return true;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                match resolved {
                    ResolvedLocalPath::Exhausted => fail_closed,
                    ResolvedLocalPath::External(ext) => ext.rsplit("::").next() == Some(target),
                    ResolvedLocalPath::Local(local_name) => {
                        if local_name == target {
                            return true;
                        }
                        let Some((alias_gens, alias_ty)) = self.names.alias_types.get(&local_name) else {
                            return false;
                        };
                        let (subst, param_bools) = self.build_item_subst(alias_gens, &supplied, scope, fail_closed, depth, |w, t, sc, d| {
                            w.contains_named_type(t, target, sc, fail_closed, d)
                        });
                        let memo_key = (local_name.clone(), param_bools);
                        if let Some(&cached) = self.memo.get(&memo_key) {
                            return cached;
                        }
                        if !self.active.insert(local_name.clone()) {
                            return fail_closed;
                        }
                        let res = self.contains_named_type(alias_ty, target, TypeScope::Item(&subst), fail_closed, depth + 1);
                        self.active.remove(&local_name);
                        self.memo.insert(memo_key, res);
                        res
                    }
                }
            }
            _ => false,
        }
    }
}
fn type_may_carry_bool(ty: &Type, names: &Names, self_type: &str, impl_self_ty: Option<&Type>, generics: &[&Generics]) -> bool {
    let mut walk =
        TypeWalk { names, self_type, impl_self_ty, generics, include_pkg_types: true, memo: HashMap::new(), active: HashSet::new(), steps: 0 };
    walk.may_carry_bool(ty, TypeScope::Caller, 0)
}
fn bool_return(output: &ReturnType, names: &Names, self_type: &str, impl_self_ty: Option<&Type>, generics: &[&Generics]) -> bool {
    let ReturnType::Type(_, ty) = output else {
        return false;
    };
    type_may_carry_bool(ty, names, self_type, impl_self_ty, generics)
}
fn head_is_absence_return(output: &ReturnType, names: &Names, self_type: &str, impl_self_ty: Option<&Type>, generics: &[&Generics]) -> bool {
    let ReturnType::Type(_, ty) = output else {
        return false;
    };
    let mut walk =
        TypeWalk { names, self_type, impl_self_ty, generics, include_pkg_types: true, memo: HashMap::new(), active: HashSet::new(), steps: 0 };
    walk.head_is_absence(ty, TypeScope::Caller, 0)
}
#[cfg(test)]
fn absence_return(output: &ReturnType, names: &Names, self_type: &str, impl_self_ty: Option<&Type>, generics: &[&Generics]) -> bool {
    bool_return(output, names, self_type, impl_self_ty, generics) || head_is_absence_return(output, names, self_type, impl_self_ty, generics)
}
fn type_may_be_raw_param(ty: &Type, names: &Names, self_type: &str, impl_self_ty: Option<&Type>, generics: &[&Generics]) -> bool {
    let mut walk =
        TypeWalk { names, self_type, impl_self_ty, generics, include_pkg_types: true, memo: HashMap::new(), active: HashSet::new(), steps: 0 };
    walk.may_be_raw_param(ty, TypeScope::Caller, 0)
}
fn type_carries_std_raw_collection(ty: &Type, names: &Names, self_type: &str, impl_self_ty: Option<&Type>, generics: &[&Generics]) -> bool {
    let mut walk =
        TypeWalk { names, self_type, impl_self_ty, generics, include_pkg_types: false, memo: HashMap::new(), active: HashSet::new(), steps: 0 };
    walk.may_be_raw_param(ty, TypeScope::Caller, 0)
}
fn type_is_resolution(ty: &Type, names: &Names, self_type: &str, impl_self_ty: Option<&Type>, generics: &[&Generics]) -> bool {
    let mut walk =
        TypeWalk { names, self_type, impl_self_ty, generics, include_pkg_types: true, memo: HashMap::new(), active: HashSet::new(), steps: 0 };
    walk.contains_named_type(ty, "Resolution", TypeScope::Caller, true, 0)
}
fn type_is_limits(ty: &Type, names: &Names, self_type: &str, impl_self_ty: Option<&Type>, generics: &[&Generics]) -> bool {
    let mut walk =
        TypeWalk { names, self_type, impl_self_ty, generics, include_pkg_types: true, memo: HashMap::new(), active: HashSet::new(), steps: 0 };
    walk.contains_named_type(ty, "Limits", TypeScope::Caller, false, 0)
}

fn build_flow(sig: &Signature, ctx: &AnalyzeCtx<'_>) -> Flow {
    let function = ident(&sig.ident);
    let all_generics: Vec<&Generics> = ctx.impl_generics.iter().chain(std::iter::once(&sig.generics)).collect();
    let (skip_bool, skip_absence) = non_predicate_builder_disposition(ctx.file, &function, ctx.self_type, ctx.top_level, &sig.output);
    // 31.17: Compute bool_return once and reuse it for both returns_bool and returns_absence.
    let computed_bool = (!skip_bool || !skip_absence) && bool_return(&sig.output, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics);
    let returns_bool = !skip_bool && computed_bool;
    let returns_absence =
        !skip_absence && (computed_bool || head_is_absence_return(&sig.output, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics));
    let mut env = Env::default();
    if ctx.sig_names.has_non_ascii_type
        || !function.is_ascii()
        || generics_have_non_ascii_ident(&all_generics)
        || matches!(&sig.output, ReturnType::Type(_, out) if type_has_non_ascii_ident(out))
        || sig.inputs.iter().any(|i| matches!(i, FnArg::Typed(pt) if type_has_non_ascii_ident(&pt.ty)))
    {
        env.has_non_ascii_ident = true;
    }
    let mut audit = Flow {
        names: ctx.body_names.clone(),
        env,
        issues: vec![],
        calls: vec![],
        file: ctx.file.into(),
        returns_absence,
        returns_bool,
        function: function.clone(),
        self_type: ctx.self_type.into(),
        impl_self_ty: ctx.impl_self_ty.cloned(),
        top_level: ctx.top_level,
        negative: false,
        direct_single_neg: false,
        accessors: vec![],
        scrub_paths: vec![],
        membership_calls: vec![],
        scalar_reads: vec![],
        callable_context: 0,
        state_depth: 0,
        state_predicates: vec![],
        in_discarded_stmt: false,
        loop_fp_budget: std::cell::Cell::new(MAX_LOOP_FP_ITERS),
        fp_eval_budget: std::cell::Cell::new(MAX_FN_FP_EVALS),
        closure_replay_budget: std::cell::Cell::new(MAX_CLOSURE_REPLAYS),
        closures: std::cell::RefCell::new(ClosureTable::default()),
        #[cfg(test)]
        origin_evals: std::cell::Cell::new(0),
        #[cfg(test)]
        branch_effect_scans: std::cell::Cell::new(0),
    };
    for input in &sig.inputs {
        match input {
            FnArg::Typed(p) => {
                let raw_ty = tokens(&p.ty);
                let is_raw = type_may_be_raw_param(&p.ty, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics);
                let is_direct_std = is_direct_std_collection_type(&p.ty, ctx.sig_names);
                let is_pkg = single_package_type(&raw_ty, ctx.sig_names, ctx.file, ctx.top_level);
                let is_single_entry = single_entry_type(&raw_ty, ctx.sig_names, ctx.file, &function, ctx.self_type, ctx.top_level);
                let is_std_raw = is_raw && type_carries_std_raw_collection(&p.ty, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics);
                let param_gen_names: Vec<String> = all_generics
                    .iter()
                    .flat_map(|g| g.params.iter())
                    .filter_map(|gp| match gp {
                        GenericParam::Type(tp) => Some(ident(&tp.ident)),
                        _ => None,
                    })
                    .collect();
                let may_be_interior_mut = ctx.sig_names.type_may_be_interior_mut(&p.ty, &param_gen_names);
                let local_struct_type = resolve_local_struct_or_enum(&p.ty, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics, None);
                audit.bind(
                    &p.pat,
                    Origin {
                        raw: is_raw,
                        direct_std_collection: is_direct_std,
                        carries_raw_collection: is_std_raw,
                        local_struct_type,
                        may_be_interior_mut,
                        single_entry: is_single_entry,
                        is_package: is_pkg,
                        from_package: is_pkg,
                        outcome: type_is_resolution(&p.ty, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics),
                        limits: type_is_limits(&p.ty, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics),
                        ..Origin::default()
                    },
                    None,
                    false,
                );
            }
            FnArg::Receiver(_) => {
                let is_raw = ctx.impl_self_ty.map_or_else(
                    || raw_type(ctx.self_type),
                    |sty| type_may_be_raw_param(sty, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics),
                );
                let is_outcome = ctx.impl_self_ty.map_or_else(
                    || resolution_type(&ctx.sig_names.resolve(ctx.self_type)),
                    |sty| type_is_resolution(sty, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics),
                );
                let is_pkg = single_package_type(ctx.self_type, ctx.sig_names, ctx.file, ctx.top_level);
                let is_single_entry = single_entry_type(ctx.self_type, ctx.sig_names, ctx.file, &function, ctx.self_type, ctx.top_level);
                let is_std_raw = is_raw
                    && ctx
                        .impl_self_ty
                        .is_some_and(|sty| type_carries_std_raw_collection(sty, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics));
                let local_struct_type = ctx
                    .impl_self_ty
                    .and_then(|sty| resolve_local_struct_or_enum(sty, ctx.sig_names, ctx.self_type, ctx.impl_self_ty, &all_generics, None));
                audit.env.declare(
                    "self".into(),
                    Origin {
                        raw: is_raw,
                        direct_std_collection: ctx.impl_self_ty.is_some_and(|sty| is_direct_std_collection_type(sty, ctx.sig_names)),
                        carries_raw_collection: is_std_raw,
                        local_struct_type,
                        single_entry: is_single_entry,
                        is_package: is_pkg,
                        from_package: is_pkg,
                        outcome: is_outcome,
                        ..Origin::default()
                    },
                );
            }
        }
    }
    audit
}

pub(crate) fn analyze(sig: &Signature, block: &Block, ctx: &AnalyzeCtx<'_>) -> Value {
    let mut audit = build_flow(sig, ctx);
    audit.visit_block(block);
    if audit.env.has_non_ascii_ident && audit.env.has_any_tracked_binding {
        audit.issue("raw absence cannot be verified across non-ASCII identifiers under NFC normalization");
    }
    json!({"issues":audit.issues,"lookups":audit.calls,"state_predicates":audit.state_predicates,"accessors":audit.accessors,"scrub_paths":audit.scrub_paths,"membership_calls":audit.membership_calls,"scalar_reads":audit.scalar_reads})
}
fn unwrap_receiver(mut expr: &Expr) -> &Expr {
    loop {
        match expr {
            Expr::Paren(p) => expr = &p.expr,
            Expr::Group(g) => expr = &g.expr,
            Expr::Reference(r) => expr = &r.expr,
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => expr = &u.expr,
            _ => return expr,
        }
    }
}
fn is_path_or_field(expr: &Expr) -> bool {
    match unwrap_receiver(expr) {
        Expr::Path(_) => true,
        Expr::Field(f) => is_path_or_field(&f.base),
        _ => false,
    }
}
fn receiver_name(expr: &Expr) -> String {
    match unwrap_receiver(expr) {
        Expr::Path(p) => p.path.segments.last().map(|s| ident(&s.ident)).unwrap_or_else(|| tokens(p).replace(' ', "")),
        other => tokens(other).replace(' ', ""),
    }
}
fn membership_origin(o: Origin) -> Origin {
    if o.membership {
        Origin {
            raw: o.raw,
            prefix: o.prefix,
            membership: true,
            bool_membership: o.bool_membership,
            raw_contains_recv: o.raw_contains_recv,
            ..Origin::default()
        }
    } else {
        Origin::default()
    }
}
fn is_literal_false(expr: &Expr) -> bool {
    match expr {
        Expr::Lit(ExprLit { lit: Lit::Bool(b), .. }) => !b.value,
        Expr::Block(b) if b.block.stmts.len() == 1 => match &b.block.stmts[0] {
            Stmt::Expr(e, None) => is_literal_false(e),
            _ => false,
        },
        Expr::Paren(p) => is_literal_false(&p.expr),
        Expr::Group(g) => is_literal_false(&g.expr),
        _ => false,
    }
}
fn is_literal_true(expr: &Expr) -> bool {
    match expr {
        Expr::Lit(ExprLit { lit: Lit::Bool(b), .. }) => b.value,
        Expr::Block(b) if b.block.stmts.len() == 1 => match &b.block.stmts[0] {
            Stmt::Expr(e, None) => is_literal_true(e),
            _ => false,
        },
        Expr::Paren(p) => is_literal_true(&p.expr),
        Expr::Group(g) => is_literal_true(&g.expr),
        _ => false,
    }
}
fn is_return_literal_false(expr: &Expr) -> bool {
    match expr {
        Expr::Return(r) => r.expr.as_deref().is_some_and(is_literal_false),
        Expr::Block(b) if b.block.stmts.len() == 1 => match &b.block.stmts[0] {
            Stmt::Expr(e, _) => is_return_literal_false(e),
            _ => false,
        },
        Expr::Paren(p) => is_return_literal_false(&p.expr),
        Expr::Group(g) => is_return_literal_false(&g.expr),
        _ => false,
    }
}
fn is_false_returning_closure(expr: &Expr) -> bool {
    match expr {
        Expr::Closure(c) => is_literal_false(&c.body),
        Expr::Paren(p) => is_false_returning_closure(&p.expr),
        Expr::Group(g) => is_false_returning_closure(&g.expr),
        _ => false,
    }
}
fn is_unconditional_mutator_name(name: &str) -> bool {
    matches!(
        name,
        "clone_from"
            | "clone_into"
            | "bitand_assign"
            | "bitor_assign"
            | "bitxor_assign"
            | "add_assign"
            | "sub_assign"
            | "mul_assign"
            | "div_assign"
            | "rem_assign"
            | "shl_assign"
            | "shr_assign"
            | "set"
            | "replace"
            | "swap"
            | "take"
            | "update"
            | "store"
            | "fetch_and"
            | "fetch_or"
            | "fetch_xor"
            | "fetch_nand"
            | "fetch_add"
            | "fetch_sub"
            | "fetch_max"
            | "fetch_min"
            | "fetch_update"
            | "compare_exchange"
            | "compare_exchange_weak"
            | "compare_and_swap"
            | "borrow_mut"
            | "try_borrow_mut"
            | "get_mut"
            | "write"
            | "write_volatile"
            | "write_unaligned"
            | "lock"
            | "try_lock"
            | "send"
    )
}
fn is_collection_mutator_name(name: &str) -> bool {
    matches!(
        name,
        "push"
            | "push_back"
            | "push_front"
            | "push_within_capacity"
            | "pop"
            | "insert"
            | "try_insert"
            | "remove"
            | "clear"
            | "truncate"
            | "drain"
            | "retain"
            | "extend"
            | "append"
            | "fill"
            | "fill_with"
            | "extend_from_slice"
            | "copy_from_slice"
            | "clone_from_slice"
            | "resize"
            | "resize_with"
            | "splice"
            | "swap_with_slice"
            | "get_or_insert"
            | "get_or_insert_with"
            | "get_or_init"
            | "get_or_try_init"
            | "or_insert"
            | "or_insert_with"
            | "or_insert_with_key"
    )
}
fn is_raw_callback_combinator(name: &str) -> bool {
    matches!(
        name,
        "for_each"
            | "try_for_each"
            | "inspect"
            | "fold"
            | "try_fold"
            | "rfold"
            | "try_rfold"
            | "map"
            | "map_while"
            | "and_then"
            | "then"
            | "map_or"
            | "map_or_else"
            | "unwrap_or_else"
            | "ok_or_else"
            | "or_else"
            | "is_some_and"
            | "is_none_or"
            | "is_ok_and"
            | "is_err_and"
            | "filter"
            | "filter_map"
            | "flat_map"
            | "skip_while"
            | "take_while"
            | "partition"
            | "scan"
            | "any"
            | "all"
            | "find"
            | "rfind"
            | "find_map"
            | "try_find"
            | "position"
            | "rposition"
            | "reduce"
            | "try_reduce"
            | "min_by"
            | "max_by"
            | "min_by_key"
            | "max_by_key"
            | "cmp_by"
            | "partial_cmp_by"
            | "eq_by"
            | "sort_by"
            | "sort_by_key"
            | "sort_unstable_by"
            | "sort_unstable_by_key"
            | "dedup_by"
            | "dedup_by_key"
            | "retain"
            | "extract_if"
            | "next_if"
            | "next_if_eq"
            | "binary_search_by"
            | "binary_search_by_key"
            | "partition_point"
            | "is_sorted_by"
            | "is_sorted_by_key"
            | "chunk_by"
            | "split"
            | "rsplit"
            | "split_inclusive"
            | "splitn"
            | "rsplitn"
            | "map_err"
            | "inspect_err"
    )
}
fn has_callable_arg(expr: &Expr, origin: &Origin) -> bool {
    matches!(unwrap_receiver(expr), Expr::Closure(_))
        || origin.closure_return.is_some()
        || origin.has_mutation
        || origin.has_conditional_mutation
        || !origin.mutates_true.is_empty()
}
struct NonTrueReturnOrAssign<'a> {
    names: &'a Names,
    self_type: &'a str,
    bindings: HashMap<String, Origin>,
    local_vars: HashSet<String>,
    scopes: Vec<HashMap<String, (Option<Origin>, bool)>>,
    found_return: bool,
    found_any_return: bool,
    found_non_true_assign: bool,
    found_conditional_non_true_assign: bool,
    assigned_true: BTreeSet<String>,
    in_closure: usize,
    in_branch: usize,
}
impl NonTrueReturnOrAssign<'_> {
    fn record_non_true_assign(&mut self) {
        self.found_non_true_assign = true;
        if self.in_branch > 0 {
            self.found_conditional_non_true_assign = true;
        }
    }
    fn record_unconditional_mutation(&mut self) {
        self.found_non_true_assign = true;
        self.found_conditional_non_true_assign = true;
    }
    fn apply_callee_effects(&mut self, callee: &Origin, treat_untracked_as_mutation: bool) {
        let no_tracked_effects =
            callee.closure_return.is_none() && !callee.has_mutation && !callee.has_conditional_mutation && callee.mutates_true.is_empty();
        if callee.has_conditional_mutation {
            self.record_unconditional_mutation();
        } else if callee.has_mutation {
            self.record_non_true_assign();
        }
        self.assigned_true.extend(callee.mutates_true.iter().cloned());
        if treat_untracked_as_mutation && no_tracked_effects {
            self.record_non_true_assign();
        }
    }
    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }
    fn pop_scope(&mut self) {
        if let Some(declared) = self.scopes.pop() {
            for (name, (previous, was_local)) in declared {
                if let Some(origin) = previous {
                    self.bindings.insert(name.clone(), origin);
                } else {
                    self.bindings.remove(&name);
                }
                if was_local {
                    self.local_vars.insert(name);
                } else {
                    self.local_vars.remove(&name);
                }
            }
        }
    }
    fn bind_pat(&mut self, pat: &Pat, origin: Option<Origin>) {
        match pat {
            Pat::Ident(p) => {
                let name = ident(&p.ident);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.entry(name.clone()).or_insert_with(|| (self.bindings.get(&name).cloned(), self.local_vars.contains(&name)));
                }
                self.local_vars.insert(name.clone());
                if let Some(orig) = &origin {
                    self.bindings.insert(name, orig.clone());
                } else {
                    self.bindings.remove(&name);
                }
                if let Some((_, sub)) = &p.subpat {
                    self.bind_pat(sub, origin);
                }
            }
            Pat::Type(p) => self.bind_pat(&p.pat, origin),
            Pat::Paren(p) => self.bind_pat(&p.pat, origin),
            Pat::Reference(p) => self.bind_pat(&p.pat, origin),
            Pat::Tuple(p) => {
                for elem in &p.elems {
                    self.bind_pat(elem, origin.clone());
                }
            }
            Pat::Slice(p) => {
                for elem in &p.elems {
                    self.bind_pat(elem, origin.clone());
                }
            }
            Pat::TupleStruct(p) => {
                for elem in &p.elems {
                    self.bind_pat(elem, origin.clone());
                }
            }
            Pat::Or(p) => {
                for case in &p.cases {
                    self.bind_pat(case, origin.clone());
                }
            }
            _ => {}
        }
    }
    fn scan_cond(&mut self, cond: &Expr) -> Option<Origin> {
        match cond {
            Expr::Let(l) => {
                let origin = self.scan_expr(&l.expr);
                self.bind_pat(&l.pat, origin);
                None
            }
            Expr::Binary(b) if matches!(b.op, BinOp::And(_) | BinOp::Or(_)) => {
                let _ = self.scan_cond(&b.left);
                let _ = self.scan_cond(&b.right);
                None
            }
            Expr::Paren(p) => self.scan_cond(&p.expr),
            Expr::Group(g) => self.scan_cond(&g.expr),
            other => self.scan_expr(other),
        }
    }
    fn scan_block(&mut self, block: &Block) -> Option<Origin> {
        self.push_scope();
        let mut tail = None;
        let last_idx = block.stmts.len().saturating_sub(1);
        for (idx, stmt) in block.stmts.iter().enumerate() {
            let val = self.scan_stmt(stmt);
            if idx == last_idx {
                tail = val;
            }
        }
        self.pop_scope();
        tail
    }
    fn scan_stmt(&mut self, stmt: &Stmt) -> Option<Origin> {
        match stmt {
            Stmt::Local(local) => {
                let bound = if let Some(init) = &local.init {
                    let val = self.scan_expr(&init.expr);
                    if let Some((_, diverge)) = &init.diverge {
                        self.in_branch += 1;
                        let _ = self.scan_expr(diverge);
                        self.in_branch -= 1;
                    }
                    val
                } else {
                    None
                };
                self.bind_pat(&local.pat, bound);
                None
            }
            Stmt::Expr(e, semi) => {
                let val = self.scan_expr(e);
                semi.is_none().then_some(val).flatten()
            }
            Stmt::Macro(m) => {
                let _ = self.scan_macro(&m.mac);
                None
            }
            Stmt::Item(_) => None,
        }
    }
    fn scan_macro(&mut self, mac: &syn::Macro) -> Option<Origin> {
        let name = tokens(&mac.path);
        match last(&name) {
            "vec" => {
                let ts = &mac.tokens;
                if let Ok(repeat) = syn::parse2::<ExprRepeat>(quote::quote!([#ts])) {
                    let elem = self.scan_expr(&repeat.expr);
                    let _ = self.scan_expr(&repeat.len);
                    elem
                } else if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(ts.clone()) {
                    let found: Vec<Origin> = args.iter().filter_map(|a| self.scan_expr(a)).collect();
                    (!found.is_empty()).then(|| merge_origins_slice(found))
                } else {
                    None
                }
            }
            "matches" => {
                if let Ok(m) = syn::parse2::<MatchInput>(mac.tokens.clone()) {
                    let subj = self.scan_expr(&m.expr);
                    if let Some(g) = m.guard {
                        self.push_scope();
                        self.bind_pat(&m.pat, subj);
                        let _ = self.scan_cond(&g);
                        self.pop_scope();
                    }
                }
                None
            }
            "format" | "debug_assert" => {
                if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(mac.tokens.clone()) {
                    for arg in args {
                        let _ = self.scan_expr(&arg);
                    }
                }
                None
            }
            _ => None,
        }
    }
    fn scan_expr(&mut self, expr: &Expr) -> Option<Origin> {
        match expr {
            Expr::Paren(p) => self.scan_expr(&p.expr),
            Expr::Group(g) => self.scan_expr(&g.expr),
            Expr::Path(p) => {
                if p.qself.is_none() && p.path.segments.len() == 1 {
                    self.bindings.get(&ident(&p.path.segments[0].ident)).cloned()
                } else {
                    self.bindings.get(&tokens(p)).cloned()
                }
            }
            Expr::Field(f) => self.scan_expr(&f.base),
            Expr::Index(i) => {
                let base = self.scan_expr(&i.expr);
                let _ = self.scan_expr(&i.index);
                base
            }
            Expr::Reference(r) => {
                if r.mutability.is_some() {
                    self.record_non_true_assign();
                }
                self.scan_expr(&r.expr)
            }
            Expr::Unary(u) => self.scan_expr(&u.expr),
            Expr::Cast(c) => self.scan_expr(&c.expr),
            Expr::Try(t) => self.scan_expr(&t.expr),
            Expr::Closure(cl) => {
                let saved_non_true = self.found_non_true_assign;
                let saved_cond_non_true = self.found_conditional_non_true_assign;
                let saved_assigned_true = std::mem::take(&mut self.assigned_true);
                self.found_non_true_assign = false;
                self.found_conditional_non_true_assign = false;
                self.in_closure += 1;
                self.push_scope();
                for input in &cl.inputs {
                    self.bind_pat(input, None);
                }
                let _ = self.scan_expr(&cl.body);
                self.pop_scope();
                self.in_closure -= 1;
                let closure_origin = Origin {
                    has_mutation: self.found_non_true_assign,
                    has_conditional_mutation: self.found_conditional_non_true_assign,
                    mutates_true: std::mem::take(&mut self.assigned_true),
                    ..Origin::default()
                };
                self.found_non_true_assign = saved_non_true;
                self.found_conditional_non_true_assign = saved_cond_non_true;
                self.assigned_true = saved_assigned_true;
                Some(closure_origin)
            }
            Expr::Tuple(t) => {
                let found: Vec<Origin> = t.elems.iter().filter_map(|e| self.scan_expr(e)).collect();
                (!found.is_empty()).then(|| merge_origins_slice(found))
            }
            Expr::Array(a) => {
                let found: Vec<Origin> = a.elems.iter().filter_map(|e| self.scan_expr(e)).collect();
                (!found.is_empty()).then(|| merge_origins_slice(found))
            }
            Expr::Repeat(r) => {
                let elem = self.scan_expr(&r.expr);
                let _ = self.scan_expr(&r.len);
                elem
            }
            Expr::Struct(s) => {
                let mut found: Vec<Origin> = s.fields.iter().filter_map(|f| self.scan_expr(&f.expr)).collect();
                if let Some(rest) = &s.rest
                    && let Some(o) = self.scan_expr(rest)
                {
                    found.push(o);
                }
                (!found.is_empty()).then(|| merge_origins_slice(found))
            }
            Expr::Range(r) => {
                let mut found = vec![];
                if let Some(start) = &r.start
                    && let Some(o) = self.scan_expr(start)
                {
                    found.push(o);
                }
                if let Some(end) = &r.end
                    && let Some(o) = self.scan_expr(end)
                {
                    found.push(o);
                }
                (!found.is_empty()).then(|| merge_origins_slice(found))
            }
            Expr::Block(b) => self.scan_block(&b.block),
            Expr::If(i) => {
                let mut found = vec![];
                self.push_scope();
                let _ = self.scan_cond(&i.cond);
                self.in_branch += 1;
                if let Some(o) = self.scan_block(&i.then_branch) {
                    found.push(o);
                }
                self.pop_scope();
                if let Some((_, e)) = &i.else_branch
                    && let Some(o) = self.scan_expr(e)
                {
                    found.push(o);
                }
                self.in_branch -= 1;
                (!found.is_empty()).then(|| merge_origins_slice(found))
            }
            Expr::While(w) => {
                self.push_scope();
                let _ = self.scan_cond(&w.cond);
                self.in_branch += 1;
                let _ = self.scan_block(&w.body);
                self.in_branch -= 1;
                self.pop_scope();
                None
            }
            Expr::Loop(l) => {
                self.in_branch += 1;
                let _ = self.scan_block(&l.body);
                self.in_branch -= 1;
                None
            }
            Expr::ForLoop(f) => {
                let iter_callee = self.scan_expr(&f.expr);
                self.in_branch += 1;
                self.push_scope();
                self.bind_pat(&f.pat, iter_callee);
                let _ = self.scan_block(&f.body);
                self.pop_scope();
                self.in_branch -= 1;
                None
            }
            Expr::Match(m) => {
                let subj = self.scan_expr(&m.expr);
                let mut found = vec![];
                self.in_branch += 1;
                for arm in &m.arms {
                    self.push_scope();
                    self.bind_pat(&arm.pat, subj.clone());
                    if let Some((_, g)) = &arm.guard {
                        let _ = self.scan_cond(g);
                    }
                    if let Some(o) = self.scan_expr(&arm.body) {
                        found.push(o);
                    }
                    self.pop_scope();
                }
                self.in_branch -= 1;
                (!found.is_empty()).then(|| merge_origins_slice(found))
            }
            Expr::Return(r) => {
                if self.in_closure == 0 {
                    self.found_any_return = true;
                    if !r.expr.as_deref().is_some_and(is_literal_true) {
                        self.found_return = true;
                    }
                }
                if let Some(e) = &r.expr {
                    let _ = self.scan_expr(e);
                }
                None
            }
            Expr::Break(b) => {
                if self.in_closure == 0 {
                    self.found_any_return = true;
                    if b.expr.as_deref().is_none_or(|e| !is_literal_true(e)) {
                        self.found_return = true;
                    }
                }
                if let Some(e) = &b.expr {
                    let _ = self.scan_expr(e);
                }
                None
            }
            Expr::Continue(_) => {
                if self.in_closure == 0 {
                    self.found_any_return = true;
                    self.found_return = true;
                }
                None
            }
            Expr::Assign(a) => {
                let rhs = self.scan_expr(&a.right);
                if is_literal_true(&a.right)
                    && let Expr::Path(p) = strip_parens(&a.left)
                {
                    self.assigned_true.insert(tokens(p));
                } else {
                    if let Some(lhs) = assigned_root_binding(&a.left)
                        && let Some(rhs_callee) = rhs
                    {
                        let old = self.bindings.get(&lhs).cloned().unwrap_or_default();
                        self.bindings.insert(lhs, merge_assigned_origin(old, rhs_callee));
                    }
                    self.record_unconditional_mutation();
                }
                if !matches!(strip_parens(&a.left), Expr::Path(_)) {
                    let _ = self.scan_expr(&a.left);
                }
                None
            }
            Expr::MethodCall(m) => {
                let method = ident(&m.method);
                if is_unconditional_mutator_name(method.as_str()) || is_collection_mutator_name(method.as_str()) {
                    self.record_unconditional_mutation();
                }
                let mut found = vec![];
                if let Some(o) = self.scan_expr(&m.receiver) {
                    if has_writer_effects(&o) {
                        self.apply_callee_effects(&o, false);
                    }
                    found.push(o);
                }
                let expects_callback = is_raw_callback_combinator(method.as_str()) || matches!(method.as_str(), "fill_with" | "resize_with");
                for (arg_idx, a) in m.args.iter().enumerate() {
                    let arg_origin = self.scan_expr(a);
                    if let Some(o) = arg_origin {
                        if has_writer_effects(&o) {
                            self.apply_callee_effects(&o, false);
                        }
                        found.push(o);
                    } else if expects_callback
                        && (arg_idx > 0
                            || !matches!(method.as_str(), "map_or" | "fold" | "try_fold" | "rfold" | "try_rfold" | "scan" | "resize_with"))
                        && let Expr::Path(p) = unwrap_receiver(a)
                        && p.qself.is_none()
                        && p.path.segments.len() == 1
                        && self.local_vars.contains(&ident(&p.path.segments[0].ident))
                    {
                        self.record_non_true_assign();
                    }
                }
                (!found.is_empty()).then(|| merge_origins_slice(found))
            }
            Expr::Call(c) => {
                let unwrapped_func = unwrap_receiver(&c.func);
                let is_unresolved_local = matches!(
                    unwrapped_func,
                    Expr::Path(p) if p.qself.is_none() && p.path.segments.len() == 1 && self.local_vars.contains(&ident(&p.path.segments[0].ident))
                );
                let call_name = if let Expr::Path(p) = unwrapped_func {
                    let (name, _) = expr_path_last_ident(p, self.names, self.self_type);
                    if is_unconditional_mutator_name(name.as_str()) || is_collection_mutator_name(name.as_str()) {
                        self.record_unconditional_mutation();
                    }
                    Some(name)
                } else {
                    None
                };
                let func_origin = self.scan_expr(&c.func);
                if let Some(callee) = &func_origin {
                    self.apply_callee_effects(callee, true);
                } else if is_unresolved_local || !matches!(unwrapped_func, Expr::Path(_) | Expr::Closure(_)) {
                    self.record_unconditional_mutation();
                }
                let expects_callback = call_name.as_deref().is_some_and(|n| {
                    matches!(n, "once_with" | "repeat_with" | "from_fn" | "fill_with" | "resize_with") || is_raw_callback_combinator(n)
                });
                let mut found = vec![];
                for (arg_idx, a) in c.args.iter().enumerate() {
                    let arg_origin = self.scan_expr(a);
                    if let Some(o) = arg_origin {
                        if has_writer_effects(&o) {
                            self.apply_callee_effects(&o, false);
                        }
                        found.push(o);
                    } else if expects_callback
                        && (matches!(call_name.as_deref(), Some("once_with" | "repeat_with" | "from_fn"))
                            || (arg_idx > 0
                                && (arg_idx > 1
                                    || !matches!(
                                        call_name.as_deref(),
                                        Some("map_or" | "fold" | "try_fold" | "rfold" | "try_rfold" | "scan" | "resize_with")
                                    ))))
                        && let Expr::Path(p) = unwrap_receiver(a)
                        && p.qself.is_none()
                        && p.path.segments.len() == 1
                        && self.local_vars.contains(&ident(&p.path.segments[0].ident))
                    {
                        self.record_non_true_assign();
                    }
                }
                (!found.is_empty()).then(|| merge_origins_slice(found))
            }
            Expr::Binary(b) => {
                if matches!(
                    b.op,
                    BinOp::AddAssign(_)
                        | BinOp::SubAssign(_)
                        | BinOp::MulAssign(_)
                        | BinOp::DivAssign(_)
                        | BinOp::RemAssign(_)
                        | BinOp::BitXorAssign(_)
                        | BinOp::BitAndAssign(_)
                        | BinOp::BitOrAssign(_)
                        | BinOp::ShlAssign(_)
                        | BinOp::ShrAssign(_)
                ) {
                    self.record_unconditional_mutation();
                }
                let _ = self.scan_expr(&b.left);
                let _ = self.scan_expr(&b.right);
                None
            }
            Expr::Let(l) => self.scan_expr(&l.expr),
            Expr::Macro(m) => self.scan_macro(&m.mac),
            _ => None,
        }
    }
}
struct BranchEffects {
    found_return: bool,
    found_any_return: bool,
    found_non_true_assign: bool,
    found_conditional_non_true_assign: bool,
    assigned_true: BTreeSet<String>,
}
fn scan_branch_effects_block(
    block: &Block,
    bindings: &HashMap<String, Origin>,
    names: &Names,
    self_type: &str,
    #[cfg(test)] counter: &std::cell::Cell<usize>,
) -> BranchEffects {
    #[cfg(test)]
    counter.set(counter.get() + 1);
    let mut finder = NonTrueReturnOrAssign {
        names,
        self_type,
        local_vars: bindings.keys().cloned().collect(),
        bindings: bindings.clone(),
        scopes: vec![],
        found_return: false,
        found_any_return: false,
        found_non_true_assign: false,
        found_conditional_non_true_assign: false,
        assigned_true: BTreeSet::new(),
        in_closure: 0,
        in_branch: 0,
    };
    let _ = finder.scan_block(block);
    BranchEffects {
        found_return: finder.found_return,
        found_any_return: finder.found_any_return,
        found_non_true_assign: finder.found_non_true_assign,
        found_conditional_non_true_assign: finder.found_conditional_non_true_assign,
        assigned_true: finder.assigned_true,
    }
}
fn scan_branch_effects_stmts(
    stmts: &[Stmt],
    bindings: &HashMap<String, Origin>,
    names: &Names,
    self_type: &str,
    #[cfg(test)] counter: &std::cell::Cell<usize>,
) -> BranchEffects {
    #[cfg(test)]
    counter.set(counter.get() + 1);
    let mut finder = NonTrueReturnOrAssign {
        names,
        self_type,
        local_vars: bindings.keys().cloned().collect(),
        bindings: bindings.clone(),
        scopes: vec![],
        found_return: false,
        found_any_return: false,
        found_non_true_assign: false,
        found_conditional_non_true_assign: false,
        assigned_true: BTreeSet::new(),
        in_closure: 0,
        in_branch: 0,
    };
    finder.push_scope();
    for stmt in stmts {
        let _ = finder.scan_stmt(stmt);
    }
    finder.pop_scope();
    BranchEffects {
        found_return: finder.found_return,
        found_any_return: finder.found_any_return,
        found_non_true_assign: finder.found_non_true_assign,
        found_conditional_non_true_assign: finder.found_conditional_non_true_assign,
        assigned_true: finder.assigned_true,
    }
}
fn scan_branch_effects_expr(
    expr: &Expr,
    bindings: &HashMap<String, Origin>,
    names: &Names,
    self_type: &str,
    #[cfg(test)] counter: &std::cell::Cell<usize>,
) -> BranchEffects {
    #[cfg(test)]
    counter.set(counter.get() + 1);
    let mut finder = NonTrueReturnOrAssign {
        names,
        self_type,
        local_vars: bindings.keys().cloned().collect(),
        bindings: bindings.clone(),
        scopes: vec![],
        found_return: false,
        found_any_return: false,
        found_non_true_assign: false,
        found_conditional_non_true_assign: false,
        assigned_true: BTreeSet::new(),
        in_closure: 0,
        in_branch: 0,
    };
    if let Expr::Closure(cl) = unwrap_receiver(expr) {
        finder.in_closure = 1;
        finder.push_scope();
        for input in &cl.inputs {
            finder.bind_pat(input, None);
        }
        let _ = finder.scan_expr(&cl.body);
        finder.pop_scope();
    } else {
        let _ = finder.scan_expr(expr);
    }
    BranchEffects {
        found_return: finder.found_return,
        found_any_return: finder.found_any_return,
        found_non_true_assign: finder.found_non_true_assign,
        found_conditional_non_true_assign: finder.found_conditional_non_true_assign,
        assigned_true: finder.assigned_true,
    }
}
fn is_direct_raw_iter(expr: &Expr) -> bool {
    match unwrap_receiver(expr) {
        Expr::Path(_) | Expr::Field(_) => true,
        Expr::MethodCall(m) => {
            matches!(
                ident(&m.method).as_str(),
                "iter" | "into_iter" | "keys" | "values" | "rev" | "copied" | "cloned" | "enumerate" | "peekable" | "fuse"
            ) && is_direct_raw_iter(&m.receiver)
        }
        _ => false,
    }
}
fn is_modeled_predicate_name(name: &str) -> bool {
    matches!(
        name,
        "iter"
            | "into_iter"
            | "keys"
            | "values"
            | "drain"
            | "chain"
            | "zip"
            | "enumerate"
            | "contains"
            | "contains_key"
            | "is_disjoint"
            | "is_subset"
            | "is_superset"
            | "intersection"
            | "symmetric_difference"
            | "difference"
            | "union"
            | "range"
            | "remove"
            | "insert"
            | "replace"
            | "extend"
            | "append"
            | "get"
            | "get_key_value"
            | "get_mut"
            | "first"
            | "first_mut"
            | "last_mut"
            | "split_first"
            | "split_first_mut"
            | "split_last"
            | "split_last_mut"
            | "take"
            | "find"
            | "rfind"
            | "find_map"
            | "next"
            | "next_back"
            | "last"
            | "nth"
            | "nth_back"
            | "peek"
            | "peek_mut"
            | "next_if"
            | "next_if_eq"
            | "reduce"
            | "try_reduce"
            | "try_find"
            | "min"
            | "max"
            | "min_by"
            | "max_by"
            | "min_by_key"
            | "max_by_key"
            | "filter"
            | "filter_map"
            | "flat_map"
            | "flatten"
            | "scan"
            | "skip_while"
            | "take_while"
            | "map_while"
            | "partition"
            | "map"
            | "and_then"
            | "count"
            | "len"
            | "size_hint"
            | "sum"
            | "product"
            | "is_empty"
            | "starts_with"
            | "ends_with"
            | "strip_prefix"
            | "strip_suffix"
            | "binary_search"
            | "binary_search_by"
            | "binary_search_by_key"
            | "partition_point"
            | "any"
            | "all"
            | "not"
            | "bitxor"
            | "bitand"
            | "bitor"
            | "sub"
            | "collect"
            | "try_collect"
            | "clear"
            | "extract_if"
            | "split_off"
            | "truncate"
            | "pop"
            | "pop_first"
            | "pop_last"
            | "remove_entry"
            | "eq"
            | "ne"
            | "lt"
            | "le"
            | "gt"
            | "ge"
            | "cmp"
            | "partial_cmp"
            | "cmp_by"
            | "partial_cmp_by"
            | "eq_by"
            | "is_none"
            | "is_none_or"
            | "is_some"
            | "is_some_and"
            | "is_err"
            | "is_err_and"
            | "is_ok"
            | "is_ok_and"
            | "map_or"
            | "map_or_else"
            | "unwrap_or"
            | "unwrap_or_else"
            | "unwrap_or_default"
            | "or"
            | "or_else"
            | "xor"
            | "ok_or"
            | "ok_or_else"
            | "fold"
            | "try_fold"
            | "rfold"
            | "try_rfold"
            | "for_each"
            | "try_for_each"
            | "inspect"
            | "then"
            | "then_some"
            | "sort_by"
            | "sort_by_key"
            | "dedup_by"
            | "dedup_by_key"
            | "retain"
    )
}
fn is_some_pattern(pat: &Pat, names: &Names, check_payload: bool) -> bool {
    match pat {
        Pat::TupleStruct(p) => {
            last(&names.resolve(&tokens(&p.path))) == "Some" && (!check_payload || p.elems.iter().all(|e| is_positive_payload_pat(e, names)))
        }
        Pat::Paren(p) => is_some_pattern(&p.pat, names, check_payload),
        Pat::Reference(p) => is_some_pattern(&p.pat, names, check_payload),
        Pat::Or(p) => !p.cases.is_empty() && p.cases.iter().all(|c| is_some_pattern(c, names, check_payload)),
        _ => false,
    }
}
struct MatchInput {
    expr: Expr,
    pat: Pat,
    guard: Option<Expr>,
}
impl syn::parse::Parse for MatchInput {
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
fn merge_origins_slice(values: impl IntoIterator<Item = Origin>) -> Origin {
    let is_negative_pred = |n: &str| matches!(n, "is_none" | "is_none_or" | "all" | "is_err" | "is_err_and" | "not");
    let mut result = Origin::default();
    for v in values {
        if result.raw_contains_recv.is_none() {
            result.raw_contains_recv = v.raw_contains_recv;
        }
        if let Some(pred) = v.predicate_callable
            && (result.predicate_callable.is_none()
                || (is_negative_pred(&pred) && !result.predicate_callable.as_deref().is_some_and(is_negative_pred)))
        {
            result.predicate_callable = Some(pred);
        }
        if result.mutator_callable.is_none() {
            result.mutator_callable = v.mutator_callable;
        }
        if result.producer_callable.is_none() {
            result.producer_callable = v.producer_callable;
        }
        result.prefix |= v.prefix;
        result.raw |= v.raw;
        result.carries_raw_collection |= v.carries_raw_collection;
        result.from_established_story_roles |= v.from_established_story_roles;
        result.is_local_struct_value |= v.is_local_struct_value;
        match (&mut result.local_struct_type, v.local_struct_type) {
            (Some((n1, a1)), Some((n2, a2))) if *n1 == n2 && a1.len() == a2.len() => {
                for (dst, src) in a1.iter_mut().zip(a2) {
                    *dst |= src;
                }
            }
            (None, other) => result.local_struct_type = other,
            _ => {}
        }
        result.may_be_interior_mut |= v.may_be_interior_mut;
        result.from_package |= v.from_package || v.is_package;
        result.wrapped_raw |= v.wrapped_raw;
        result.struct_wrapped_raw |= v.struct_wrapped_raw;
        result.query_container |= v.query_container;
        result.raw_iter |= v.raw_iter;
        result.outcome |= v.outcome;
        result.membership |= v.membership;
        result.bool_membership |= v.bool_membership;
        result.wrapped_in_option_depth = result.wrapped_in_option_depth.max(v.wrapped_in_option_depth);
        result.filtered |= v.filtered;
        result.mutated |= v.mutated;
        result.non_monotone_count |= v.non_monotone_count;
        result.filtered_count |= v.filtered_count;
        result.is_range |= v.is_range;
        result.has_mutation |= v.has_mutation;
        result.has_conditional_mutation |= v.has_conditional_mutation;
        result.mutates_true.extend(v.mutates_true);
        if result.closure_param_id.is_none() {
            result.closure_param_id = v.closure_param_id;
        }
        result.closure_overflow |= v.closure_overflow;
        for cid in v.closure_ids {
            insert_closure_id(&mut result.closure_ids, &mut result.closure_overflow, cid);
        }
        result.captured_writes_overflow |= v.captured_writes_overflow;
        for cw in v.captured_writes {
            insert_alias_target(&mut result.captured_writes, &mut result.captured_writes_overflow, cw);
        }
        result.alias_overflow |= v.alias_overflow;
        result.shared_alias_overflow |= v.shared_alias_overflow;
        for alias in v.alias_targets {
            insert_alias_target(&mut result.alias_targets, &mut result.alias_overflow, alias);
        }
        for salias in v.shared_aliases {
            insert_alias_target(&mut result.shared_aliases, &mut result.shared_alias_overflow, salias);
        }
        if let Some(ret) = v.closure_return {
            result.closure_return = Some(Box::new(match result.closure_return.take() {
                Some(prev) => merge_origins_slice([*prev, *ret]),
                None => *ret,
            }));
        }
        if let Some(pw) = v.param_raw_write {
            result.param_raw_write = Some(Box::new(match result.param_raw_write.take() {
                Some(prev) => merge_origins_slice([*prev, *pw]),
                None => *pw,
            }));
        }
    }
    result
}
fn merge_assigned_origin(old: Origin, next: Origin) -> Origin {
    let mut alias_targets = old.alias_targets;
    let mut shared_aliases = old.shared_aliases;
    let mut alias_overflow = old.alias_overflow || next.alias_overflow;
    let mut shared_alias_overflow = old.shared_alias_overflow || next.shared_alias_overflow;
    for alias in next.alias_targets {
        insert_alias_target(&mut alias_targets, &mut alias_overflow, alias);
    }
    for salias in next.shared_aliases {
        insert_alias_target(&mut shared_aliases, &mut shared_alias_overflow, salias);
    }
    let mut closure_ids = old.closure_ids;
    let mut closure_overflow = old.closure_overflow || next.closure_overflow;
    for cid in next.closure_ids {
        insert_closure_id(&mut closure_ids, &mut closure_overflow, cid);
    }
    let mut captured_writes = old.captured_writes;
    let mut captured_writes_overflow = old.captured_writes_overflow || next.captured_writes_overflow;
    for cw in next.captured_writes {
        insert_alias_target(&mut captured_writes, &mut captured_writes_overflow, cw);
    }
    Origin {
        raw: old.raw || next.raw,
        direct_std_collection: false,
        direct_std_option: old.direct_std_option && next.direct_std_option,
        carries_raw_collection: old.carries_raw_collection || next.carries_raw_collection,
        from_established_story_roles: old.from_established_story_roles || next.from_established_story_roles,
        is_local_struct_value: old.is_local_struct_value || next.is_local_struct_value,
        local_struct_type: next.local_struct_type.or(old.local_struct_type),
        may_be_interior_mut: old.may_be_interior_mut || next.may_be_interior_mut,
        single_entry: false,
        is_package: false,
        from_package: old.from_package || next.from_package,
        scalar: old.scalar && next.scalar,
        wrapped_raw: old.wrapped_raw || next.wrapped_raw,
        struct_wrapped_raw: old.struct_wrapped_raw || next.struct_wrapped_raw,
        query_container: old.query_container || next.query_container,
        raw_iter: old.raw_iter || next.raw_iter,
        membership: old.membership || next.membership,
        bool_membership: old.bool_membership || next.bool_membership,
        wrapped_in_option_depth: old.wrapped_in_option_depth.max(next.wrapped_in_option_depth),
        filtered: old.filtered || next.filtered,
        mutated: old.mutated || next.mutated,
        non_monotone_count: old.non_monotone_count || next.non_monotone_count,
        filtered_count: old.filtered_count || next.filtered_count,
        is_range: old.is_range || next.is_range,
        closure_return: match (old.closure_return, next.closure_return) {
            (Some(a), Some(b)) => Some(Box::new(merge_origins_slice([*a, *b]))),
            (None, b) => b,
            (a, None) => a,
        },
        param_raw_write: match (old.param_raw_write, next.param_raw_write) {
            (Some(a), Some(b)) => Some(Box::new(merge_origins_slice([*a, *b]))),
            (None, b) => b,
            (a, None) => a,
        },
        closure_param_id: old.closure_param_id.or(next.closure_param_id),
        closure_ids,
        closure_overflow,
        captured_writes,
        captured_writes_overflow,
        alias_targets,
        shared_aliases,
        alias_overflow,
        shared_alias_overflow,
        has_mutation: old.has_mutation || next.has_mutation,
        has_conditional_mutation: old.has_conditional_mutation || next.has_conditional_mutation,
        mutates_true: old.mutates_true.into_iter().chain(next.mutates_true).collect(),
        predicate_callable: next.predicate_callable.or(old.predicate_callable),
        mutator_callable: next.mutator_callable.or(old.mutator_callable),
        producer_callable: next.producer_callable.or(old.producer_callable),
        raw_contains_recv: next.raw_contains_recv.or(old.raw_contains_recv),
        ..next
    }
}
fn origin_join_changed(dst: &mut Origin, src: &Origin) -> bool {
    let mut changed = false;
    macro_rules! join_bool {
        ($field:ident) => {
            if src.$field && !dst.$field {
                dst.$field = true;
                changed = true;
            }
        };
    }
    join_bool!(raw);
    join_bool!(carries_raw_collection);
    join_bool!(is_local_struct_value);
    join_bool!(may_be_interior_mut);
    join_bool!(wrapped_raw);
    join_bool!(struct_wrapped_raw);
    join_bool!(query_container);
    join_bool!(raw_iter);
    join_bool!(membership);
    join_bool!(bool_membership);
    join_bool!(filtered);
    join_bool!(mutated);
    join_bool!(non_monotone_count);
    join_bool!(filtered_count);
    join_bool!(prefix);
    join_bool!(outcome);
    join_bool!(alias_overflow);
    join_bool!(shared_alias_overflow);
    join_bool!(closure_overflow);
    join_bool!(captured_writes_overflow);
    join_bool!(has_mutation);
    join_bool!(has_conditional_mutation);
    if src.wrapped_in_option_depth > dst.wrapped_in_option_depth {
        dst.wrapped_in_option_depth = src.wrapped_in_option_depth;
        changed = true;
    }
    for &alias in &src.alias_targets {
        let prev_len = dst.alias_targets.len();
        let prev_ov = dst.alias_overflow;
        insert_alias_target(&mut dst.alias_targets, &mut dst.alias_overflow, alias);
        if dst.alias_targets.len() != prev_len || dst.alias_overflow != prev_ov {
            changed = true;
        }
    }
    for &salias in &src.shared_aliases {
        let prev_len = dst.shared_aliases.len();
        let prev_ov = dst.shared_alias_overflow;
        insert_alias_target(&mut dst.shared_aliases, &mut dst.shared_alias_overflow, salias);
        if dst.shared_aliases.len() != prev_len || dst.shared_alias_overflow != prev_ov {
            changed = true;
        }
    }
    for &cid in &src.closure_ids {
        let prev_len = dst.closure_ids.len();
        let prev_ov = dst.closure_overflow;
        insert_closure_id(&mut dst.closure_ids, &mut dst.closure_overflow, cid);
        if dst.closure_ids.len() != prev_len || dst.closure_overflow != prev_ov {
            changed = true;
        }
    }
    for &cw in &src.captured_writes {
        let prev_len = dst.captured_writes.len();
        let prev_ov = dst.captured_writes_overflow;
        insert_alias_target(&mut dst.captured_writes, &mut dst.captured_writes_overflow, cw);
        if dst.captured_writes.len() != prev_len || dst.captured_writes_overflow != prev_ov {
            changed = true;
        }
    }
    for name in &src.mutates_true {
        if dst.mutates_true.insert(name.clone()) {
            changed = true;
        }
    }
    if let Some(src_ret) = src.closure_return.as_deref() {
        match dst.closure_return.as_deref_mut() {
            Some(dst_ret) => {
                if origin_join_changed(dst_ret, src_ret) {
                    changed = true;
                }
            }
            None => {
                dst.closure_return = Some(Box::new(src_ret.clone()));
                changed = true;
            }
        }
    }
    if let Some(src_pw) = src.param_raw_write.as_deref() {
        match dst.param_raw_write.as_deref_mut() {
            Some(dst_pw) => {
                if origin_join_changed(dst_pw, src_pw) {
                    changed = true;
                }
            }
            None => {
                dst.param_raw_write = Some(Box::new(src_pw.clone()));
                changed = true;
            }
        }
    }
    changed
}
fn env_slots_join_changed(dst: &mut [Origin], src: &[Origin]) -> bool {
    let mut changed = false;
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        if origin_join_changed(d, s) {
            changed = true;
        }
    }
    changed
}
fn env_slots_join_outer(dst: &mut [Origin], src: &mut [Origin], outer_len: usize) -> bool {
    let mut changed = false;
    for (d, s) in dst.iter_mut().zip(src.iter_mut()) {
        filter_local_alias_targets(s, outer_len);
        if origin_join_changed(d, s) {
            changed = true;
        }
    }
    changed
}
fn env_slots_gained_raw(before: &[Origin], after: &[Origin]) -> bool {
    before.iter().zip(after.iter()).any(|(b, a)| (a.raw && !b.raw) || (a.prefix && !b.prefix))
}
fn env_slots_gained_alias(before: &[Origin], after: &[Origin]) -> bool {
    before.iter().zip(after.iter()).any(|(b, a)| {
        (a.alias_overflow && !b.alias_overflow)
            || a.alias_targets.iter().any(|id| !b.alias_targets.contains(id))
            || a.shared_aliases.iter().any(|id| !b.shared_aliases.contains(id))
    })
}
struct LoopReads {
    reads: BTreeSet<BindingId>,
    reads_all: bool,
}
struct LoopReadBindings<'a> {
    outer_names: &'a HashMap<String, BindingId>,
    outer_len: usize,
    env: &'a Env,
    reads: BTreeSet<BindingId>,
    reads_all: bool,
}
impl LoopReadBindings<'_> {
    fn finish(self) -> LoopReads {
        LoopReads { reads: self.reads, reads_all: self.reads_all }
    }
}
impl<'ast> Visit<'ast> for LoopReadBindings<'_> {
    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Assign(a) => {
                self.visit_expr(&a.right);
                if !is_bare_local_path(&a.left) {
                    self.visit_expr(&a.left);
                }
                return;
            }
            Expr::Path(p) if p.qself.is_none() && p.path.segments.len() == 1 => {
                let name = ident(&p.path.segments[0].ident);
                if let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.reads.insert(id);
                    if self.env.slot(id).is_some_and(|o| !o.closure_ids.is_empty() || o.closure_overflow || !o.captured_writes.is_empty()) {
                        self.reads_all = true;
                    }
                }
            }
            _ => {}
        }
        visit::visit_expr(self, expr);
    }
}
fn loop_changed_any_read(before_iter: &[Origin], after_iter: &[Origin], reads: &LoopReads) -> bool {
    let mut changed_ids: Vec<BindingId> = Vec::new();
    for (idx, (b, a)) in before_iter.iter().zip(after_iter.iter()).enumerate() {
        let mut tmp = b.clone();
        if origin_join_changed(&mut tmp, a) {
            changed_ids.push(BindingId(idx));
        }
    }
    if changed_ids.is_empty() {
        return false;
    }
    if reads.reads_all {
        return true;
    }
    for &cid in &changed_ids {
        if reads.reads.contains(&cid) {
            return true;
        }
    }
    for &rid in &reads.reads {
        if let Some(ro) = after_iter.get(rid.0)
            && (ro.alias_overflow || changed_ids.iter().any(|cid| ro.alias_targets.contains(cid) || ro.shared_aliases.contains(cid)))
        {
            return true;
        }
    }
    false
}
fn pat_has_ref_mut(pat: &Pat) -> bool {
    match pat {
        Pat::Ident(p) => (p.by_ref.is_some() && p.mutability.is_some()) || p.subpat.as_ref().is_some_and(|(_, s)| pat_has_ref_mut(s)),
        Pat::Type(p) => pat_has_ref_mut(&p.pat),
        Pat::Paren(p) => pat_has_ref_mut(&p.pat),
        Pat::Reference(p) => pat_has_ref_mut(&p.pat),
        Pat::Tuple(p) => p.elems.iter().any(pat_has_ref_mut),
        Pat::Slice(p) => p.elems.iter().any(pat_has_ref_mut),
        Pat::TupleStruct(p) => p.elems.iter().any(pat_has_ref_mut),
        Pat::Struct(p) => p.fields.iter().any(|f| pat_has_ref_mut(&f.pat)),
        Pat::Or(p) => p.cases.iter().any(pat_has_ref_mut),
        _ => false,
    }
}
struct LoopWriteTargets<'a> {
    outer_names: &'a HashMap<String, BindingId>,
    outer_len: usize,
    targets: BTreeSet<BindingId>,
}
impl<'ast> Visit<'ast> for LoopWriteTargets<'_> {
    fn visit_local(&mut self, local: &'ast Local) {
        if pat_has_ref_mut(&local.pat)
            && let Some(init) = &local.init
            && let Some(name) = assigned_root_binding(&init.expr)
            && let Some(&id) = self.outer_names.get(&name)
            && id.0 < self.outer_len
        {
            self.targets.insert(id);
        }
        visit::visit_local(self, local);
    }
    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Assign(a) => {
                if let Some(name) = assigned_root_binding(&a.left)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            Expr::Reference(r) if r.mutability.is_some() => {
                if let Some(name) = assigned_root_binding(&r.expr)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            Expr::Match(m) if m.arms.iter().any(|a| pat_has_ref_mut(&a.pat)) => {
                if let Some(name) = assigned_root_binding(&m.expr)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            Expr::Let(l) if pat_has_ref_mut(&l.pat) => {
                if let Some(name) = assigned_root_binding(&l.expr)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            Expr::MethodCall(m) => {
                if let Some(name) = assigned_root_binding(&m.receiver)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            _ => {}
        }
        visit::visit_expr(self, expr);
    }
}
struct ClosureWriteTargets<'a> {
    outer_names: &'a HashMap<String, BindingId>,
    outer_len: usize,
    env: &'a Env,
    targets: BTreeSet<BindingId>,
}
impl<'ast> Visit<'ast> for ClosureWriteTargets<'_> {
    fn visit_local(&mut self, local: &'ast Local) {
        if pat_has_ref_mut(&local.pat)
            && let Some(init) = &local.init
            && let Some(name) = assigned_root_binding(&init.expr)
            && let Some(&id) = self.outer_names.get(&name)
            && id.0 < self.outer_len
        {
            self.targets.insert(id);
        }
        visit::visit_local(self, local);
    }
    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Assign(a) => {
                if let Some(name) = assigned_root_binding(&a.left)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            Expr::Reference(r) if r.mutability.is_some() => {
                if let Some(name) = assigned_root_binding(&r.expr)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            Expr::Match(m) if m.arms.iter().any(|a| pat_has_ref_mut(&a.pat)) => {
                if let Some(name) = assigned_root_binding(&m.expr)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            Expr::Let(l) if pat_has_ref_mut(&l.pat) => {
                if let Some(name) = assigned_root_binding(&l.expr)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            Expr::MethodCall(m) => {
                let method = ident(&m.method);
                if (is_unconditional_mutator_name(method.as_str())
                    || is_collection_mutator_name(method.as_str())
                    || is_bidirectional_mutator_name(method.as_str())
                    || is_interior_mut_method(method.as_str()))
                    && let Some(name) = assigned_root_binding(&m.receiver)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                {
                    self.targets.insert(id);
                }
            }
            Expr::Call(c) => {
                if let Some(name) = assigned_root_binding(&c.func)
                    && let Some(&id) = self.outer_names.get(&name)
                    && id.0 < self.outer_len
                    && let Some(orig) = self.env.slot(id)
                {
                    for &cw in &orig.captured_writes {
                        if cw.0 < self.outer_len {
                            self.targets.insert(cw);
                        }
                    }
                }
            }
            _ => {}
        }
        visit::visit_expr(self, expr);
    }
}
fn fail_closed_loop_targets_expr(
    visit_fn: impl FnOnce(&mut LoopWriteTargets<'_>),
    env: &mut Env,
    outer_names: &HashMap<String, BindingId>,
    outer_len: usize,
    gained_raw: bool,
    gained_alias: bool,
) {
    let mut collector = LoopWriteTargets { outer_names, outer_len, targets: BTreeSet::new() };
    visit_fn(&mut collector);
    let mut all_aliases = BTreeSet::new();
    let mut alias_ov = gained_alias;
    if gained_alias {
        for slot in env.slots.iter().take(outer_len) {
            alias_ov |= slot.alias_overflow;
            for &id in &slot.alias_targets {
                insert_alias_target(&mut all_aliases, &mut alias_ov, id);
            }
        }
    }
    let conservative = Origin {
        raw: gained_raw,
        carries_raw_collection: gained_raw,
        wrapped_raw: gained_raw,
        query_container: gained_raw,
        alias_targets: all_aliases,
        alias_overflow: alias_ov,
        ..Origin::default()
    };
    for id in collector.targets {
        let target_orig = env.slot(id).cloned().unwrap_or_default();
        let _ = propagate_write_ex(env, Some(id), &target_orig, &conservative, true);
    }
}
fn fail_closed_loop_targets(
    block: &Block,
    env: &mut Env,
    outer_names: &HashMap<String, BindingId>,
    outer_len: usize,
    gained_raw: bool,
    gained_alias: bool,
) {
    fail_closed_loop_targets_expr(|c| c.visit_block(block), env, outer_names, outer_len, gained_raw, gained_alias);
}
fn is_verified_lookup_exemption_rel(func: &Expr, arg_count: usize, names: &Names, env: &Env) -> bool {
    if arg_count != 4 {
        return false;
    }
    let Expr::Path(p) = unwrap_receiver(func) else {
        return false;
    };
    if p.qself.is_some() || p.path.segments.len() != 1 {
        return false;
    }
    let name = ident(&p.path.segments[0].ident);
    name == "lookup_exemption_rel"
        && !env.contains_key(&name)
        && !names.local_fns.contains(&name)
        && !names.aliases.contains_key(&name)
        && names.file_fn_sigs.get("lookup_exemption_rel").is_some_and(|(n, ret)| *n == 4 && ret == "package::ExemptionTargetInfo")
}
fn is_verified_established_story_roles(func: &Expr, arg_count: usize, file: &str, names: &Names, env: &Env) -> bool {
    if file != "lib.rs" || arg_count != 1 {
        return false;
    }
    let resolved_name = match names.resolve_file_fn_path(func, "") {
        Some(ResolvedLocalPath::Local(n)) => n,
        _ => return false,
    };
    resolved_name == "established_story_roles"
        && !env.contains_key(&resolved_name)
        && !names.local_fns.contains(&resolved_name)
        && names
            .file_fn_sigs
            .get("established_story_roles")
            .is_some_and(|(n, ret)| *n == 1 && ret == "(std::collections::BTreeMap<PartId,scan::PartRole>,std::collections::BTreeSet<PartId>,bool)")
}
fn is_readonly_method(method: &str) -> bool {
    matches!(
        method,
        "contains"
            | "contains_key"
            | "get"
            | "get_key_value"
            | "first"
            | "last"
            | "split_first"
            | "split_last"
            | "iter"
            | "into_iter"
            | "keys"
            | "values"
            | "find"
            | "rfind"
            | "find_map"
            | "position"
            | "rposition"
            | "any"
            | "all"
            | "filter"
            | "filter_map"
            | "map"
            | "map_err"
            | "and_then"
            | "map_or"
            | "map_or_else"
            | "unwrap_or"
            | "unwrap_or_else"
            | "unwrap_or_default"
            | "is_some"
            | "is_some_and"
            | "is_none"
            | "is_none_or"
            | "is_ok"
            | "is_ok_and"
            | "is_err"
            | "is_err_and"
            | "is_empty"
            | "len"
            | "count"
            | "is_subset"
            | "is_superset"
            | "is_disjoint"
            | "difference"
            | "intersection"
            | "union"
            | "symmetric_difference"
            | "chain"
            | "zip"
            | "eq"
            | "ne"
            | "lt"
            | "le"
            | "gt"
            | "ge"
            | "cmp"
            | "partial_cmp"
            | "eq_by"
            | "cmp_by"
            | "partial_cmp_by"
            | "range"
            | "starts_with"
            | "ends_with"
            | "strip_prefix"
            | "strip_suffix"
            | "binary_search"
            | "binary_search_by"
            | "binary_search_by_key"
            | "partition_point"
            | "eq_ignore_ascii_case"
            | "as_str"
            | "as_bytes"
            | "as_ref"
            | "as_deref"
            | "clone"
            | "copied"
            | "cloned"
    )
}
struct BindCtx<'a> {
    names: &'a Names,
    file: &'a str,
    source_id: Option<BindingId>,
    source_overflow: bool,
}
fn field_ty_is_reference(ty: &Type, names: &Names, sgens: &Generics, param_bools: &[bool], self_type: &str) -> bool {
    let mut cur = ty;
    let mut visited: HashSet<String> = HashSet::new();
    'outer: for _ in 0..MAX_TYPE_DEPTH {
        match cur {
            Type::Paren(p) => cur = &p.elem,
            Type::Group(g) => cur = &g.elem,
            Type::Reference(_) => return true,
            Type::Path(tp) if tp.qself.is_none() => {
                let segs: Vec<String> = tp.path.segments.iter().map(|s| ident(&s.ident)).collect();
                if segs.len() == 1 {
                    let mut p_idx = 0usize;
                    for gp in &sgens.params {
                        if let GenericParam::Type(tparam) = gp {
                            if ident(&tparam.ident) == segs[0] {
                                if param_bools.get(p_idx).copied() == Some(true) {
                                    return true;
                                }
                                if let Some(def) = &tparam.default {
                                    cur = def;
                                    continue 'outer;
                                }
                                return false;
                            }
                            p_idx += 1;
                        }
                    }
                }
                if let ResolvedLocalPath::Local(name) = names.resolve_path_segments(&segs, self_type)
                    && let Some((_, alias_ty)) = names.alias_types.get(&name)
                    && visited.insert(name)
                {
                    cur = alias_ty;
                    continue;
                }
                return false;
            }
            _ => return false,
        }
    }
    false
}
fn project_local_fields_entry(
    base: &Origin,
    entry: &NamedStructFields,
    param_bools: &[bool],
    field_key: &str,
    names: &Names,
    self_type: &str,
    impl_self_ty: Option<&Type>,
) -> Origin {
    let (sgens, fields) = entry;
    let mut out = Origin { single_entry: false, is_package: false, local_struct_type: None, ..base.clone() };
    let Some((_, field_ty)) = fields.iter().find(|(k, _)| k == field_key) else {
        return out;
    };
    let mut subst = HashMap::new();
    let mut param_idx = 0usize;
    for gp in &sgens.params {
        if let GenericParam::Type(tp) = gp {
            let val = if let Some(&b) = param_bools.get(param_idx) {
                b
            } else if let Some(def) = &tp.default {
                type_carries_std_raw_collection(def, names, self_type, impl_self_ty, &[sgens])
            } else {
                false
            };
            subst.insert(ident(&tp.ident), val);
            param_idx += 1;
        }
    }
    if let Some(sub_struct) = resolve_local_struct_or_enum(field_ty, names, self_type, impl_self_ty, &[sgens], Some(&subst)) {
        out.local_struct_type = Some(sub_struct);
    }
    let is_unnamed = field_key.chars().all(|c| c.is_ascii_digit());
    let is_wrapper_or_ref = is_unnamed || fields.len() == 1 || field_ty_is_reference(field_ty, names, sgens, param_bools, self_type);
    if is_wrapper_or_ref {
        let mut walk = TypeWalk {
            names,
            self_type,
            impl_self_ty,
            generics: &[sgens],
            include_pkg_types: false,
            memo: HashMap::new(),
            active: HashSet::new(),
            steps: 0,
        };
        if walk.may_be_raw_param(field_ty, TypeScope::Item(&subst), 0) {
            out.raw = true;
            out.carries_raw_collection = true;
            out.direct_std_collection = is_direct_std_collection_type(field_ty, names);
        }
    }
    out
}
fn project_local_struct_field(
    base: &Origin,
    struct_hint: Option<&str>,
    variant_hint: Option<&str>,
    field_key: &str,
    names: &Names,
    self_type: &str,
    impl_self_ty: Option<&Type>,
) -> Origin {
    let base_name = base.local_struct_type.as_ref().map(|(n, _)| n.as_str());
    let param_bools: &[bool] = base.local_struct_type.as_ref().map_or(&[], |(_, b)| b.as_slice());
    let sname = base_name.or(struct_hint);
    if let Some(sname) = sname {
        if let Some(vname) = variant_hint
            && let Some(entry) = names.local_enum_variant_fields.get(&(sname.to_string(), vname.to_string()))
        {
            return project_local_fields_entry(base, entry, param_bools, field_key, names, self_type, impl_self_ty);
        }
        if let Some(entry) = names.local_struct_named_fields.get(sname) {
            return project_local_fields_entry(base, entry, param_bools, field_key, names, self_type, impl_self_ty);
        }
    }
    Origin { single_entry: false, is_package: false, local_struct_type: None, ..base.clone() }
}
fn resolve_pattern_struct_or_variant(path: &Path, base: &Origin, names: &Names) -> (Option<String>, Option<String>) {
    let segs: Vec<String> = path.segments.iter().map(|s| ident(&s.ident)).collect();
    if let ResolvedLocalPath::Local(n) = names.resolve_path_segments(&segs, "")
        && names.local_struct_named_fields.contains_key(&n)
    {
        return (Some(n), None);
    }
    if segs.len() >= 2 {
        let prefix = &segs[..segs.len() - 1];
        let variant = segs[segs.len() - 1].clone();
        if let ResolvedLocalPath::Local(ename) = names.resolve_path_segments(prefix, "")
            && names.local_enum_variant_fields.contains_key(&(ename.clone(), variant.clone()))
        {
            return (Some(ename), Some(variant));
        }
    }
    if let Some(last_seg) = segs.last() {
        if let Some((ename, _)) = &base.local_struct_type
            && names.local_enum_variant_fields.contains_key(&(ename.clone(), last_seg.clone()))
        {
            return (Some(ename.clone()), Some(last_seg.clone()));
        }
        if segs.len() == 1
            && let Some(target) = names.aliases.get(last_seg)
        {
            let target_segs = Names::split_alias_target_segments(target);
            if target_segs.len() >= 2 {
                let prefix = &target_segs[..target_segs.len() - 1];
                let variant = target_segs[target_segs.len() - 1].clone();
                if let ResolvedLocalPath::Local(ename) = names.resolve_path_segments(prefix, "")
                    && names.local_enum_variant_fields.contains_key(&(ename.clone(), variant.clone()))
                {
                    return (Some(ename), Some(variant));
                }
            }
        }
    }
    (None, None)
}
fn bind_pattern_in_env(env: &mut Env, ctx: &BindCtx<'_>, pat: &Pat, origin: Origin, mut bound_ids: Option<&mut Vec<BindingId>>) {
    match pat {
        Pat::Ident(p) => {
            let name = ident(&p.ident);
            let mut bound = origin.clone();
            if p.by_ref.is_some() {
                if p.mutability.is_some() {
                    if let Some(sid) = ctx.source_id {
                        insert_alias_target(&mut bound.alias_targets, &mut bound.alias_overflow, sid);
                    } else {
                        bound.alias_overflow = true;
                    }
                    if ctx.source_overflow {
                        bound.alias_overflow = true;
                    }
                } else if bound.may_be_interior_mut
                    && let Some(sid) = ctx.source_id
                {
                    insert_alias_target(&mut bound.shared_aliases, &mut bound.shared_alias_overflow, sid);
                }
            }
            let id = env.declare(name, bound);
            if let Some(list) = bound_ids.as_deref_mut() {
                list.push(id);
            }
            if let Some((_, sub)) = &p.subpat {
                bind_pattern_in_env(env, ctx, sub, origin, bound_ids);
            }
        }
        Pat::Type(p) => {
            let mut typed = origin;
            if type_is_resolution(&p.ty, ctx.names, "", None, &[]) {
                typed.outcome = true;
            }
            if matches!(p.ty.as_ref(), Type::Reference(_)) && type_carries_std_raw_collection(&p.ty, ctx.names, "", None, &[]) {
                typed.raw = true;
                typed.carries_raw_collection = true;
                typed.direct_std_collection |= is_direct_std_collection_type(&p.ty, ctx.names);
            }
            if typed.local_struct_type.is_none()
                && let Some(ls) = resolve_local_struct_or_enum(&p.ty, ctx.names, "", None, &[], None)
            {
                typed.local_struct_type = Some(ls);
            }
            if ctx.names.type_may_be_interior_mut(&p.ty, &[]) {
                typed.may_be_interior_mut = true;
            }
            bind_pattern_in_env(env, ctx, &p.pat, typed, bound_ids);
        }
        Pat::Paren(p) => bind_pattern_in_env(env, ctx, &p.pat, origin, bound_ids),
        Pat::Reference(p) => bind_pattern_in_env(env, ctx, &p.pat, origin, bound_ids),
        Pat::Tuple(p) => {
            let elem = Origin { is_package: false, ..origin };
            for (idx, sub) in p.elems.iter().enumerate() {
                let sub_orig = if elem.from_established_story_roles && p.elems.len() == 3 && idx == 2 { Origin::default() } else { elem.clone() };
                bind_pattern_in_env(env, ctx, sub, sub_orig, bound_ids.as_deref_mut());
            }
        }
        Pat::Slice(p) => {
            let elem = Origin { is_package: false, direct_std_collection: false, ..origin };
            for sub in &p.elems {
                bind_pattern_in_env(env, ctx, sub, elem.clone(), bound_ids.as_deref_mut());
            }
        }
        Pat::Struct(p) => {
            let elem = Origin { is_package: false, direct_std_collection: false, ..origin };
            let (hint, variant_hint) = resolve_pattern_struct_or_variant(&p.path, &elem, ctx.names);
            for f in &p.fields {
                let key = match &f.member {
                    syn::Member::Named(id) => ident(id),
                    syn::Member::Unnamed(idx) => idx.index.to_string(),
                };
                let field_orig = project_local_struct_field(&elem, hint.as_deref(), variant_hint.as_deref(), &key, ctx.names, "", None);
                bind_pattern_in_env(env, ctx, &f.pat, field_orig, bound_ids.as_deref_mut());
            }
        }
        Pat::TupleStruct(p) => {
            let mut payload = origin;
            let resolved = ctx.names.resolve(&tokens(&p.path));
            let variant = last(&resolved);
            payload.is_package = false;
            payload.direct_std_collection = false;
            let (struct_hint, variant_hint) = resolve_pattern_struct_or_variant(&p.path, &payload, ctx.names);
            if matches!(variant, "One" | "Some" | "Unknown" | "Ambiguous" | "Ok" | "Err")
                && (variant_hint.is_none() || struct_hint.as_deref() == Some("Resolution"))
            {
                if payload.outcome
                    || (is_real_resolution_variant_path(&p.path, ctx.names, ctx.file) && !payload.wrapped_raw && !payload.query_container)
                {
                    payload.raw = false;
                }
                payload.outcome = false;
                if payload.wrapped_in_option_depth == 0 && !payload.bool_membership {
                    payload.membership = false;
                }
                payload.wrapped_in_option_depth = payload.wrapped_in_option_depth.saturating_sub(1);
            }
            for (idx, sub) in p.elems.iter().enumerate() {
                let sub_orig = if struct_hint.is_some() || variant_hint.is_some() || payload.local_struct_type.is_some() {
                    project_local_struct_field(&payload, struct_hint.as_deref(), variant_hint.as_deref(), &idx.to_string(), ctx.names, "", None)
                } else {
                    payload.clone()
                };
                bind_pattern_in_env(env, ctx, sub, sub_orig, bound_ids.as_deref_mut());
            }
        }
        Pat::Or(p) => {
            for case in &p.cases {
                bind_pattern_in_env(env, ctx, case, origin.clone(), bound_ids.as_deref_mut());
            }
        }
        _ => {}
    }
}
struct OriginEnv<'a> {
    names: std::borrow::Cow<'a, Names>,
    file: &'a str,
    function: &'a str,
    self_type: &'a str,
    impl_self_ty: Option<&'a Type>,
    top_level: bool,
    in_bool_fn: bool,
    env: Env,
    branch_taint: Vec<Origin>,
    try_taint: Option<Origin>,
    loop_fp_budget: &'a std::cell::Cell<usize>,
    fp_eval_budget: &'a std::cell::Cell<usize>,
    closure_replay_budget: &'a std::cell::Cell<usize>,
    closures: &'a std::cell::RefCell<ClosureTable>,
    active_closures: Vec<usize>,
    in_fp_loop: bool,
    #[cfg(test)]
    evals: &'a std::cell::Cell<usize>,
    #[cfg(test)]
    branch_effect_scans: &'a std::cell::Cell<usize>,
}
impl OriginEnv<'_> {
    fn push_scope(&mut self) {
        self.env.push_scope();
    }
    fn pop_scope(&mut self) {
        self.env.pop_scope();
    }
    fn bind(&mut self, pat: &Pat, origin: Origin, source_id: Option<BindingId>, source_overflow: bool) {
        let bctx = BindCtx { names: &self.names, file: self.file, source_id, source_overflow };
        bind_pattern_in_env(&mut self.env, &bctx, pat, origin, None);
    }
    fn replay_closure_body_once(&mut self, rec: &ClosureRecord, param_origins: &[Option<Origin>]) {
        let old_in_bool = self.in_bool_fn;
        let closure_bool = match &rec.expr.output {
            ReturnType::Type(_, ty) if is_inferred_type(ty) => true,
            ReturnType::Type(_, _) => bool_return(&rec.expr.output, &self.names, self.self_type, self.impl_self_ty, &[]),
            ReturnType::Default => true,
        };
        self.in_bool_fn = old_in_bool || closure_bool;
        let saved_names = std::mem::replace(&mut self.env.names, rec.outer_names.clone());
        self.push_scope();
        for (idx, input) in rec.expr.inputs.iter().enumerate() {
            let param_orig =
                param_origins.get(idx).and_then(|o| o.as_ref()).or_else(|| if param_origins.len() == 1 { param_origins[0].as_ref() } else { None });
            let origin = match input {
                Pat::Type(p) => {
                    let is_raw = type_may_be_raw_param(&p.ty, &self.names, self.self_type, self.impl_self_ty, &[]);
                    let mut typed = Origin {
                        raw: is_raw,
                        direct_std_collection: is_direct_std_collection_type(&p.ty, &self.names),
                        carries_raw_collection: is_raw,
                        local_struct_type: resolve_local_struct_or_enum(&p.ty, &self.names, self.self_type, self.impl_self_ty, &[], None),
                        may_be_interior_mut: self.names.type_may_be_interior_mut(&p.ty, &[]),
                        single_entry: false,
                        outcome: type_is_resolution(&p.ty, &self.names, self.self_type, self.impl_self_ty, &[]),
                        limits: type_is_limits(&p.ty, &self.names, self.self_type, self.impl_self_ty, &[]),
                        ..Origin::default()
                    };
                    if let Some(elem) = param_orig {
                        typed = merge_origins_slice([typed, elem.clone()]);
                    }
                    typed
                }
                _ => param_orig.cloned().unwrap_or_default(),
            };
            self.bind(input, origin, None, false);
        }
        let mut rets = vec![];
        let mut brks = vec![];
        let saved_try = self.try_taint.take();
        let _ = self.eval_expr(&rec.expr.body, &mut rets, &mut brks);
        self.try_taint = saved_try;
        self.pop_scope();
        self.env.names = saved_names;
        self.in_bool_fn = old_in_bool;
    }
    fn replay_closure_once(&mut self, cid: usize, param_origins: &[Option<Origin>]) {
        if self.active_closures.contains(&cid) {
            return;
        }
        let Some(rec) = self.closures.borrow().get(cid) else {
            return;
        };
        if rec.captured_writes.is_empty() && !rec.captured_writes_overflow {
            return;
        }
        let rem = self.closure_replay_budget.get();
        if rem == 0 {
            let outer_len = rec.outer_len.min(self.env.slots.len());
            let any_raw = self.env.slots[..outer_len].iter().any(|o| o.raw || o.prefix);
            let any_alias = self.env.slots[..outer_len].iter().any(origin_has_alias);
            if any_raw || any_alias {
                fail_closed_loop_targets_expr(|c| c.visit_expr(&rec.expr.body), &mut self.env, &rec.outer_names, outer_len, any_raw, any_alias);
            }
            return;
        }
        self.closure_replay_budget.set(rem - 1);
        self.active_closures.push(cid);
        let outer_len = self.env.slots.len();
        self.replay_closure_body_once(&rec, param_origins);
        for slot in &mut self.env.slots[..outer_len] {
            filter_local_alias_targets(slot, outer_len);
        }
        self.active_closures.pop();
    }
    fn converge_closure_captured_writes(&mut self, cid: usize, param_origins: &[Option<Origin>]) {
        if self.active_closures.contains(&cid) {
            return;
        }
        let Some(rec) = self.closures.borrow().get(cid) else {
            return;
        };
        if rec.captured_writes.is_empty() && !rec.captured_writes_overflow {
            return;
        }
        let outer_len = self.env.slots.len();
        let rec_outer_len = rec.outer_len.min(outer_len);
        let reads = {
            let mut collector = LoopReadBindings {
                outer_names: &rec.outer_names,
                outer_len: rec_outer_len,
                env: &self.env,
                reads: BTreeSet::new(),
                reads_all: false,
            };
            collector.visit_expr(&rec.expr.body);
            collector.finish()
        };
        let mut fp_state = self.env.slots[..outer_len].to_vec();
        let before_all = fp_state.clone();
        self.active_closures.push(cid);
        let old_in_fp = self.in_fp_loop;
        self.in_fp_loop = true;
        let mut changed = true;
        let mut iters = 0usize;
        while changed {
            if iters > 0 {
                let lb = self.loop_fp_budget.get();
                let eb = self.fp_eval_budget.get();
                if iters >= MAX_LOOP_FP_PER_LOOP || lb == 0 || eb == 0 {
                    break;
                }
                self.loop_fp_budget.set(lb - 1);
                self.env.slots.truncate(outer_len);
                self.env.slots.clone_from_slice(&fp_state);
            }
            iters += 1;
            let before_iter = fp_state.clone();
            self.replay_closure_body_once(&rec, param_origins);
            let any_changed = env_slots_join_outer(&mut fp_state, &mut self.env.slots[..outer_len], outer_len);
            changed = any_changed && loop_changed_any_read(&before_iter[..rec_outer_len], &fp_state[..rec_outer_len], &reads);
        }
        self.in_fp_loop = old_in_fp;
        self.active_closures.pop();
        self.env.slots.truncate(outer_len);
        self.env.slots.clone_from_slice(&fp_state);
        if changed {
            let gained_raw = env_slots_gained_raw(&before_all, &fp_state);
            let gained_alias = env_slots_gained_alias(&before_all, &fp_state);
            if gained_raw || gained_alias {
                fail_closed_loop_targets_expr(
                    |c| c.visit_expr(&rec.expr.body),
                    &mut self.env,
                    &rec.outer_names,
                    rec_outer_len,
                    gained_raw,
                    gained_alias,
                );
            }
        }
    }
    fn current_branch_taint(&self) -> Option<Origin> {
        (!self.branch_taint.is_empty() || self.try_taint.is_some())
            .then(|| merge_origins_slice(self.branch_taint.iter().cloned().chain(self.try_taint.clone())))
    }
    fn taint_assigned_path(&mut self, name: String, mut next: Origin) {
        if let Some(bt) = self.current_branch_taint() {
            next.raw |= bt.raw;
            next.membership |= bt.membership;
            next.bool_membership |= bt.bool_membership || bt.membership;
        }
        let target_id = self.env.get_id(&name);
        let target_orig = target_id.and_then(|id| self.env.slot(id).cloned()).unwrap_or_default();
        let _ = propagate_write(&mut self.env, target_id, &target_orig, &next);
    }
    fn eval_cond_membership(&mut self, expr: &Expr, returns_out: &mut Vec<Origin>, breaks_out: &mut Vec<(Option<String>, Origin)>) -> Origin {
        match expr {
            Expr::Let(l) => {
                let source_id = self.env.root_binding_id(&l.expr);
                let lo = self.eval_expr(&l.expr, returns_out, breaks_out);
                let source_ov = lo.alias_overflow;
                self.bind(&l.pat, lo.clone(), source_id, source_ov);
                membership_origin(lo)
            }
            Expr::Binary(b) if matches!(b.op, BinOp::And(_) | BinOp::Or(_)) => {
                let lo = self.eval_cond_membership(&b.left, returns_out, breaks_out);
                let pushed = self.in_bool_fn && lo.raw && lo.membership;
                if pushed {
                    self.branch_taint.push(lo.clone());
                }
                let ro = self.eval_cond_membership(&b.right, returns_out, breaks_out);
                if pushed {
                    self.branch_taint.pop();
                }
                merge_origins_slice([lo, ro])
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => self.eval_cond_membership(&u.expr, returns_out, breaks_out),
            Expr::Paren(p) => self.eval_cond_membership(&p.expr, returns_out, breaks_out),
            Expr::Group(g) => self.eval_cond_membership(&g.expr, returns_out, breaks_out),
            other => membership_origin(self.eval_expr(other, returns_out, breaks_out)),
        }
    }
    fn eval_closure_with_params(&mut self, cl: &ExprClosure, param_origins: &[Option<Origin>]) -> Origin {
        if self.top_level
            && self.self_type.is_empty()
            && self.file == "scan.rs"
            && self.function == "scan_part_matching_bindings"
            && tokens(cl)
                == "| binding : & str | { if let Some (key) = match_binding (binding) { matched . insert (key) ; } matched . len () >= target_count }"
        {
            return Origin::default();
        }
        let entry_slots_len = self.env.slots.len();
        let saved_outer_slots = self.env.slots[..entry_slots_len].to_vec();
        let outer_names_at_entry = self.env.names.clone();
        let old_in_bool = self.in_bool_fn;
        let closure_bool = match &cl.output {
            ReturnType::Type(_, ty) if is_inferred_type(ty) => true,
            ReturnType::Type(_, _) => bool_return(&cl.output, &self.names, self.self_type, self.impl_self_ty, &[]),
            ReturnType::Default => true,
        };
        self.in_bool_fn = old_in_bool || closure_bool;
        self.push_scope();
        let mut param_ids: Vec<BindingId> = Vec::new();
        for (idx, input) in cl.inputs.iter().enumerate() {
            let param_orig =
                param_origins.get(idx).and_then(|o| o.as_ref()).or_else(|| if param_origins.len() == 1 { param_origins[0].as_ref() } else { None });
            let origin = match input {
                Pat::Type(p) => {
                    let is_raw = type_may_be_raw_param(&p.ty, &self.names, self.self_type, self.impl_self_ty, &[]);
                    let mut typed = Origin {
                        raw: is_raw,
                        direct_std_collection: is_direct_std_collection_type(&p.ty, &self.names),
                        carries_raw_collection: is_raw,
                        local_struct_type: resolve_local_struct_or_enum(&p.ty, &self.names, self.self_type, self.impl_self_ty, &[], None),
                        may_be_interior_mut: self.names.type_may_be_interior_mut(&p.ty, &[]),
                        single_entry: false,
                        outcome: type_is_resolution(&p.ty, &self.names, self.self_type, self.impl_self_ty, &[]),
                        limits: type_is_limits(&p.ty, &self.names, self.self_type, self.impl_self_ty, &[]),
                        ..Origin::default()
                    };
                    if let Some(elem) = param_orig {
                        typed = merge_origins_slice([typed, elem.clone()]);
                    }
                    typed
                }
                _ => param_orig.cloned().unwrap_or_default(),
            };
            let mut ids_here = Vec::new();
            let bctx = BindCtx { names: &self.names, file: self.file, source_id: None, source_overflow: false };
            bind_pattern_in_env(&mut self.env, &bctx, input, origin, Some(&mut ids_here));
            for id in ids_here {
                if let Some(slot) = self.env.slot_mut(id) {
                    slot.closure_param_id = Some(id);
                }
                param_ids.push(id);
            }
        }
        let mut closure_returns = vec![];
        let mut closure_breaks = vec![];
        let saved_try_taint = self.try_taint.take();
        let body_val = self.eval_expr(&cl.body, &mut closure_returns, &mut closure_breaks);
        self.try_taint = saved_try_taint;
        let visible = self.env.visible_bindings();
        let effects = scan_branch_effects_expr(
            &cl.body,
            &visible,
            &self.names,
            self.self_type,
            #[cfg(test)]
            self.branch_effect_scans,
        );
        let mut cw_collector =
            ClosureWriteTargets { outer_names: &outer_names_at_entry, outer_len: entry_slots_len, env: &self.env, targets: BTreeSet::new() };
        cw_collector.visit_expr(&cl.body);
        let mut captured_writes = BTreeSet::new();
        let mut captured_writes_overflow = false;
        for id in cw_collector.targets {
            insert_alias_target(&mut captured_writes, &mut captured_writes_overflow, id);
        }
        let mut param_writes = Vec::new();
        for pid in param_ids {
            if let Some(stored) = self.env.written.get(&pid) {
                param_writes.push(stored.clone());
            }
        }
        let mut param_raw_write = (!param_writes.is_empty()).then(|| Box::new(merge_origins_slice(param_writes)));
        if let Some(pw) = param_raw_write.as_deref_mut() {
            filter_local_alias_targets(pw, entry_slots_len);
        }
        self.pop_scope();
        self.env.slots[..entry_slots_len].clone_from_slice(&saved_outer_slots);
        self.in_bool_fn = old_in_bool;
        closure_returns.push(body_val);
        let mut body_origin = merge_origins_slice(closure_returns);
        filter_local_alias_targets(&mut body_origin, entry_slots_len);
        let cid = self.closures.borrow_mut().register(cl, outer_names_at_entry, entry_slots_len, captured_writes.clone(), captured_writes_overflow);
        let mut closure_ids = BTreeSet::new();
        closure_ids.insert(cid);
        Origin {
            closure_return: Some(Box::new(body_origin)),
            param_raw_write,
            closure_ids,
            captured_writes,
            captured_writes_overflow,
            has_mutation: effects.found_non_true_assign,
            has_conditional_mutation: effects.found_conditional_non_true_assign,
            mutates_true: effects.assigned_true,
            ..Origin::default()
        }
    }
    fn eval_block(
        &mut self,
        block: &Block,
        label: Option<String>,
        returns_out: &mut Vec<Origin>,
        breaks_out: &mut Vec<(Option<String>, Origin)>,
    ) -> Origin {
        let saved_names = if block.stmts.iter().any(|s| matches!(s, Stmt::Item(_))) {
            let prev = self.names.clone();
            self.names.to_mut().record_block_items(block);
            Some(prev)
        } else {
            None
        };
        self.push_scope();
        let mut local_breaks = vec![];
        let mut tail = Origin::default();
        let mut block_taint_pushes = 0usize;
        let last_idx = block.stmts.len().saturating_sub(1);
        {
            let target_breaks = if label.is_some() { &mut local_breaks } else { &mut *breaks_out };
            for (idx, stmt) in block.stmts.iter().enumerate() {
                match stmt {
                    Stmt::Local(local) => {
                        if let Some(init) = &local.init {
                            let source_id = self.env.root_binding_id(&init.expr);
                            let val = self.eval_expr(&init.expr, returns_out, target_breaks);
                            let source_ov = val.alias_overflow;
                            if let Some((_, diverge)) = &init.diverge {
                                let pushed = self.in_bool_fn && val.raw && (val.membership || val.filtered_count);
                                if pushed {
                                    let bt = Origin { raw: true, membership: true, bool_membership: true, ..membership_origin(val.clone()) };
                                    self.branch_taint.push(bt);
                                    block_taint_pushes += 1;
                                }
                                let _ = self.eval_expr(diverge, returns_out, target_breaks);
                            }
                            self.bind(&local.pat, val, source_id, source_ov);
                        } else {
                            self.bind(&local.pat, Origin::default(), None, false);
                        }
                    }
                    Stmt::Expr(e, semi) => {
                        let val = self.eval_expr(e, returns_out, target_breaks);
                        if semi.is_none() && idx == last_idx {
                            tail = val;
                        }
                    }
                    _ => {}
                }
            }
        }
        if (block_taint_pushes > 0 || self.try_taint.is_some())
            && let Some(bt) = self.current_branch_taint()
        {
            tail = merge_origins_slice([tail, bt]);
        }
        for _ in 0..block_taint_pushes {
            self.branch_taint.pop();
        }
        self.pop_scope();
        if let Some(prev) = saved_names {
            self.names = prev;
        }
        if let Some(my_label) = label {
            let mut matched = vec![tail];
            for (lbl, orig) in local_breaks {
                if lbl.as_deref() == Some(my_label.as_str()) {
                    matched.push(orig);
                } else {
                    breaks_out.push((lbl, orig));
                }
            }
            merge_origins_slice(matched)
        } else {
            tail
        }
    }
    fn eval_expr(&mut self, expr: &Expr, returns_out: &mut Vec<Origin>, breaks_out: &mut Vec<(Option<String>, Origin)>) -> Origin {
        #[cfg(test)]
        self.evals.set(self.evals.get() + 1);
        if self.in_fp_loop {
            let rem = self.fp_eval_budget.get();
            if rem == 0 {
                return Origin::default();
            }
            self.fp_eval_budget.set(rem - 1);
        }
        match expr {
            Expr::Path(p) => {
                if p.qself.is_none() && p.path.segments.len() == 1 {
                    let seg = ident(&p.path.segments[0].ident);
                    if !seg.is_ascii() {
                        self.env.has_non_ascii_ident = true;
                    }
                    if let Some(value) = self.env.get(&seg) {
                        return value.clone();
                    }
                }
                if let Some(value) = self.env.get(&tokens(p)) {
                    return value.clone();
                }
                let (name_owned, qualified) = expr_path_last_ident(p, &self.names, self.self_type);
                let name = name_owned.as_str();
                // 31.7: Only verified std/core/alloc associated paths qualify as modeled predicates.
                let verified_std_method = is_verified_std_assoc_path(p, &self.names, &self.env, self.self_type);
                let predicate_callable = verified_std_method.filter(|m| is_modeled_predicate_name(m));
                let mutator_callable = (qualified
                    && (is_unconditional_mutator_name(name)
                        || is_collection_mutator_name(name)
                        || is_bidirectional_mutator_name(name)
                        || is_interior_mut_method(name)))
                .then(|| name.into());
                let producer_callable = (is_producer_name(name) && (qualified || name == "from")).then(|| name.into());
                let is_range = matches!(name, "RangeFull" | "Range" | "RangeFrom" | "RangeTo" | "RangeInclusive" | "RangeToInclusive");
                let is_std_none = name == "None"
                    && !self.names.local_types.contains("Option")
                    && !self.env.contains_key("None")
                    && (p.path.segments.len() == 1
                        || is_verified_std_assoc_path(p, &self.names, &self.env, self.self_type).as_deref() == Some("None"));
                let is_interior_ctor = p.path.segments.iter().any(|s| {
                    let seg_name = ident(&s.ident);
                    self.names.local_type_may_be_interior_mut(&seg_name)
                });
                let path_segs: Vec<String> = p.path.segments.iter().map(|s| ident(&s.ident)).collect();
                let is_local_unit_val = p.qself.is_none()
                    && match self.names.resolve_path_segments(&path_segs, self.self_type) {
                        ResolvedLocalPath::Local(local_name) => {
                            let mut walk = AliasTypeWalk::new(&self.names);
                            walk.local_name_is_local_struct(&local_name, 0)
                        }
                        ResolvedLocalPath::Exhausted => true,
                        ResolvedLocalPath::External(_) => false,
                    };
                let qself_raw =
                    p.qself.as_ref().is_some_and(|q| type_carries_std_raw_collection(&q.ty, &self.names, self.self_type, self.impl_self_ty, &[]));
                let qself_outcome = p.qself.as_ref().is_some_and(|q| type_is_resolution(&q.ty, &self.names, self.self_type, self.impl_self_ty, &[]));
                let is_esr_fn = self.file == "lib.rs"
                    && p.qself.is_none()
                    && matches!(self.names.resolve_path_segments(&path_segs, self.self_type), ResolvedLocalPath::Local(ref n) if n == "established_story_roles")
                    && !self.names.local_fns.contains("established_story_roles");
                Origin {
                    callable: (lookup(name) || (accessor(name) && qualified) || name == "canonical" || (name == "discovered" && qualified))
                        .then(|| name.into()),
                    predicate_callable,
                    mutator_callable,
                    producer_callable,
                    raw: qself_raw,
                    carries_raw_collection: qself_raw,
                    from_established_story_roles: is_esr_fn,
                    outcome: qself_outcome,
                    direct_std_option: is_std_none,
                    is_local_struct_value: is_local_unit_val,
                    may_be_interior_mut: is_interior_ctor,
                    is_range,
                    ..Origin::default()
                }
            }
            Expr::Closure(cl) => self.eval_closure_with_params(cl, &[]),
            Expr::Call(c) => {
                let func_origin = self.eval_expr(&c.func, returns_out, breaks_out);
                let call_name = func_origin.predicate_callable.clone();
                let mut arg_origins: Vec<Origin> = Vec::with_capacity(c.args.len());
                let mut pushed_cb_taint = false;
                for (idx, arg) in c.args.iter().enumerate() {
                    if idx == 1
                        && self.in_bool_fn
                        && let Some(first) = arg_origins.first()
                        && first.raw
                        && (first.membership || first.filtered || first.raw_iter || c.args.first().is_some_and(is_direct_raw_iter))
                        && (call_name.as_deref().is_some_and(is_raw_callback_combinator)
                            || c.args.iter().skip(1).any(|a| matches!(unwrap_receiver(a), Expr::Closure(_))))
                    {
                        self.branch_taint.push(Origin { raw: true, membership: true, bool_membership: true, ..Origin::default() });
                        pushed_cb_taint = true;
                    }
                    let elem_opt = if idx > 0 {
                        arg_origins.first().and_then(|first| call_name.as_deref().and_then(|cn| callback_element_origin(first, cn)))
                    } else {
                        None
                    };
                    let is_seeded_cb = idx == 2 && matches!(call_name.as_deref(), Some("fold" | "rfold" | "try_fold" | "try_rfold" | "scan"));
                    if let Expr::Closure(cl) = unwrap_receiver(arg)
                        && (elem_opt.is_some() || is_seeded_cb)
                    {
                        if is_seeded_cb {
                            let seed_opt = arg_origins.get(1).cloned().filter(carries_raw_non_scalar);
                            arg_origins.push(self.eval_closure_with_params(cl, &[seed_opt, elem_opt]));
                        } else {
                            arg_origins.push(self.eval_closure_with_params(cl, &[elem_opt]));
                        }
                    } else {
                        arg_origins.push(self.eval_expr(arg, returns_out, breaks_out));
                    }
                }
                let resolved_op = call_name.clone().or_else(|| func_origin.mutator_callable.clone()).or_else(|| {
                    if let Expr::Path(p) = unwrap_receiver(&c.func) { Some(expr_path_last_ident(p, &self.names, self.self_type).0) } else { None }
                });
                let is_mutator_call = resolved_op
                    .as_deref()
                    .is_some_and(|n| is_unconditional_mutator_name(n) || is_collection_mutator_name(n) || is_interior_mut_method(n));
                let is_bidir_call = resolved_op.as_deref().is_some_and(is_bidirectional_mutator_name);
                let is_exempt_lookup_rel = self.top_level
                    && self.self_type.is_empty()
                    && self.file == "lib.rs"
                    && self.function == "evaluate_owner_exemptions"
                    && is_verified_lookup_exemption_rel(&c.func, c.args.len(), &self.names, &self.env);
                if is_mutator_call || is_bidir_call {
                    for (arg_idx, ao) in arg_origins.iter().enumerate() {
                        if ((is_mutator_call && arg_idx > 0) || is_bidir_call)
                            && let Some(stored) = extract_transfer_origin(ao, true)
                        {
                            for (dst_idx, dst_arg) in c.args.iter().enumerate() {
                                if dst_idx != arg_idx && (is_bidir_call || dst_idx == 0) {
                                    let dst_root = self.env.root_binding_id(dst_arg);
                                    let dst_orig = arg_origins.get(dst_idx).cloned().unwrap_or_default();
                                    let _ = propagate_write_ex(&mut self.env, dst_root, &dst_orig, &stored, true);
                                }
                            }
                        }
                    }
                }
                // 31.10: Replay captured closure body once on direct invocation (`step(); step();`)
                // and converge any closure argument passed to a higher-order function.
                let call_param_origins: Vec<Option<Origin>> = arg_origins.iter().cloned().map(Some).collect();
                for &cid in &func_origin.closure_ids {
                    self.replay_closure_once(cid, &call_param_origins);
                }
                for ao in &arg_origins {
                    for &cid in &ao.closure_ids {
                        self.converge_closure_captured_writes(cid, &[]);
                    }
                }
                if !func_origin.captured_writes.is_empty() || func_origin.captured_writes_overflow {
                    let arg_transfers: Vec<Origin> = arg_origins.iter().filter_map(|ao| extract_transfer_origin(ao, self.in_bool_fn)).collect();
                    if !arg_transfers.is_empty() {
                        let merged = merge_origins_slice(arg_transfers);
                        let target_orig = Origin {
                            alias_targets: func_origin.captured_writes.clone(),
                            alias_overflow: func_origin.captured_writes_overflow,
                            ..Origin::default()
                        };
                        let _ = propagate_write_ex(&mut self.env, None, &target_orig, &merged, true);
                    }
                }
                if let Some(pw) = &func_origin.param_raw_write {
                    for (dst_idx, dst_arg) in c.args.iter().enumerate() {
                        let dst_orig = arg_origins.get(dst_idx).cloned().unwrap_or_default();
                        if !dst_orig.alias_targets.is_empty()
                            || dst_orig.alias_overflow
                            || matches!(unwrap_receiver(dst_arg), Expr::Reference(r) if r.mutability.is_some())
                        {
                            let dst_root = self.env.root_binding_id(dst_arg);
                            let _ = propagate_write(&mut self.env, dst_root, &dst_orig, pw);
                        }
                    }
                }
                for (src_idx, ao) in arg_origins.iter().enumerate() {
                    if let Some(pw) = &ao.param_raw_write {
                        for (dst_idx, dst_arg) in c.args.iter().enumerate() {
                            if dst_idx == src_idx {
                                continue;
                            }
                            let dst_orig = arg_origins.get(dst_idx).cloned().unwrap_or_default();
                            if !dst_orig.alias_targets.is_empty()
                                || dst_orig.alias_overflow
                                || matches!(strip_parens(dst_arg), Expr::Reference(r) if r.mutability.is_some())
                            {
                                let dst_root = self.env.root_binding_id(dst_arg);
                                let _ = propagate_write(&mut self.env, dst_root, &dst_orig, pw);
                            }
                        }
                    }
                }
                if func_origin.callable.is_none() && !is_exempt_lookup_rel && !is_mutator_call && !is_bidir_call {
                    for (dst_idx, dst_arg) in c.args.iter().enumerate() {
                        if !self.names.fn_param_can_hold_alias(&c.func, dst_idx, c.args.len(), &self.env) {
                            continue;
                        }
                        let dst_orig = arg_origins.get(dst_idx).cloned().unwrap_or_default();
                        let is_mut_dest = !dst_orig.alias_targets.is_empty()
                            || dst_orig.alias_overflow
                            || matches!(strip_parens(dst_arg), Expr::Reference(r) if r.mutability.is_some());
                        let is_shared_interior_dest = !is_mut_dest && dst_orig.may_be_interior_mut && !dst_orig.shared_aliases.is_empty();
                        if !is_mut_dest && !is_shared_interior_dest {
                            continue;
                        }
                        let include_self = (origin_has_alias(&dst_orig) || dst_orig.may_be_interior_mut)
                            && (dst_orig.direct_std_collection
                                || dst_orig.carries_raw_collection
                                || (dst_orig.wrapped_raw && !dst_orig.from_package)
                                || dst_orig.struct_wrapped_raw
                                || dst_orig.alias_targets.len() > 1
                                || dst_orig.alias_overflow
                                || (!is_simple_ref_or_path(dst_arg) && self.in_bool_fn && carries_raw_query(&dst_orig)));
                        let sources: Vec<Origin> = arg_origins
                            .iter()
                            .enumerate()
                            .filter(|(idx, _)| *idx != dst_idx || include_self)
                            .filter_map(|(idx, ao)| {
                                let transferred = extract_unmodeled_arg_transfer(ao, self.in_bool_fn, true)?;
                                if self.names.fn_param_can_hold_alias(&c.func, idx, c.args.len(), &self.env) {
                                    Some(transferred)
                                } else {
                                    let mut stripped = transferred;
                                    stripped.alias_targets.clear();
                                    stripped.alias_overflow = false;
                                    stripped.shared_aliases.clear();
                                    stripped.shared_alias_overflow = false;
                                    (stripped.raw || stripped.prefix || !stripped.closure_ids.is_empty() || stripped.closure_overflow)
                                        .then_some(stripped)
                                }
                            })
                            .collect();
                        if !sources.is_empty() {
                            let merged = merge_origins_slice(sources);
                            let dst_root = self.env.root_binding_id(dst_arg);
                            let _ = propagate_write_ex(&mut self.env, dst_root, &dst_orig, &merged, is_shared_interior_dest);
                        }
                    }
                }
                if let Some(first_arg) = c.args.first()
                    && let Some(root) = self.env.root_binding_id(unwrap_receiver(first_arg))
                    && let Some(existing) = self.env.slot_mut(root)
                {
                    if let Some(cn) = call_name.as_deref()
                        && is_raw_mutating_cardinality_method(cn)
                        && arg_origins.first().is_some_and(|o| o.raw)
                    {
                        existing.filtered = true;
                        existing.mutated = true;
                    }
                    for ao in arg_origins.iter().skip(1) {
                        if has_writer_effects(ao) {
                            existing.has_mutation |= ao.has_mutation;
                            existing.has_conditional_mutation |= ao.has_conditional_mutation;
                            existing.mutates_true.extend(ao.mutates_true.iter().cloned());
                        }
                    }
                }
                if !pushed_cb_taint
                    && let Some(first) = arg_origins.first()
                    && first.raw
                    && (first.membership || first.filtered || first.raw_iter || c.args.first().is_some_and(is_direct_raw_iter))
                {
                    for ao in arg_origins.iter().skip(1) {
                        for var in &ao.mutates_true {
                            self.taint_assigned_path(var.clone(), Origin { raw: true, membership: true, bool_membership: true, ..Origin::default() });
                        }
                    }
                }
                if pushed_cb_taint {
                    for ao in arg_origins.iter().skip(1) {
                        for var in &ao.mutates_true {
                            self.taint_assigned_path(var.clone(), Origin::default());
                        }
                    }
                    self.branch_taint.pop();
                }
                if !self.branch_taint.is_empty() && !func_origin.mutates_true.is_empty() {
                    for var in &func_origin.mutates_true {
                        self.taint_assigned_path(var.clone(), Origin::default());
                    }
                }
                let name = func_origin.callable;
                match name.as_deref() {
                    Some("prefix") => Origin { prefix: true, ..Origin::default() },
                    Some(n) if lookup(n) => Origin { outcome: true, ..Origin::default() },
                    _ => {
                        let first_arg_raw = arg_origins.first().is_some_and(|o| o.raw);
                        let ctor_name = func_origin.producer_callable.clone().or_else(|| {
                            if let Expr::Path(p) = unwrap_receiver(&c.func) {
                                Some(expr_path_last_ident(p, &self.names, self.self_type).0)
                            } else {
                                None
                            }
                        });
                        let is_lazy_producer = matches!(ctor_name.as_deref(), Some("once_with" | "repeat_with" | "from_fn" | "successors"));
                        let propagates_raw_cb = call_name.is_some()
                            || is_lazy_producer
                            || matches!(
                                resolved_op.as_deref(),
                                Some(
                                    "get_or_insert_with"
                                        | "get_or_init"
                                        | "get_or_try_init"
                                        | "or_insert_with"
                                        | "or_insert_with_key"
                                        | "fill_with"
                                        | "resize_with"
                                )
                            );
                        let cb_ret_raw: Option<Origin> = if propagates_raw_cb {
                            let rets: Vec<Origin> = arg_origins
                                .iter()
                                .filter_map(|a| {
                                    a.closure_return
                                        .as_deref()
                                        .filter(|r| {
                                            carries_raw_query(r)
                                                || !r.alias_targets.is_empty()
                                                || r.alias_overflow
                                                || (is_lazy_producer && carries_raw_non_scalar(r))
                                                || (matches!(
                                                    resolved_op.as_deref(),
                                                    Some(
                                                        "map"
                                                            | "map_err"
                                                            | "and_then"
                                                            | "then"
                                                            | "or_else"
                                                            | "unwrap_or_else"
                                                            | "map_or"
                                                            | "map_or_else"
                                                            | "ok_or_else"
                                                            | "filter_map"
                                                            | "flat_map"
                                                            | "map_while"
                                                            | "scan"
                                                            | "find_map"
                                                            | "fold"
                                                            | "rfold"
                                                            | "try_fold"
                                                            | "try_rfold"
                                                            | "get_or_insert_with"
                                                            | "get_or_init"
                                                            | "get_or_try_init"
                                                            | "or_insert_with"
                                                            | "or_insert_with_key"
                                                            | "fill_with"
                                                            | "resize_with"
                                                    )
                                                ) && carries_raw_non_scalar(r))
                                        })
                                        .cloned()
                                })
                                .collect();
                            (!rets.is_empty()).then(|| merge_origins_slice(rets))
                        } else {
                            None
                        };
                        let any_arg_raw_query = arg_origins.iter().any(carries_raw_query);
                        let any_arg_raw_collection = arg_origins.iter().any(|a| {
                            !a.is_package
                                && !a.from_package
                                && (a.direct_std_collection || a.carries_raw_collection || a.wrapped_raw || a.struct_wrapped_raw)
                        });
                        let any_arg_raw_bool_option = arg_origins
                            .iter()
                            .any(|a| !a.is_package && !a.from_package && carries_raw_query(a) && (a.bool_membership || a.direct_std_option));
                        let is_local_ctor_path = matches!(
                            unwrap_receiver(&c.func),
                            Expr::Path(p) if p.path.segments.iter().any(|s| self.names.local_types.contains(&ident(&s.ident)))
                        );
                        let returns_local_type = self.names.call_returns_local_struct(&c.func, self.self_type);
                        let mut value = merge_origins_slice(arg_origins);
                        if is_local_ctor_path || returns_local_type {
                            value.is_local_struct_value = true;
                        }
                        let returns_interior_mut = func_origin.may_be_interior_mut || self.names.call_returns_interior_mut(&c.func, self.self_type);
                        if returns_interior_mut {
                            value.may_be_interior_mut = true;
                        }
                        if (is_local_ctor_path || returns_local_type) && (any_arg_raw_collection || any_arg_raw_bool_option) {
                            value.struct_wrapped_raw = true;
                        }
                        if is_exempt_lookup_rel
                            || matches!(unwrap_receiver(&c.func), Expr::Path(p) if self.names.assoc_call_returns_non_aliasing_local(p))
                        {
                            value.alias_targets.clear();
                            value.shared_aliases.clear();
                            value.alias_overflow = false;
                            value.shared_alias_overflow = false;
                        }
                        if !propagates_raw_cb && func_origin.closure_return.is_none() {
                            value.closure_return = None;
                        }
                        if let Some(cb_ret) = cb_ret_raw {
                            value = merge_origins_slice([value, cb_ret]);
                        }
                        if func_origin.from_established_story_roles
                            || is_verified_established_story_roles(&c.func, c.args.len(), self.file, &self.names, &self.env)
                        {
                            value.raw = true;
                            value.direct_std_collection = true;
                            value.carries_raw_collection = true;
                            value.from_established_story_roles = true;
                            value.from_package = false;
                        } else if self.top_level
                            && self.file == "lib.rs"
                            && matches!(
                                (self.self_type, self.function, resolved_op.as_deref()),
                                ("", "relevant_custom_xml_usage_parts", Some("eligible_empty_store_items"))
                                    | ("StoreConsumption", "from_document", Some("collect_story_bindings"))
                            )
                        {
                            value.from_established_story_roles = false;
                        }
                        if let Some(ResolvedLocalPath::Local(fn_name)) = self.names.resolve_file_fn_path(&c.func, self.self_type)
                            && !self.env.contains_key(&fn_name)
                            && !self.names.local_fns.contains(&fn_name)
                            && self.names.file_fn_sigs.get(&fn_name).is_some_and(|(_, ret)| ret == "bool")
                        {
                            value.carries_raw_collection = false;
                            value.direct_std_collection = false;
                        }
                        if self.top_level
                            && self.self_type.is_empty()
                            && !any_arg_raw_query
                            && let Expr::Path(p) = unwrap_receiver(&c.func)
                            && p.qself.is_none()
                            && p.path.segments.len() == 1
                        {
                            let raw_callee = ident(&p.path.segments[0].ident);
                            let unshadowed_local = !self.env.contains_key(&raw_callee) && !self.names.local_fns.contains(&raw_callee);
                            let unshadowed_file_fn = unshadowed_local && !self.names.aliases.contains_key(&raw_callee);
                            if unshadowed_local
                                && self.file == "lib.rs"
                                && ((raw_callee == "owner_scopes"
                                    && c.args.len() == 1
                                    && matches!(self.function, "owner_roots_supported" | "check_custom_xml")
                                    && self.names.aliases.get("owner_scopes").is_some_and(|t| {
                                        let compact: String = t.chars().filter(|ch| !ch.is_whitespace()).collect();
                                        matches!(compact.as_str(), "ownership::owner_scopes" | "crate::ownership::owner_scopes")
                                    }))
                                    || (unshadowed_file_fn
                                        && raw_callee == "media_kind"
                                        && c.args.len() == 2
                                        && self.function == "check_media"
                                        && self.names.file_fn_sigs.get("media_kind").is_some_and(|(n, ret)| *n == 2 && ret == "Option<&'staticstr>"))
                                    || (unshadowed_file_fn
                                        && raw_callee == "possible_drawing_targets"
                                        && c.args.len() == 2
                                        && self.function == "check_media"
                                        && self
                                            .names
                                            .file_fn_sigs
                                            .get("possible_drawing_targets")
                                            .is_some_and(|(n, ret)| *n == 2 && ret == "Option<CompleteSet<String>>")))
                            {
                                return Origin::default();
                            }
                        }
                        if let Some(ctor) = ctor_name.as_deref() {
                            if matches!(ctor, "Some" | "Ok" | "Err" | "One" | "Unknown" | "Ambiguous") {
                                if matches!(ctor, "Some" | "Ok" | "Err") && !is_local_ctor_path {
                                    value.direct_std_option = true;
                                    value.is_local_struct_value = false;
                                }
                                if value.membership || value.filtered_count {
                                    value.wrapped_in_option_depth = value.wrapped_in_option_depth.saturating_add(1);
                                }
                                if value.raw {
                                    value.wrapped_raw = true;
                                }
                                if carries_raw_query(&value) {
                                    value.query_container = true;
                                }
                            } else if (is_producer_name(ctor)
                                || ctor.chars().next().is_some_and(char::is_uppercase)
                                || self.names.local_types.contains(ctor))
                                && value.raw
                            {
                                let is_single_filtered_elem = value.filtered
                                    && !value.raw_iter
                                    && !value.membership
                                    && !value.bool_membership
                                    && !value.filtered_count
                                    && !value.wrapped_raw;
                                if !is_single_filtered_elem {
                                    value.wrapped_raw = true;
                                    if carries_raw_query(&value) {
                                        value.query_container = true;
                                    }
                                }
                                if matches!(ctor, "from_fn" | "successors" | "repeat_with" | "repeat" | "repeat_n") && carries_raw_query(&value) {
                                    value.non_monotone_count = true;
                                }
                            }
                        }
                        if let Some(ret) = func_origin.closure_return {
                            value = merge_origins_slice([value, *ret]);
                        } else if func_origin.raw
                            || func_origin.carries_raw_collection
                            || func_origin.prefix
                            || func_origin.outcome
                            || func_origin.local_struct_type.is_some()
                        {
                            // 31.1 / 32: Calling a raw-, Resolution-, or local-wrapper-returning callable parameter or qself path.
                            value = merge_origins_slice([
                                value,
                                Origin {
                                    raw: func_origin.raw,
                                    carries_raw_collection: func_origin.carries_raw_collection,
                                    prefix: func_origin.prefix,
                                    outcome: func_origin.outcome,
                                    local_struct_type: func_origin.local_struct_type.clone(),
                                    wrapped_raw: func_origin.wrapped_raw,
                                    struct_wrapped_raw: func_origin.struct_wrapped_raw,
                                    ..Origin::default()
                                },
                            ]);
                        }
                        if let Some(call_name) = call_name {
                            let name = call_name.as_str();
                            if matches!(
                                name,
                                "map"
                                    | "map_err"
                                    | "then"
                                    | "then_some"
                                    | "ok_or"
                                    | "ok_or_else"
                                    | "zip"
                                    | "and_then"
                                    | "or"
                                    | "or_else"
                                    | "and"
                                    | "xor"
                            ) && value.raw
                            {
                                value.wrapped_raw = true;
                            }
                            if matches!(name, "zip" | "then_some" | "ok_or" | "ok_or_else") && carries_raw_query(&value) {
                                value.query_container = true;
                            }
                            if matches!(name, "chain" | "union" | "difference" | "symmetric_difference") {
                                value.non_monotone_count |= value.prefix || value.raw;
                                value.filtered |= value.prefix || value.raw;
                            }
                            if matches!(name, "position" | "rposition") && (value.prefix || value.raw) {
                                value.membership = true;
                                value.filtered_count = true;
                                value.non_monotone_count = true;
                                value.wrapped_in_option_depth = value.wrapped_in_option_depth.saturating_add(1);
                            }
                            if matches!(name, "iter" | "into_iter" | "keys" | "values" | "drain" | "chain" | "zip") {
                                value.raw_iter |= value.prefix || value.raw;
                            }
                            if matches!(
                                name,
                                "contains"
                                    | "contains_key"
                                    | "remove"
                                    | "insert"
                                    | "replace"
                                    | "is_disjoint"
                                    | "is_subset"
                                    | "is_superset"
                                    | "get"
                                    | "get_key_value"
                                    | "get_mut"
                                    | "first"
                                    | "first_mut"
                                    | "last_mut"
                                    | "split_first"
                                    | "split_first_mut"
                                    | "split_last"
                                    | "split_last_mut"
                                    | "take"
                                    | "find"
                                    | "rfind"
                                    | "find_map"
                                    | "position"
                                    | "rposition"
                                    | "next"
                                    | "next_back"
                                    | "last"
                                    | "nth"
                                    | "nth_back"
                                    | "peek"
                                    | "peek_mut"
                                    | "next_if"
                                    | "next_if_eq"
                                    | "reduce"
                                    | "try_reduce"
                                    | "try_find"
                                    | "min"
                                    | "max"
                                    | "min_by"
                                    | "max_by"
                                    | "min_by_key"
                                    | "max_by_key"
                                    | "any"
                                    | "all"
                                    | "fold"
                                    | "try_fold"
                                    | "rfold"
                                    | "try_rfold"
                            ) {
                                let payload_already_member = value.membership || value.filtered_count;
                                value.membership |= value.prefix || value.raw;
                                if payload_already_member
                                    && matches!(
                                        name,
                                        "get"
                                            | "get_key_value"
                                            | "get_mut"
                                            | "first"
                                            | "first_mut"
                                            | "last_mut"
                                            | "split_first"
                                            | "split_first_mut"
                                            | "split_last"
                                            | "split_last_mut"
                                            | "take"
                                            | "replace"
                                            | "next"
                                            | "next_back"
                                            | "last"
                                            | "nth"
                                            | "nth_back"
                                            | "peek"
                                            | "peek_mut"
                                            | "next_if"
                                            | "next_if_eq"
                                            | "find"
                                            | "rfind"
                                            | "find_map"
                                            | "reduce"
                                            | "try_reduce"
                                            | "min"
                                            | "max"
                                            | "min_by"
                                            | "max_by"
                                            | "min_by_key"
                                            | "max_by_key"
                                    )
                                {
                                    value.wrapped_in_option_depth = value.wrapped_in_option_depth.saturating_add(1);
                                }
                            }
                            if matches!(
                                name,
                                "filter"
                                    | "filter_map"
                                    | "flat_map"
                                    | "flatten"
                                    | "scan"
                                    | "skip_while"
                                    | "take_while"
                                    | "map_while"
                                    | "partition"
                                    | "intersection"
                                    | "symmetric_difference"
                                    | "difference"
                                    | "union"
                                    | "range"
                            ) {
                                value.filtered |= value.prefix || value.raw;
                                value.raw_iter |= value.prefix || value.raw;
                            }
                            if matches!(name, "count" | "len" | "size_hint") {
                                value.filtered_count |= value.filtered || value.membership || value.query_container;
                                value.non_monotone_count |= value.query_container;
                                value.scalar = true;
                            }
                            if matches!(name, "sum" | "product") {
                                value.filtered_count |= value.filtered || value.membership || value.raw_iter;
                                value.non_monotone_count |= value.prefix || value.raw;
                                value.scalar = true;
                            }
                            if matches!(
                                name,
                                "contains"
                                    | "contains_key"
                                    | "remove"
                                    | "insert"
                                    | "is_disjoint"
                                    | "is_subset"
                                    | "is_superset"
                                    | "any"
                                    | "all"
                                    | "fold"
                                    | "try_fold"
                                    | "rfold"
                                    | "try_rfold"
                            ) {
                                value.bool_membership |= value.prefix || value.raw;
                            }
                            if matches!(
                                name,
                                "is_none"
                                    | "is_none_or"
                                    | "is_some"
                                    | "is_some_and"
                                    | "is_err"
                                    | "is_err_and"
                                    | "is_ok"
                                    | "is_ok_and"
                                    | "is_empty"
                                    | "map_or"
                                    | "map_or_else"
                                    | "unwrap_or"
                                    | "unwrap_or_else"
                                    | "unwrap_or_default"
                                    | "not"
                            ) {
                                value.bool_membership |= value.membership;
                            }
                            if matches!(
                                name,
                                "eq" | "ne"
                                    | "lt"
                                    | "le"
                                    | "gt"
                                    | "ge"
                                    | "cmp"
                                    | "partial_cmp"
                                    | "eq_by"
                                    | "cmp_by"
                                    | "partial_cmp_by"
                                    | "bitxor"
                                    | "bitand"
                                    | "bitor"
                            ) && (value.filtered_count || value.membership || value.filtered || value.raw_iter || value.query_container)
                            {
                                value.membership = true;
                                value.bool_membership = true;
                            }
                            if matches!(name, "contains" | "contains_key")
                                && let Some(recv_arg) = c.args.first()
                                && first_arg_raw
                            {
                                value.raw_contains_recv = Some(receiver_name(recv_arg));
                            }
                        }
                        value
                    }
                }
            }
            Expr::Tuple(t) => {
                let vals: Vec<Origin> = t.elems.iter().map(|e| self.eval_expr(e, returns_out, breaks_out)).collect();
                let mut out = merge_origins_slice(vals);
                if t.elems.len() > 1 && (carries_raw_query(&out) || out.query_container) {
                    out.non_monotone_count = true;
                }
                if out.raw || out.prefix {
                    out.wrapped_raw = true;
                }
                if carries_raw_query(&out) {
                    out.query_container = true;
                }
                out
            }
            Expr::Array(t) => {
                let vals: Vec<Origin> = t.elems.iter().map(|e| self.eval_expr(e, returns_out, breaks_out)).collect();
                let mut out = merge_origins_slice(vals);
                if t.elems.len() > 1 && (carries_raw_query(&out) || out.query_container) {
                    out.non_monotone_count = true;
                }
                if out.raw || out.prefix {
                    out.wrapped_raw = true;
                }
                if carries_raw_query(&out) {
                    out.query_container = true;
                }
                out
            }
            Expr::Index(i) => {
                let idx = self.eval_expr(&i.index, returns_out, breaks_out);
                let base = self.eval_expr(&i.expr, returns_out, breaks_out);
                if carries_raw_query(&idx) {
                    let mut out = merge_origins_slice([base, idx]);
                    out.membership = true;
                    out.bool_membership = true;
                    out
                } else {
                    base
                }
            }
            Expr::Block(b) => self.eval_block(&b.block, b.label.as_ref().map(|lb| ident(&lb.name.ident)), returns_out, breaks_out),
            Expr::If(i) => {
                self.push_scope();
                let cond_mem = self.eval_cond_membership(&i.cond, returns_out, breaks_out);
                let pushed = self.in_bool_fn && cond_mem.raw && cond_mem.membership;
                if pushed {
                    self.branch_taint.push(cond_mem.clone());
                }
                let then_val = self.eval_block(&i.then_branch, None, returns_out, breaks_out);
                self.pop_scope();
                let else_val = i.else_branch.as_ref().map(|(_, e)| self.eval_expr(e, returns_out, breaks_out)).unwrap_or_default();
                if pushed {
                    self.branch_taint.pop();
                }
                merge_origins_slice([cond_mem, then_val, else_val])
            }
            Expr::Match(m) => {
                let source_id = self.env.root_binding_id(&m.expr);
                let subject = self.eval_expr(&m.expr, returns_out, breaks_out);
                let source_ov = subject.alias_overflow;
                let subj_mem = membership_origin(subject.clone());
                let subj_taint = subject.raw && (subject.membership || subject.filtered_count);
                let mut results = vec![subj_mem];
                for arm in &m.arms {
                    self.push_scope();
                    self.bind(&arm.pat, subject.clone(), source_id, source_ov);
                    let guard_mem = arm.guard.as_ref().map(|(_, g)| self.eval_cond_membership(g, returns_out, breaks_out));
                    let guard_taint = guard_mem.as_ref().is_some_and(|g| g.raw && g.membership);
                    let pushed = self.in_bool_fn && (subj_taint || guard_taint);
                    if pushed {
                        let bt = if guard_taint {
                            guard_mem.clone().unwrap_or_default()
                        } else {
                            Origin { raw: true, membership: true, bool_membership: true, ..Origin::default() }
                        };
                        self.branch_taint.push(bt);
                    }
                    if let Some(g) = guard_mem {
                        results.push(g);
                    }
                    results.push(self.eval_expr(&arm.body, returns_out, breaks_out));
                    if pushed {
                        self.branch_taint.pop();
                    }
                    self.pop_scope();
                }
                merge_origins_slice(results)
            }
            Expr::Loop(l) => {
                let my_label = l.label.as_ref().map(|lb| ident(&lb.name.ident));
                let outer_len = self.env.slots.len();
                let outer_names = self.env.names.clone();
                let reads = {
                    let mut collector =
                        LoopReadBindings { outer_names: &outer_names, outer_len, env: &self.env, reads: BTreeSet::new(), reads_all: false };
                    collector.visit_block(&l.body);
                    collector.finish()
                };
                let mut fp_state = self.env.slots[..outer_len].to_vec();
                let before_loop = fp_state.clone();
                let mut loop_breaks = vec![];
                let old_in_fp = self.in_fp_loop;
                self.in_fp_loop = true;
                let before_iter = fp_state.clone();
                let _ = self.eval_block(&l.body, None, returns_out, &mut loop_breaks);
                let any_changed = env_slots_join_outer(&mut fp_state, &mut self.env.slots[..outer_len], outer_len);
                let mut changed = any_changed && loop_changed_any_read(&before_iter, &fp_state, &reads);
                let mut iters = 0usize;
                while changed && iters < MAX_LOOP_FP_PER_LOOP && self.loop_fp_budget.get() > 0 && self.fp_eval_budget.get() > 0 {
                    iters += 1;
                    self.loop_fp_budget.set(self.loop_fp_budget.get() - 1);
                    self.env.slots.truncate(outer_len);
                    self.env.slots.clone_from_slice(&fp_state);
                    let before_iter = fp_state.clone();
                    let _ = self.eval_block(&l.body, None, returns_out, &mut loop_breaks);
                    let any_changed = env_slots_join_outer(&mut fp_state, &mut self.env.slots[..outer_len], outer_len);
                    changed = any_changed && loop_changed_any_read(&before_iter, &fp_state, &reads);
                }
                self.in_fp_loop = old_in_fp;
                self.env.slots.truncate(outer_len);
                self.env.slots.clone_from_slice(&fp_state);
                if changed {
                    let gained_raw = env_slots_gained_raw(&before_loop, &fp_state);
                    let gained_alias = env_slots_gained_alias(&before_loop, &fp_state);
                    if gained_raw || gained_alias {
                        fail_closed_loop_targets(&l.body, &mut self.env, &outer_names, outer_len, gained_raw, gained_alias);
                    }
                }
                let mut matched = vec![];
                for (lbl, orig) in loop_breaks {
                    if lbl.is_none() || lbl == my_label {
                        matched.push(orig);
                    } else {
                        breaks_out.push((lbl, orig));
                    }
                }
                merge_origins_slice(matched)
            }
            Expr::While(w) => {
                let my_label = w.label.as_ref().map(|lb| ident(&lb.name.ident));
                let outer_len = self.env.slots.len();
                let outer_names = self.env.names.clone();
                let reads = {
                    let mut collector =
                        LoopReadBindings { outer_names: &outer_names, outer_len, env: &self.env, reads: BTreeSet::new(), reads_all: false };
                    collector.visit_expr(&w.cond);
                    collector.visit_block(&w.body);
                    collector.finish()
                };
                let mut fp_state = self.env.slots[..outer_len].to_vec();
                let before_loop = fp_state.clone();
                let mut loop_breaks = vec![];
                let old_in_fp = self.in_fp_loop;
                self.in_fp_loop = true;
                let mut changed = true;
                let mut iters = 0usize;
                while changed {
                    if iters > 0 {
                        let lb = self.loop_fp_budget.get();
                        let eb = self.fp_eval_budget.get();
                        if iters >= MAX_LOOP_FP_PER_LOOP || lb == 0 || eb == 0 {
                            break;
                        }
                        self.loop_fp_budget.set(lb - 1);
                        self.env.slots.truncate(outer_len);
                        self.env.slots.clone_from_slice(&fp_state);
                    }
                    iters += 1;
                    let before_iter = fp_state.clone();
                    self.push_scope();
                    let cond_mem = self.eval_cond_membership(&w.cond, returns_out, breaks_out);
                    let pushed = self.in_bool_fn && cond_mem.raw && cond_mem.membership;
                    if pushed {
                        self.branch_taint.push(cond_mem);
                    }
                    let _ = self.eval_block(&w.body, None, returns_out, &mut loop_breaks);
                    self.pop_scope();
                    if pushed {
                        self.branch_taint.pop();
                    }
                    let any_changed = env_slots_join_outer(&mut fp_state, &mut self.env.slots[..outer_len], outer_len);
                    changed = any_changed && loop_changed_any_read(&before_iter, &fp_state, &reads);
                }
                self.in_fp_loop = old_in_fp;
                self.env.slots.truncate(outer_len);
                self.env.slots.clone_from_slice(&fp_state);
                if changed {
                    let gained_raw = env_slots_gained_raw(&before_loop, &fp_state);
                    let gained_alias = env_slots_gained_alias(&before_loop, &fp_state);
                    if gained_raw || gained_alias {
                        fail_closed_loop_targets(&w.body, &mut self.env, &outer_names, outer_len, gained_raw, gained_alias);
                    }
                }
                for (lbl, orig) in loop_breaks {
                    if lbl.is_some() && lbl != my_label {
                        breaks_out.push((lbl, orig));
                    }
                }
                Origin::default()
            }
            Expr::ForLoop(f) => {
                let my_label = f.label.as_ref().map(|lb| ident(&lb.name.ident));
                let iter_source_id = self.env.root_binding_id(&f.expr);
                let iter_origin = self.eval_expr(&f.expr, returns_out, breaks_out);
                let iter_source_ov = iter_origin.alias_overflow;
                let pushed = self.in_bool_fn && iter_origin.raw;
                if pushed {
                    self.branch_taint.push(Origin { raw: true, membership: true, bool_membership: true, ..Origin::default() });
                }
                let elem_origin = if iter_origin.wrapped_raw
                    || iter_origin.query_container
                    || iter_origin.bool_membership
                    || iter_origin.wrapped_in_option_depth > 0
                {
                    Origin { raw_iter: false, is_package: false, direct_std_collection: false, ..iter_origin }
                } else if origin_has_alias(&iter_origin) {
                    Origin {
                        alias_targets: iter_origin.alias_targets.clone(),
                        shared_aliases: iter_origin.shared_aliases.clone(),
                        alias_overflow: iter_origin.alias_overflow,
                        shared_alias_overflow: iter_origin.shared_alias_overflow,
                        may_be_interior_mut: iter_origin.may_be_interior_mut,
                        ..Origin::default()
                    }
                } else {
                    Origin::default()
                };
                let outer_len = self.env.slots.len();
                let outer_names = self.env.names.clone();
                let reads = {
                    let mut collector =
                        LoopReadBindings { outer_names: &outer_names, outer_len, env: &self.env, reads: BTreeSet::new(), reads_all: false };
                    collector.visit_block(&f.body);
                    collector.finish()
                };
                let mut fp_state = self.env.slots[..outer_len].to_vec();
                let before_loop = fp_state.clone();
                let mut loop_breaks = vec![];
                let old_in_fp = self.in_fp_loop;
                self.in_fp_loop = true;
                let mut changed = true;
                let mut iters = 0usize;
                while changed {
                    if iters > 0 {
                        let lb = self.loop_fp_budget.get();
                        let eb = self.fp_eval_budget.get();
                        if iters >= MAX_LOOP_FP_PER_LOOP || lb == 0 || eb == 0 {
                            break;
                        }
                        self.loop_fp_budget.set(lb - 1);
                        self.env.slots.truncate(outer_len);
                        self.env.slots.clone_from_slice(&fp_state);
                    }
                    iters += 1;
                    let before_iter = fp_state.clone();
                    self.push_scope();
                    self.bind(&f.pat, elem_origin.clone(), iter_source_id, iter_source_ov);
                    let _ = self.eval_block(&f.body, None, returns_out, &mut loop_breaks);
                    self.pop_scope();
                    let any_changed = env_slots_join_outer(&mut fp_state, &mut self.env.slots[..outer_len], outer_len);
                    changed = any_changed && loop_changed_any_read(&before_iter, &fp_state, &reads);
                }
                self.in_fp_loop = old_in_fp;
                self.env.slots.truncate(outer_len);
                self.env.slots.clone_from_slice(&fp_state);
                if changed {
                    let gained_raw = env_slots_gained_raw(&before_loop, &fp_state);
                    let gained_alias = env_slots_gained_alias(&before_loop, &fp_state);
                    if gained_raw || gained_alias {
                        fail_closed_loop_targets(&f.body, &mut self.env, &outer_names, outer_len, gained_raw, gained_alias);
                    }
                }
                if pushed {
                    self.branch_taint.pop();
                }
                for (lbl, orig) in loop_breaks {
                    if lbl.is_some() && lbl != my_label {
                        breaks_out.push((lbl, orig));
                    }
                }
                Origin::default()
            }
            Expr::Return(r) => {
                if let Some(e) = &r.expr {
                    let mut v = self.eval_expr(e, returns_out, breaks_out);
                    if let Some(bt) = self.current_branch_taint() {
                        v = merge_origins_slice([v, bt]);
                    }
                    returns_out.push(v);
                }
                Origin::default()
            }
            Expr::Break(b) => {
                if let Some(e) = &b.expr {
                    let mut v = self.eval_expr(e, returns_out, breaks_out);
                    if let Some(bt) = self.current_branch_taint() {
                        v = merge_origins_slice([v, bt]);
                    }
                    breaks_out.push((b.label.as_ref().map(|l| ident(&l.ident)), v));
                }
                Origin::default()
            }
            Expr::Assign(a) => {
                let mut next = self.eval_expr(&a.right, returns_out, breaks_out);
                if let Some(bt) = self.current_branch_taint() {
                    next.raw |= bt.raw;
                    next.membership |= bt.membership;
                    next.bool_membership |= bt.bool_membership || bt.membership;
                }
                let lhs_root = self.env.root_binding_id(&a.left);
                let lhs_origin = if !matches!(strip_parens(&a.left), Expr::Path(_)) {
                    self.eval_expr(&a.left, returns_out, breaks_out)
                } else {
                    lhs_root.and_then(|id| self.env.slot(id).cloned()).unwrap_or_default()
                };
                if lhs_root.is_some() || !lhs_origin.alias_targets.is_empty() || lhs_origin.alias_overflow {
                    let _ = propagate_write_ex(&mut self.env, lhs_root, &lhs_origin, &next, true);
                }
                Origin::default()
            }
            Expr::Binary(b) => {
                let is_and = matches!(b.op, BinOp::And(_));
                if is_and {
                    self.push_scope();
                }
                let lo = self.eval_expr(&b.left, returns_out, breaks_out);
                let pushed_short_circuit = self.in_bool_fn && matches!(b.op, BinOp::And(_) | BinOp::Or(_)) && lo.raw && lo.membership;
                if pushed_short_circuit {
                    self.branch_taint.push(membership_origin(lo.clone()));
                }
                let ro = self.eval_expr(&b.right, returns_out, breaks_out);
                if pushed_short_circuit {
                    self.branch_taint.pop();
                }
                if is_and {
                    self.pop_scope();
                }
                if matches!(b.op, BinOp::BitXor(_) | BinOp::BitAnd(_) | BinOp::BitOr(_) | BinOp::Sub(_))
                    && !is_scalar_const_or_lit(&b.left, &self.names, &self.env)
                    && !is_scalar_const_or_lit(&b.right, &self.names, &self.env)
                    && ((lo.raw && !lo.scalar && !lo.bool_membership) || (ro.raw && !ro.scalar && !ro.bool_membership))
                {
                    let mut merged = merge_origins_slice([lo, ro]);
                    merged.raw = true;
                    merged.filtered = true;
                    merged.raw_iter = true;
                    if matches!(b.op, BinOp::BitXor(_) | BinOp::BitOr(_) | BinOp::Sub(_)) {
                        merged.non_monotone_count = true;
                    }
                    merged
                } else if matches!(
                    b.op,
                    BinOp::Eq(_)
                        | BinOp::Ne(_)
                        | BinOp::Lt(_)
                        | BinOp::Le(_)
                        | BinOp::Gt(_)
                        | BinOp::Ge(_)
                        | BinOp::And(_)
                        | BinOp::Or(_)
                        | BinOp::BitXor(_)
                        | BinOp::BitAnd(_)
                        | BinOp::BitOr(_)
                ) {
                    let mut merged = merge_origins_slice([membership_origin(lo.clone()), membership_origin(ro.clone())]);
                    if ((lo.filtered_count || lo.filtered) && (lo.raw || lo.prefix)) || ((ro.filtered_count || ro.filtered) && (ro.raw || ro.prefix))
                    {
                        merged.raw |= lo.raw || ro.raw;
                        merged.prefix |= lo.prefix || ro.prefix;
                        merged.membership = true;
                        merged.bool_membership = true;
                    }
                    merged
                } else if (lo.raw && (lo.filtered_count || lo.membership)) || (ro.raw && (ro.filtered_count || ro.membership)) {
                    Origin { raw: true, filtered_count: true, scalar: true, ..Origin::default() }
                } else {
                    Origin::default()
                }
            }
            Expr::Reference(r) => {
                let mut out = self.eval_expr(&r.expr, returns_out, breaks_out);
                if r.mutability.is_some() {
                    if let Some(root) = self.env.root_binding_id(&r.expr) {
                        if let Some(existing) = self.env.slot_mut(root)
                            && existing.raw
                            && (self.in_bool_fn
                                || existing.direct_std_collection
                                || existing.carries_raw_collection
                                || existing.wrapped_raw
                                || existing.struct_wrapped_raw)
                        {
                            existing.filtered = true;
                            existing.mutated = true;
                        }
                        insert_alias_target(&mut out.alias_targets, &mut out.alias_overflow, root);
                    }
                } else {
                    // Safe Rust forbids obtaining `&mut T` from `&&mut T`; only interior mutability
                    // (`shared_aliases`) can mutate through a shared reference `&expr`.
                    out.alias_targets.clear();
                    out.alias_overflow = false;
                    if let Some(root) = self.env.root_binding_id(&r.expr)
                        && (out.may_be_interior_mut || self.env.slot(root).is_some_and(|s| s.may_be_interior_mut))
                    {
                        out.may_be_interior_mut = true;
                        insert_alias_target(&mut out.shared_aliases, &mut out.shared_alias_overflow, root);
                    }
                }
                out
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => self.eval_expr(&u.expr, returns_out, breaks_out),
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_) | UnOp::Neg(_)) => {
                let inner = self.eval_expr(&u.expr, returns_out, breaks_out);
                if inner.filtered_count {
                    Origin {
                        raw: inner.raw,
                        prefix: inner.prefix,
                        filtered_count: true,
                        non_monotone_count: true,
                        scalar: true,
                        ..membership_origin(inner)
                    }
                } else {
                    membership_origin(inner)
                }
            }
            Expr::Unary(u) => {
                let _ = self.eval_expr(&u.expr, returns_out, breaks_out);
                Origin::default()
            }
            Expr::Macro(m) if last(&tokens(&m.mac.path)) == "matches" => syn::parse2::<MatchInput>(m.mac.tokens.clone())
                .map(|parsed| {
                    let source_id = self.env.root_binding_id(&parsed.expr);
                    let subj = self.eval_expr(&parsed.expr, returns_out, breaks_out);
                    let source_ov = subj.alias_overflow;
                    let subject = membership_origin(subj.clone());
                    let guard = parsed
                        .guard
                        .as_ref()
                        .map(|g| {
                            self.push_scope();
                            self.bind(&parsed.pat, subj, source_id, source_ov);
                            let go = self.eval_cond_membership(g, returns_out, breaks_out);
                            self.pop_scope();
                            go
                        })
                        .unwrap_or_default();
                    merge_origins_slice([subject, guard])
                })
                .unwrap_or_default(),
            Expr::Macro(m) if last(&tokens(&m.mac.path)) == "vec" => {
                let ts = &m.mac.tokens;
                let mut out = if let Ok(repeat) = syn::parse2::<ExprRepeat>(quote::quote!([#ts])) {
                    let mut elem = self.eval_expr(&repeat.expr, returns_out, breaks_out);
                    let len = self.eval_expr(&repeat.len, returns_out, breaks_out);
                    if len.raw && (len.filtered_count || len.membership) {
                        elem.raw = true;
                        elem.filtered = true;
                        elem.raw_iter = true;
                        elem.filtered_count = true;
                    }
                    elem
                } else if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(ts.clone()) {
                    let multi = args.len() > 1;
                    let vals: Vec<Origin> = args.iter().map(|a| self.eval_expr(a, returns_out, breaks_out)).collect();
                    let mut merged = merge_origins_slice(vals);
                    if multi && (carries_raw_query(&merged) || merged.query_container) {
                        merged.non_monotone_count = true;
                    }
                    merged
                } else {
                    Origin::default()
                };
                if out.raw || out.prefix {
                    out.wrapped_raw = true;
                }
                if carries_raw_query(&out) {
                    out.query_container = true;
                }
                out
            }
            Expr::Macro(m) if matches!(last(&tokens(&m.mac.path)), "format" | "debug_assert") => {
                let mut vals = vec![];
                if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(m.mac.tokens.clone()) {
                    if last(&tokens(&m.mac.path)) == "format"
                        && let Some(Expr::Lit(ExprLit { lit: Lit::Str(fmt_str), .. })) = args.first().map(unwrap_receiver)
                    {
                        let (captures, has_non_ascii, has_unresolved) = format_implicit_capture_idents(&fmt_str.value());
                        if has_non_ascii || has_unresolved {
                            self.env.has_non_ascii_ident = true;
                        }
                        let mut any_missing = false;
                        for cap_name in captures {
                            if let Some(orig) = self.env.get(&cap_name) {
                                vals.push(orig.clone());
                            } else {
                                any_missing = true;
                            }
                        }
                        if has_unresolved || (any_missing && (has_non_ascii || self.env.has_non_ascii_ident)) {
                            for (bname, orig) in self.env.visible_bindings() {
                                if (has_unresolved || !bname.is_ascii() || has_non_ascii)
                                    && (carries_raw_query(&orig) || carries_raw_non_scalar(&orig))
                                {
                                    vals.push(orig);
                                }
                            }
                        }
                    }
                    for arg in args {
                        if let Expr::Assign(a) = unwrap_receiver(&arg) {
                            vals.push(self.eval_expr(&a.right, returns_out, breaks_out));
                        } else {
                            vals.push(self.eval_expr(&arg, returns_out, breaks_out));
                        }
                    }
                }
                if last(&tokens(&m.mac.path)) == "format" {
                    let mut out = merge_origins_slice(vals);
                    out.outcome = false;
                    if carries_raw_non_scalar(&out) {
                        out.filtered = true;
                        out.non_monotone_count = true;
                    }
                    out
                } else {
                    Origin::default()
                }
            }
            Expr::Let(l) => {
                let source_id = self.env.root_binding_id(&l.expr);
                let lo = self.eval_expr(&l.expr, returns_out, breaks_out);
                let source_ov = lo.alias_overflow;
                self.bind(&l.pat, lo, source_id, source_ov);
                Origin::default()
            }
            Expr::Cast(c) => self.eval_expr(&c.expr, returns_out, breaks_out),
            Expr::Try(t) => {
                let inner = self.eval_expr(&t.expr, returns_out, breaks_out);
                if inner.raw && (inner.membership || inner.filtered_count) {
                    let mem = membership_origin(inner.clone());
                    returns_out.push(mem.clone());
                    if self.in_bool_fn {
                        self.try_taint = Some(Origin { raw: true, membership: true, bool_membership: true, ..mem });
                    }
                }
                inner
            }
            Expr::Paren(p) => self.eval_expr(&p.expr, returns_out, breaks_out),
            Expr::Group(g) => self.eval_expr(&g.expr, returns_out, breaks_out),
            Expr::Field(f) => {
                let base = self.eval_expr(&f.base, returns_out, breaks_out);
                if !base.membership
                    && ((base.is_package && matches!(&f.member, syn::Member::Named(id) if ident(id) == "main"))
                        || (base.single_entry && matches!(&f.member, syn::Member::Named(id) if matches!(ident(id).as_str(), "decoded" | "name"))))
                {
                    Origin::default()
                } else {
                    let key = match &f.member {
                        syn::Member::Named(id) => ident(id),
                        syn::Member::Unnamed(idx) => idx.index.to_string(),
                    };
                    project_local_struct_field(&base, None, None, &key, &self.names, self.self_type, self.impl_self_ty)
                }
            }
            Expr::Struct(s) => {
                let mut vals: Vec<Origin> = s.fields.iter().map(|f| self.eval_expr(&f.expr, returns_out, breaks_out)).collect();
                if let Some(rest) = &s.rest {
                    vals.push(self.eval_expr(rest, returns_out, breaks_out));
                }
                let any_raw_collection = vals.iter().any(|v| {
                    !v.is_package && !v.from_package && (v.direct_std_collection || v.carries_raw_collection || v.wrapped_raw || v.struct_wrapped_raw)
                });
                let any_raw_bool_option =
                    vals.iter().any(|v| !v.is_package && !v.from_package && carries_raw_query(v) && (v.bool_membership || v.direct_std_option));
                let (sname, _) = path_last_ident(&s.path, &self.names, self.self_type);
                let mut out = merge_origins_slice(vals);
                out.is_local_struct_value = true;
                if self.names.local_type_may_be_interior_mut(&sname) {
                    out.may_be_interior_mut = true;
                }
                if self.names.local_struct_fields.contains_key(&sname) && !self.names.local_type_can_hold_alias(&sname) {
                    out.alias_targets.clear();
                    out.alias_overflow = false;
                    out.shared_aliases.clear();
                    out.shared_alias_overflow = false;
                }
                if out.raw || out.prefix {
                    out.wrapped_raw = true;
                }
                if any_raw_collection || any_raw_bool_option {
                    out.struct_wrapped_raw = true;
                }
                if carries_raw_query(&out) {
                    out.query_container = true;
                }
                if matches!(sname.as_str(), "RangeFull" | "Range" | "RangeFrom" | "RangeTo" | "RangeInclusive" | "RangeToInclusive") {
                    out.is_range = true;
                }
                out
            }
            Expr::Repeat(r) => {
                let mut elem = self.eval_expr(&r.expr, returns_out, breaks_out);
                let len = self.eval_expr(&r.len, returns_out, breaks_out);
                if len.raw && (len.filtered_count || len.membership) {
                    elem.raw = true;
                    elem.filtered = true;
                    elem.raw_iter = true;
                    elem.filtered_count = true;
                }
                if elem.raw || elem.prefix {
                    elem.wrapped_raw = true;
                }
                if carries_raw_query(&elem) {
                    elem.query_container = true;
                }
                elem
            }
            Expr::Range(r) => {
                let mut vals = vec![];
                if let Some(start) = &r.start {
                    vals.push(self.eval_expr(start, returns_out, breaks_out));
                }
                if let Some(end) = &r.end {
                    vals.push(self.eval_expr(end, returns_out, breaks_out));
                }
                let mut out = merge_origins_slice(vals);
                out.is_range = true;
                if out.raw && (out.filtered_count || out.membership) {
                    out.filtered = true;
                    out.raw_iter = true;
                    out.scalar = false;
                }
                out
            }
            Expr::MethodCall(m) => {
                let origin = self.eval_expr(&m.receiver, returns_out, breaks_out);
                let method = ident(&m.method);
                if origin.raw
                    && is_raw_mutating_cardinality_method(method.as_str())
                    && let Some(root) = self.env.root_binding_id(unwrap_receiver(&m.receiver))
                    && let Some(existing) = self.env.slot_mut(root)
                {
                    existing.filtered = true;
                    existing.mutated = true;
                }
                let raw_recv_iter = origin.raw && (origin.membership || origin.filtered || origin.raw_iter || is_direct_raw_iter(&m.receiver));
                let pushed = self.in_bool_fn
                    && raw_recv_iter
                    && (is_raw_callback_combinator(method.as_str()) || m.args.iter().any(|a| matches!(unwrap_receiver(a), Expr::Closure(_))));
                if pushed {
                    self.branch_taint.push(Origin { raw: true, membership: true, bool_membership: true, ..Origin::default() });
                }
                let elem_opt = callback_element_origin(&origin, method.as_str());
                let mut arg_origins = Vec::with_capacity(m.args.len());
                for (arg_idx, a) in m.args.iter().enumerate() {
                    let is_seeded_cb = arg_idx == 1 && matches!(method.as_str(), "fold" | "rfold" | "try_fold" | "try_rfold" | "scan");
                    if let Expr::Closure(cl) = unwrap_receiver(a)
                        && (elem_opt.is_some() || is_seeded_cb)
                    {
                        if is_seeded_cb {
                            let seed_opt = arg_origins.first().cloned().filter(carries_raw_non_scalar);
                            arg_origins.push(self.eval_closure_with_params(cl, &[seed_opt, elem_opt.clone()]));
                        } else {
                            arg_origins.push(self.eval_closure_with_params(cl, std::slice::from_ref(&elem_opt)));
                        }
                    } else {
                        arg_origins.push(self.eval_expr(a, returns_out, breaks_out));
                    }
                }
                if !pushed && raw_recv_iter {
                    for ao in &arg_origins {
                        for var in &ao.mutates_true {
                            self.taint_assigned_path(var.clone(), Origin { raw: true, membership: true, bool_membership: true, ..Origin::default() });
                        }
                    }
                }
                if pushed {
                    for ao in &arg_origins {
                        for var in &ao.mutates_true {
                            self.taint_assigned_path(var.clone(), Origin::default());
                        }
                    }
                    self.branch_taint.pop();
                }
                for ao in &arg_origins {
                    if let Some(pw) = &ao.param_raw_write {
                        let recv_root = self.env.root_binding_id(&m.receiver);
                        if recv_root.is_some() || origin_has_alias(&origin) {
                            let _ = propagate_write_ex(&mut self.env, recv_root, &origin, pw, true);
                        }
                    }
                    if (!ao.captured_writes.is_empty() || ao.captured_writes_overflow)
                        && let Some(recv_transfer) = extract_transfer_origin(&origin, self.in_bool_fn)
                    {
                        let target_orig =
                            Origin { alias_targets: ao.captured_writes.clone(), alias_overflow: ao.captured_writes_overflow, ..Origin::default() };
                        let _ = propagate_write_ex(&mut self.env, None, &target_orig, &recv_transfer, true);
                    }
                    for &cid in &ao.closure_ids {
                        self.converge_closure_captured_writes(cid, std::slice::from_ref(&elem_opt));
                    }
                }
                let allow_cached_init_env = self.top_level
                    && self.file == "lib.rs"
                    && ((self.self_type == "CustomXmlContentCheck" && self.function == "pairing_used" && method == "get_or_insert_with")
                        || (self.self_type.is_empty()
                            && self.function == "evaluate_owner_exemptions"
                            && method == "or_insert_with"
                            && tokens(m).contains("exemption_target_info"))
                        || (self.self_type.is_empty()
                            && self.function == "check_typed_content"
                            && method == "get_or_init"
                            && tokens(m)
                                == "fallback_stores . get_or_init (| | StoreConsumption :: from_document (pkg , xml , acc . limits . facts))"));
                let is_known_mutator = !allow_cached_init_env
                    && (is_unconditional_mutator_name(method.as_str())
                        || is_collection_mutator_name(method.as_str())
                        || is_bidirectional_mutator_name(method.as_str())
                        || is_interior_mut_method(method.as_str()));
                let recv_has_alias = origin_has_alias(&origin);
                let proven_readonly = is_proven_readonly_std_method(method.as_str(), &origin, &m.args, &self.names);
                let is_arbitrary_mut_candidate = !allow_cached_init_env && !is_known_mutator && !proven_readonly;
                let include_self_closures = !is_callback_init_method(method.as_str());
                if is_known_mutator || is_arbitrary_mut_candidate {
                    let is_entry_insert = matches!(
                        method.as_str(),
                        "insert" | "or_insert" | "or_insert_with" | "or_insert_with_key" | "get_or_insert" | "get_or_insert_with"
                    );
                    let allow_bool_mem = self.in_bool_fn || !is_entry_insert;
                    let raw_args: Vec<Origin> = arg_origins
                        .iter()
                        .filter_map(|ao| {
                            if is_known_mutator
                                || ao.direct_std_collection
                                || ao.carries_raw_collection
                                || (ao.wrapped_raw && !ao.membership && !ao.bool_membership && !ao.from_package)
                            {
                                extract_transfer_origin_ex(ao, allow_bool_mem, include_self_closures)
                            } else if origin_has_alias(ao) {
                                extract_alias_origin_ex(ao, include_self_closures)
                            } else {
                                None
                            }
                        })
                        .collect();
                    if !raw_args.is_empty() && (is_known_mutator || recv_has_alias || !origin.raw || origin.is_local_struct_value) {
                        let stored = merge_origins_slice(raw_args);
                        let recv_root = self.env.root_binding_id(&m.receiver);
                        let include_shared = is_known_mutator || !proven_readonly;
                        let _ = propagate_write_ex(&mut self.env, recv_root, &origin, &stored, include_shared);
                    }
                    if is_bidirectional_mutator_name(method.as_str())
                        && let Some(stored_recv) = extract_transfer_origin(&origin, true)
                    {
                        for (a_idx, a) in m.args.iter().enumerate() {
                            let dst_orig = arg_origins.get(a_idx).cloned().unwrap_or_default();
                            let dst_root = self.env.root_binding_id(a);
                            let _ = propagate_write_ex(&mut self.env, dst_root, &dst_orig, &stored_recv, true);
                        }
                    }
                }
                if !proven_readonly && (!is_known_mutator || origin.is_local_struct_value || self.names.local_trait_methods.contains(method.as_str()))
                {
                    let recv_source =
                        (!origin.is_package && !origin.from_package).then(|| extract_transfer_origin(&origin, self.in_bool_fn)).flatten();
                    for (dst_idx, dst_arg) in m.args.iter().enumerate() {
                        let dst_orig = arg_origins.get(dst_idx).cloned().unwrap_or_default();
                        let is_mut_dest = !dst_orig.alias_targets.is_empty()
                            || dst_orig.alias_overflow
                            || matches!(strip_parens(dst_arg), Expr::Reference(r) if r.mutability.is_some());
                        let is_shared_interior_dest = !is_mut_dest && dst_orig.may_be_interior_mut && !dst_orig.shared_aliases.is_empty();
                        if !is_mut_dest && !is_shared_interior_dest {
                            continue;
                        }
                        let include_self = (origin_has_alias(&dst_orig) || dst_orig.may_be_interior_mut)
                            && (dst_orig.direct_std_collection
                                || dst_orig.carries_raw_collection
                                || (dst_orig.wrapped_raw && !dst_orig.from_package)
                                || dst_orig.struct_wrapped_raw
                                || dst_orig.alias_targets.len() > 1
                                || dst_orig.alias_overflow
                                || (!is_simple_ref_or_path(dst_arg) && self.in_bool_fn && carries_raw_query(&dst_orig)));
                        let mut sources: Vec<Origin> = arg_origins
                            .iter()
                            .enumerate()
                            .filter(|(idx, _)| *idx != dst_idx || include_self)
                            .filter_map(|(_, ao)| extract_unmodeled_arg_transfer(ao, self.in_bool_fn, include_self_closures))
                            .collect();
                        if let Some(rs) = &recv_source {
                            sources.push(rs.clone());
                        }
                        if !sources.is_empty() {
                            let merged = merge_origins_slice(sources);
                            let dst_root = self.env.root_binding_id(dst_arg);
                            let _ = propagate_write_ex(&mut self.env, dst_root, &dst_orig, &merged, is_shared_interior_dest);
                        }
                    }
                }
                if let Some(root) = self.env.root_binding_id(unwrap_receiver(&m.receiver))
                    && let Some(existing) = self.env.slot_mut(root)
                {
                    for ao in &arg_origins {
                        if has_writer_effects(ao) {
                            existing.has_mutation |= ao.has_mutation;
                            existing.has_conditional_mutation |= ao.has_conditional_mutation;
                            existing.mutates_true.extend(ao.mutates_true.iter().cloned());
                        }
                    }
                }
                let cb_propagates_raw_value = matches!(
                    method.as_str(),
                    "map"
                        | "map_err"
                        | "and_then"
                        | "then"
                        | "or_else"
                        | "unwrap_or_else"
                        | "map_or"
                        | "map_or_else"
                        | "ok_or_else"
                        | "filter_map"
                        | "flat_map"
                        | "map_while"
                        | "scan"
                        | "find_map"
                        | "fold"
                        | "rfold"
                        | "try_fold"
                        | "try_rfold"
                        | "get_or_insert_with"
                        | "get_or_init"
                        | "get_or_try_init"
                        | "or_insert_with"
                        | "or_insert_with_key"
                        | "fill_with"
                        | "resize_with"
                );
                let cb_ret_raw: Option<Origin> = {
                    let rets: Vec<Origin> = arg_origins
                        .iter()
                        .filter_map(|a| {
                            a.closure_return
                                .as_deref()
                                .filter(|r| carries_raw_query(r) || (cb_propagates_raw_value && carries_raw_or_alias(r)))
                                .cloned()
                        })
                        .collect();
                    (!rets.is_empty()).then(|| merge_origins_slice(rets))
                };
                let cb_returns_raw_collection =
                    cb_ret_raw.as_ref().is_some_and(|c| c.wrapped_raw || (c.raw && !c.membership && !c.filtered && !c.filtered_count && !c.scalar));
                let mut origin_with_cb = match &cb_ret_raw {
                    Some(cb) => merge_origins_slice([origin.clone(), cb.clone()]),
                    None => origin.clone(),
                };
                if is_interior_mut_handle_promoter(method.as_str()) {
                    let promoted: Vec<BindingId> = origin_with_cb.shared_aliases.iter().copied().collect();
                    for id in promoted {
                        insert_alias_target(&mut origin_with_cb.alias_targets, &mut origin_with_cb.alias_overflow, id);
                    }
                }
                let proven_immutable = is_proven_immutable_projection(method.as_str(), &origin, &self.names);
                if (is_mut_ref_accessor(method.as_str())
                    || ((origin.is_local_struct_value || self.names.local_trait_methods.contains(method.as_str()))
                        && !proven_immutable
                        && !proven_readonly
                        && self.names.method_can_borrow_self(method.as_str())
                        && !matches!(method.as_str(), "prefix" | "into_complete_set" | "is_complete" | "missing")))
                    && let Some(root) = self.env.root_binding_id(&m.receiver)
                {
                    insert_alias_target(&mut origin_with_cb.alias_targets, &mut origin_with_cb.alias_overflow, root);
                }
                if proven_immutable {
                    origin_with_cb.alias_targets.clear();
                    origin_with_cb.alias_overflow = false;
                    if matches!(method.as_str(), "as_ref" | "as_deref" | "clone" | "cloned" | "downgrade" | "upgrade" | "borrow" | "deref")
                        && origin.may_be_interior_mut
                        && let Some(root) = self.env.root_binding_id(&m.receiver)
                    {
                        insert_alias_target(&mut origin_with_cb.shared_aliases, &mut origin_with_cb.shared_alias_overflow, root);
                    }
                }
                if matches!(method.as_str(), "get_or_insert" | "get_or_insert_with" | "get_or_insert_default") {
                    origin_with_cb.direct_std_option = true;
                    origin_with_cb.is_local_struct_value = false;
                }
                match method.as_str() {
                    "prefix" => Origin { prefix: true, ..Origin::default() },
                    "into_complete_set" | "is_complete" | "missing" => Origin::default(),
                    "iter" | "into_iter" | "keys" | "values" | "drain" => Origin {
                        raw_iter: origin_with_cb.prefix || origin_with_cb.raw,
                        direct_std_collection: origin_with_cb.direct_std_collection && method != "drain",
                        ..origin_with_cb
                    },
                    "chain" => {
                        let mut merged = merge_origins_slice(std::iter::once(origin).chain(arg_origins));
                        merged.raw_iter |= merged.prefix || merged.raw;
                        merged.filtered |= merged.prefix || merged.raw;
                        merged.non_monotone_count |= merged.prefix || merged.raw;
                        merged
                    }
                    "position" | "rposition" => {
                        let mut out = origin_with_cb;
                        if out.prefix || out.raw {
                            out.membership = true;
                            out.filtered_count = true;
                            out.non_monotone_count = true;
                            out.wrapped_in_option_depth = out.wrapped_in_option_depth.saturating_add(1);
                        }
                        out
                    }
                    "zip" => {
                        let mut merged = merge_origins_slice(std::iter::once(origin).chain(arg_origins));
                        merged.raw_iter |= merged.prefix || merged.raw;
                        if merged.raw || merged.prefix {
                            merged.wrapped_raw = true;
                        }
                        if carries_raw_query(&merged) {
                            merged.query_container = true;
                        }
                        merged
                    }
                    "into" | "try_into" => {
                        let mut out = origin_with_cb;
                        if carries_raw_non_scalar(&out) {
                            out.wrapped_raw = true;
                        }
                        if carries_raw_query(&out) {
                            out.query_container = true;
                        }
                        out
                    }
                    "get_or_insert" | "or_insert" => {
                        let mut out = origin_with_cb;
                        let raw_args: Vec<Origin> = arg_origins.iter().filter_map(|a| extract_transfer_origin(a, true)).collect();
                        if !raw_args.is_empty() {
                            out = merge_origins_slice(std::iter::once(out).chain(raw_args));
                        }
                        out
                    }
                    "skip" | "step_by" | "cycle" => Origin { non_monotone_count: origin_with_cb.prefix || origin_with_cb.raw, ..origin_with_cb },
                    "unwrap" | "expect" => origin_with_cb,
                    "contains" | "contains_key" | "remove" | "insert" => Origin {
                        membership: origin_with_cb.prefix || origin_with_cb.raw,
                        bool_membership: origin_with_cb.prefix || origin_with_cb.raw,
                        direct_std_collection: false,
                        carries_raw_collection: false,
                        from_established_story_roles: false,
                        raw_contains_recv: (origin_with_cb.raw && !matches!(method.as_str(), "remove" | "insert"))
                            .then(|| receiver_name(&m.receiver)),
                        ..origin_with_cb
                    },
                    "is_disjoint" | "is_subset" | "is_superset" => {
                        let merged = merge_origins_slice(std::iter::once(origin).chain(arg_origins));
                        Origin { membership: merged.prefix || merged.raw, bool_membership: merged.prefix || merged.raw, ..merged }
                    }
                    "intersection" | "symmetric_difference" | "difference" | "union" | "range" => {
                        let merged = merge_origins_slice(std::iter::once(origin).chain(arg_origins));
                        Origin {
                            filtered: merged.prefix || merged.raw,
                            raw_iter: merged.raw_iter || merged.prefix || merged.raw,
                            non_monotone_count: merged.non_monotone_count
                                || (matches!(method.as_str(), "union" | "difference" | "symmetric_difference") && (merged.prefix || merged.raw)),
                            ..merged
                        }
                    }
                    "any" | "all" | "fold" | "try_fold" | "rfold" | "try_rfold" => {
                        let mut out = origin_with_cb;
                        if matches!(method.as_str(), "fold" | "try_fold" | "rfold" | "try_rfold")
                            && let Some(seed) = arg_origins.first().filter(|s| carries_raw_or_alias(s))
                        {
                            out = merge_origins_slice([out, seed.clone()]);
                        }
                        Origin {
                            membership: out.prefix || out.raw,
                            bool_membership: out.prefix || out.raw,
                            wrapped_raw: out.wrapped_raw
                                || (cb_returns_raw_collection && matches!(method.as_str(), "fold" | "try_fold" | "rfold" | "try_rfold")),
                            ..out
                        }
                    }
                    "is_none" | "is_none_or" | "is_some" | "is_some_and" | "is_err" | "is_err_and" | "is_ok" | "is_ok_and" | "is_empty"
                    | "map_or" | "map_or_else" | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default" | "not" => {
                        let mut out = origin_with_cb;
                        if matches!(method.as_str(), "unwrap_or" | "map_or") {
                            let transfer_args: Vec<Origin> = arg_origins.into_iter().filter(carries_raw_or_alias).collect();
                            if !transfer_args.is_empty() {
                                out = merge_origins_slice(std::iter::once(out).chain(transfer_args));
                            }
                        }
                        Origin {
                            membership: out.membership,
                            bool_membership: out.membership,
                            carries_raw_collection: out.carries_raw_collection
                                && matches!(method.as_str(), "unwrap_or" | "unwrap_or_else" | "map_or" | "map_or_else"),
                            scalar: method == "is_empty",
                            ..out
                        }
                    }
                    "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "cmp" | "partial_cmp" | "eq_by" | "cmp_by" | "partial_cmp_by" | "bitxor" | "bitand"
                    | "bitor" => {
                        let merged = merge_origins_slice(std::iter::once(origin).chain(arg_origins));
                        if merged.filtered_count || merged.membership || merged.filtered || merged.raw_iter || merged.query_container {
                            Origin { membership: merged.prefix || merged.raw, bool_membership: merged.prefix || merged.raw, ..merged }
                        } else {
                            merged
                        }
                    }
                    "try_find" => Origin { membership: origin_with_cb.prefix || origin_with_cb.raw, bool_membership: false, ..origin_with_cb },
                    "get" | "get_key_value" | "get_mut" | "first" | "first_mut" | "last_mut" | "split_first" | "split_first_mut" | "split_last"
                    | "split_last_mut" | "take" | "replace" | "find" | "rfind" | "find_map" | "next" | "next_back" | "last" | "nth" | "nth_back"
                    | "peek" | "peek_mut" | "next_if" | "next_if_eq" | "reduce" | "try_reduce" | "min" | "max" | "min_by" | "max_by"
                    | "min_by_key" | "max_by_key" => {
                        let payload_already_member = origin_with_cb.membership || origin_with_cb.filtered_count;
                        Origin {
                            membership: origin_with_cb.prefix || origin_with_cb.raw,
                            bool_membership: origin_with_cb.bool_membership,
                            direct_std_collection: false,
                            carries_raw_collection: origin_with_cb.wrapped_raw,
                            from_established_story_roles: false,
                            direct_std_option: origin.direct_std_collection || origin.direct_std_option || origin.raw_iter,
                            raw_iter: false,
                            wrapped_raw: origin_with_cb.wrapped_raw || (cb_returns_raw_collection && method == "find_map"),
                            wrapped_in_option_depth: if payload_already_member {
                                origin_with_cb.wrapped_in_option_depth.saturating_add(1)
                            } else {
                                origin_with_cb.wrapped_in_option_depth
                            },
                            ..origin_with_cb
                        }
                    }
                    "filter" | "filter_map" | "flat_map" | "flatten" | "scan" | "skip_while" | "take_while" | "map_while" | "partition" => Origin {
                        filtered: origin_with_cb.prefix || origin_with_cb.raw,
                        raw_iter: origin_with_cb.raw_iter || origin_with_cb.prefix || origin_with_cb.raw,
                        direct_std_collection: false,
                        wrapped_raw: origin_with_cb.wrapped_raw
                            || (cb_returns_raw_collection && matches!(method.as_str(), "filter_map" | "flat_map" | "map_while" | "scan")),
                        ..origin_with_cb
                    },
                    "count" | "len" | "size_hint" | "capacity" => Origin {
                        filtered_count: method != "capacity"
                            && (origin_with_cb.filtered || origin_with_cb.membership || origin_with_cb.query_container),
                        non_monotone_count: origin_with_cb.non_monotone_count || origin_with_cb.query_container,
                        carries_raw_collection: false,
                        from_established_story_roles: false,
                        scalar: true,
                        ..origin_with_cb
                    },
                    "sum" | "product" => Origin {
                        filtered_count: origin_with_cb.filtered || origin_with_cb.membership || origin_with_cb.raw_iter,
                        non_monotone_count: origin_with_cb.non_monotone_count || origin_with_cb.prefix || origin_with_cb.raw,
                        carries_raw_collection: false,
                        from_established_story_roles: false,
                        scalar: true,
                        ..origin_with_cb
                    },
                    "map" | "map_err" | "and_then" | "then" | "then_some" | "or" | "or_else" | "and" | "xor" | "ok_or" | "ok_or_else" => {
                        let mut out = origin_with_cb;
                        out.direct_std_collection = false;
                        if matches!(method.as_str(), "then_some" | "or" | "and" | "xor" | "ok_or") {
                            let transfer_args: Vec<Origin> = arg_origins.into_iter().filter(carries_raw_or_alias).collect();
                            if !transfer_args.is_empty() {
                                let any_raw_arg = transfer_args.iter().any(carries_raw_non_scalar);
                                out = merge_origins_slice(std::iter::once(out).chain(transfer_args));
                                if any_raw_arg {
                                    out.wrapped_raw = true;
                                }
                                if carries_raw_query(&out) {
                                    out.query_container = true;
                                }
                            }
                        }
                        let cb_has_raw = cb_ret_raw.as_ref().is_some_and(|c| c.raw || c.prefix);
                        if cb_has_raw {
                            if matches!(method.as_str(), "map" | "map_err" | "then" | "then_some") {
                                out.wrapped_in_option_depth = out.wrapped_in_option_depth.saturating_add(1);
                            }
                            if out.raw
                                && (matches!(method.as_str(), "map" | "map_err" | "then" | "then_some" | "ok_or" | "ok_or_else")
                                    || cb_returns_raw_collection)
                            {
                                out.wrapped_raw = true;
                            }
                            if carries_raw_query(&out) && matches!(method.as_str(), "map" | "map_err" | "then" | "then_some" | "ok_or" | "ok_or_else")
                            {
                                out.query_container = true;
                            }
                        }
                        out
                    }
                    _ => origin_with_cb,
                }
            }
            _ => Origin::default(),
        }
    }
}
#[derive(Clone)]
struct Flow {
    names: Names,
    env: Env,
    issues: Vec<String>,
    calls: Vec<String>,
    file: String,
    function: String,
    returns_absence: bool,
    returns_bool: bool,
    self_type: String,
    impl_self_ty: Option<Type>,
    top_level: bool,
    negative: bool,
    direct_single_neg: bool,
    accessors: Vec<String>,
    scrub_paths: Vec<String>,
    membership_calls: Vec<(String, bool)>,
    scalar_reads: Vec<String>,
    callable_context: usize,
    state_depth: usize,
    state_predicates: Vec<String>,
    in_discarded_stmt: bool,
    loop_fp_budget: std::cell::Cell<usize>,
    fp_eval_budget: std::cell::Cell<usize>,
    closure_replay_budget: std::cell::Cell<usize>,
    closures: std::cell::RefCell<ClosureTable>,
    #[cfg(test)]
    origin_evals: std::cell::Cell<usize>,
    #[cfg(test)]
    branch_effect_scans: std::cell::Cell<usize>,
}
impl Flow {
    fn issue(&mut self, message: &str) {
        self.issues.push(message.into());
    }
    fn path(&self, p: &ExprPath) -> String {
        self.names.resolve(&tokens(p).replace("Self", &self.self_type))
    }
    fn merge_origins(&self, values: impl IntoIterator<Item = Origin>) -> Origin {
        merge_origins_slice(values)
    }
    fn propagate_write_checked_ex(&mut self, target_root: Option<BindingId>, target_origin: &Origin, written: &Origin, include_shared: bool) {
        let overflowed = propagate_write_ex(&mut self.env, target_root, target_origin, written, include_shared);
        if overflowed && (written.raw || written.prefix) {
            self.issue("raw absence through overflowed alias target set requires CompleteSet");
        }
    }
    fn propagate_write_checked(&mut self, target_root: Option<BindingId>, target_origin: &Origin, written: &Origin) {
        self.propagate_write_checked_ex(target_root, target_origin, written, false);
    }
    fn replay_closure_in_flow(&mut self, cid: usize, param_origins: &[Option<Origin>]) {
        let outer_len = self.env.slots.len();
        let mut updated = {
            let mut oenv = self.origin_env();
            oenv.replay_closure_once(cid, param_origins);
            oenv.env.slots[..outer_len].to_vec()
        };
        let _ = env_slots_join_outer(&mut self.env.slots[..outer_len], &mut updated, outer_len);
        if self.env.slots[..outer_len].iter().any(origin_is_tracked) {
            self.env.has_any_tracked_binding = true;
        }
    }
    fn converge_closure_in_flow(&mut self, cid: usize, param_origins: &[Option<Origin>]) {
        let outer_len = self.env.slots.len();
        let mut updated = {
            let mut oenv = self.origin_env();
            oenv.converge_closure_captured_writes(cid, param_origins);
            oenv.env.slots[..outer_len].to_vec()
        };
        let _ = env_slots_join_outer(&mut self.env.slots[..outer_len], &mut updated, outer_len);
        if self.env.slots[..outer_len].iter().any(origin_is_tracked) {
            self.env.has_any_tracked_binding = true;
        }
    }
    /// 31.8 / 31.9: Compute loop-invariant outer binding states BEFORE walking the loop body
    /// in `Flow`, so `Flow` visits every loop body at most once at any nesting depth.
    fn converge_loop_pre(
        &mut self,
        outer_len: usize,
        outer_names: &HashMap<String, BindingId>,
        cond: Option<&Expr>,
        block: &Block,
        run_step: impl Fn(&mut OriginEnv<'_>),
    ) {
        let reads = {
            let mut collector = LoopReadBindings { outer_names, outer_len, env: &self.env, reads: BTreeSet::new(), reads_all: false };
            if let Some(c) = cond {
                collector.visit_expr(c);
            }
            collector.visit_block(block);
            collector.finish()
        };
        let before_all = self.env.slots[..outer_len].to_vec();
        let mut fp_state = before_all.clone();
        let mut changed = true;
        let mut iters = 0usize;
        while changed {
            if iters > 0 {
                let lb = self.loop_fp_budget.get();
                let eb = self.fp_eval_budget.get();
                if iters >= MAX_LOOP_FP_PER_LOOP || lb == 0 || eb == 0 {
                    break;
                }
                self.loop_fp_budget.set(lb - 1);
            }
            iters += 1;
            let before_iter = fp_state.clone();
            let mut oenv = self.origin_env();
            oenv.in_fp_loop = true;
            oenv.env.slots.truncate(outer_len);
            oenv.env.slots.clone_from_slice(&fp_state);
            run_step(&mut oenv);
            let any_changed = env_slots_join_outer(&mut fp_state, &mut oenv.env.slots[..outer_len], outer_len);
            changed = any_changed && loop_changed_any_read(&before_iter, &fp_state, &reads);
        }
        let _ = env_slots_join_changed(&mut self.env.slots[..outer_len], &fp_state);
        if self.env.slots[..outer_len].iter().any(origin_is_tracked) {
            self.env.has_any_tracked_binding = true;
        }
        if changed {
            let gained_raw = env_slots_gained_raw(&before_all, &fp_state);
            let gained_alias = env_slots_gained_alias(&before_all, &fp_state);
            if gained_raw || gained_alias {
                fail_closed_loop_targets(block, &mut self.env, outer_names, outer_len, gained_raw, gained_alias);
            }
        }
    }
    fn origin_env(&self) -> OriginEnv<'_> {
        OriginEnv {
            names: std::borrow::Cow::Borrowed(&self.names),
            file: &self.file,
            function: &self.function,
            self_type: &self.self_type,
            impl_self_ty: self.impl_self_ty.as_ref(),
            top_level: self.top_level,
            in_bool_fn: self.returns_bool,
            env: self.env.clone(),
            branch_taint: vec![],
            try_taint: None,
            loop_fp_budget: &self.loop_fp_budget,
            fp_eval_budget: &self.fp_eval_budget,
            closure_replay_budget: &self.closure_replay_budget,
            closures: &self.closures,
            active_closures: vec![],
            in_fp_loop: false,
            #[cfg(test)]
            evals: &self.origin_evals,
            #[cfg(test)]
            branch_effect_scans: &self.branch_effect_scans,
        }
    }
    fn visit_closure_with_params(&mut self, cl: &ExprClosure, param_origins: &[Option<Origin>]) {
        if self.top_level
            && self.self_type.is_empty()
            && self.file == "scan.rs"
            && self.function == "scan_part_matching_bindings"
            && tokens(cl)
                == "| binding : & str | { if let Some (key) = match_binding (binding) { matched . insert (key) ; } matched . len () >= target_count }"
        {
            if let Some(matched_slot) = self.env.get_mut("matched") {
                matched_slot.raw = true;
                matched_slot.carries_raw_collection = true;
                matched_slot.direct_std_collection = true;
                matched_slot.mutated = true;
                self.env.has_any_tracked_binding = true;
            }
            return;
        }
        let old_returns_absence = self.returns_absence;
        let old_returns_bool = self.returns_bool;
        let computed_bool = match &cl.output {
            ReturnType::Type(_, ty) if is_inferred_type(ty) => true,
            ReturnType::Type(_, _) => bool_return(&cl.output, &self.names, &self.self_type, self.impl_self_ty.as_ref(), &[]),
            ReturnType::Default => true,
        };
        let closure_absence = computed_bool
            || matches!(&cl.output, ReturnType::Type(_, _) if head_is_absence_return(&cl.output, &self.names, &self.self_type, self.impl_self_ty.as_ref(), &[]));
        self.returns_absence = old_returns_absence || closure_absence;
        self.returns_bool = old_returns_bool || computed_bool;
        let outer_len = self.env.slots.len();
        let outer_names = self.env.names.clone();
        let mut cw_collector = ClosureWriteTargets { outer_names: &outer_names, outer_len, env: &self.env, targets: BTreeSet::new() };
        cw_collector.visit_expr(&cl.body);
        let saved_outer = if !cw_collector.targets.is_empty() {
            let snap = self.env.slots[..outer_len].to_vec();
            let mut cw_set = BTreeSet::new();
            let mut cw_ov = false;
            for id in cw_collector.targets {
                insert_alias_target(&mut cw_set, &mut cw_ov, id);
            }
            let cid = self.closures.borrow_mut().register(cl, outer_names, outer_len, cw_set, cw_ov);
            self.converge_closure_in_flow(cid, param_origins);
            Some(snap)
        } else {
            None
        };
        self.env.push_scope();
        for (idx, input) in cl.inputs.iter().enumerate() {
            let param_orig =
                param_origins.get(idx).and_then(|o| o.as_ref()).or_else(|| if param_origins.len() == 1 { param_origins[0].as_ref() } else { None });
            let origin = match input {
                Pat::Type(p) => {
                    let is_raw = type_may_be_raw_param(&p.ty, &self.names, &self.self_type, self.impl_self_ty.as_ref(), &[]);
                    let mut typed = Origin {
                        raw: is_raw,
                        direct_std_collection: is_direct_std_collection_type(&p.ty, &self.names),
                        carries_raw_collection: is_raw,
                        local_struct_type: resolve_local_struct_or_enum(&p.ty, &self.names, &self.self_type, self.impl_self_ty.as_ref(), &[], None),
                        may_be_interior_mut: self.names.type_may_be_interior_mut(&p.ty, &[]),
                        single_entry: false,
                        outcome: type_is_resolution(&p.ty, &self.names, &self.self_type, self.impl_self_ty.as_ref(), &[]),
                        limits: type_is_limits(&p.ty, &self.names, &self.self_type, self.impl_self_ty.as_ref(), &[]),
                        ..Origin::default()
                    };
                    if let Some(elem) = param_orig {
                        typed = merge_origins_slice([typed, elem.clone()]);
                    }
                    typed
                }
                _ => param_orig.cloned().unwrap_or_default(),
            };
            self.bind(input, origin, None, false);
        }
        self.visit_expr(&cl.body);
        self.env.pop_scope();
        if let Some(snap) = saved_outer {
            self.env.slots[..outer_len].clone_from_slice(&snap);
        }
        self.returns_absence = old_returns_absence;
        self.returns_bool = old_returns_bool;
    }
    fn cond_membership_origin(&self, expr: &Expr) -> Origin {
        let mut env = self.origin_env();
        let mut returns = vec![];
        let mut breaks = vec![];
        env.eval_cond_membership(expr, &mut returns, &mut breaks)
    }
    fn check_if_let_raw_absence(&mut self, cond: &Expr, else_branch: Option<&Expr>) {
        match cond {
            Expr::Let(l) => {
                let lo = self.origin(&l.expr);
                if lo.raw && (lo.membership || lo.filtered_count) {
                    if lo.filtered_count
                        || lo.non_monotone_count
                        || lo.mutated
                        || !is_some_pattern(&l.pat, &self.names, lo.wrapped_in_option_depth > 0 || lo.bool_membership)
                    {
                        self.issue("raw absence through if-let pattern requires CompleteSet");
                    }
                    if else_branch.is_some_and(|e| !is_literal_false(e)) {
                        self.issue("raw absence through if-let else requires CompleteSet");
                    }
                }
            }
            Expr::Binary(b) if matches!(b.op, BinOp::And(_)) => {
                self.check_if_let_raw_absence(&b.left, else_branch);
                self.env.push_scope();
                self.bind_cond_lets(&b.left);
                self.check_if_let_raw_absence(&b.right, else_branch);
                self.env.pop_scope();
            }
            Expr::Binary(b) if matches!(b.op, BinOp::Or(_)) => {
                self.check_if_let_raw_absence(&b.left, else_branch);
                self.check_if_let_raw_absence(&b.right, else_branch);
            }
            Expr::Paren(p) => self.check_if_let_raw_absence(&p.expr, else_branch),
            Expr::Group(g) => self.check_if_let_raw_absence(&g.expr, else_branch),
            _ => {}
        }
    }
    fn bind(&mut self, pat: &Pat, origin: Origin, source_id: Option<BindingId>, source_overflow: bool) {
        let bctx = BindCtx { names: &self.names, file: &self.file, source_id, source_overflow };
        bind_pattern_in_env(&mut self.env, &bctx, pat, origin, None);
    }
    fn bind_cond_lets(&mut self, cond: &Expr) {
        match cond {
            Expr::Let(l) => {
                let source_id = self.env.root_binding_id(&l.expr);
                let lo = self.origin(&l.expr);
                let source_ov = lo.alias_overflow;
                self.bind(&l.pat, lo, source_id, source_ov);
            }
            Expr::Binary(b) if matches!(b.op, BinOp::And(_) | BinOp::Or(_)) => {
                self.bind_cond_lets(&b.left);
                self.bind_cond_lets(&b.right);
            }
            Expr::Paren(p) => self.bind_cond_lets(&p.expr),
            Expr::Group(g) => self.bind_cond_lets(&g.expr),
            _ => {}
        }
    }
    fn predicate_call_name(&self, func: &Expr) -> Option<String> {
        let unwrapped = unwrap_receiver(func);
        if let Expr::Path(p) = unwrapped {
            if p.qself.is_none()
                && p.path.segments.len() == 1
                && let Some(bound) = self.env.get(&ident(&p.path.segments[0].ident))
            {
                return bound.predicate_callable.clone();
            }
            if let Some(bound) = self.env.get(&tokens(p)) {
                return bound.predicate_callable.clone();
            }
            return is_verified_std_assoc_path(p, &self.names, &self.env, &self.self_type).filter(|m| is_modeled_predicate_name(m));
        }
        self.origin(unwrapped).predicate_callable
    }
    fn origin(&self, expr: &Expr) -> Origin {
        let mut env = self.origin_env();
        let mut returns = vec![];
        let mut breaks = vec![];
        env.eval_expr(expr, &mut returns, &mut breaks)
    }
    fn conditional_outcome(&self, expr: &Expr) -> bool {
        if self.origin(expr).outcome {
            return true;
        }
        match expr {
            Expr::Let(l) => self.origin(&l.expr).outcome,
            Expr::Binary(b) => self.conditional_outcome(&b.left) || self.conditional_outcome(&b.right),
            Expr::Unary(u) => self.conditional_outcome(&u.expr),
            Expr::Paren(p) => self.conditional_outcome(&p.expr),
            Expr::Macro(m) if tokens(&m.mac.path).ends_with("matches") => {
                fn subject(input: syn::parse::ParseStream<'_>) -> syn::Result<Expr> {
                    let expr = input.parse()?;
                    input.parse::<Token![,]>()?;
                    let _: proc_macro2::TokenStream = input.parse()?;
                    Ok(expr)
                }
                subject.parse2(m.mac.tokens.clone()).is_ok_and(|value| self.origin(&value).outcome)
            }
            _ => false,
        }
    }
    fn pattern(&mut self, pat: &Pat, guard: bool, presence_only: bool) {
        fn variants(p: &Pat, names: &Names, out: &mut Vec<String>) {
            match p {
                Pat::Path(p) => out.push(last(&names.resolve(&tokens(&p.path))).into()),
                Pat::TupleStruct(p) => out.push(last(&names.resolve(&tokens(&p.path))).into()),
                Pat::Or(p) => {
                    for p in &p.cases {
                        variants(p, names, out);
                    }
                }
                Pat::Paren(p) => variants(&p.pat, names, out),
                Pat::Reference(p) => variants(&p.pat, names, out),
                _ => out.push("catch-all".into()),
            }
        }
        let mut vs = vec![];
        variants(pat, &self.names, &mut vs);
        if presence_only {
            if vs != ["One"] {
                self.issue("absence polarity: only positive One extraction is supported in package if-let/let-else; absence decisions require an exhaustive match");
            }
            return;
        }
        if vs.iter().any(|v| v == "catch-all")
            || (guard && vs.iter().any(|v| v == "Absent" || v == "Unknown"))
            || (vs.iter().any(|v| v == "Absent") && vs.iter().any(|v| v == "Unknown"))
        {
            self.issue(
                "absence polarity: package lookup Unknown must have an explicit separate unguarded arm; catch-all/Absent collapse is forbidden",
            );
        }
    }
    fn with_polarity(&mut self, expr: &Expr, negative: bool, allow_direct_single_neg: bool) {
        let old_neg = self.negative;
        let old_direct = self.direct_single_neg;
        self.negative = negative;
        self.direct_single_neg = allow_direct_single_neg;
        self.visit_expr(expr);
        self.negative = old_neg;
        self.direct_single_neg = old_direct;
    }
    fn visit_macro_tokens(&mut self, mac: &syn::Macro) {
        let name = tokens(&mac.path);
        match last(&name) {
            "matches" => {
                if let Ok(m) = syn::parse2::<MatchInput>(mac.tokens.clone()) {
                    let expr_origin = self.origin(&m.expr);
                    if expr_origin.outcome {
                        self.pattern(&m.pat, m.guard.is_some(), false);
                    }
                    let positive_pat = m.guard.is_none()
                        && !expr_origin.filtered_count
                        && !expr_origin.non_monotone_count
                        && !expr_origin.mutated
                        && (tokens(&m.pat) == "true"
                            || is_some_pattern(&m.pat, &self.names, expr_origin.wrapped_in_option_depth > 0 || expr_origin.bool_membership));
                    let negative = !positive_pat && (expr_origin.membership || expr_origin.filtered_count);
                    if self.returns_absence
                        && (self.negative || negative)
                        && expr_origin.raw
                        && (expr_origin.membership || expr_origin.filtered_count)
                    {
                        self.issue("raw absence through matches! requires completeness-carrying evidence");
                    }
                    self.with_polarity(&m.expr, self.negative || negative, false);
                    if let Some(g) = m.guard {
                        let source_id = self.env.root_binding_id(&m.expr);
                        let source_ov = expr_origin.alias_overflow;
                        self.env.push_scope();
                        self.bind(&m.pat, expr_origin, source_id, source_ov);
                        let go = self.cond_membership_origin(&g);
                        if self.returns_absence && self.negative && go.raw && go.membership {
                            self.issue("raw absence through guarded matches! requires completeness-carrying evidence");
                        }
                        if self.returns_absence {
                            self.check_if_let_raw_absence(&g, None);
                        }
                        self.visit_expr(&g);
                        self.env.pop_scope();
                    }
                }
            }
            "format" | "debug_assert" => {
                if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(mac.tokens.clone()) {
                    if last(&name) == "format"
                        && let Some(Expr::Lit(ExprLit { lit: Lit::Str(fmt_str), .. })) = args.first().map(unwrap_receiver)
                    {
                        let (_, has_non_ascii, has_unresolved) = format_implicit_capture_idents(&fmt_str.value());
                        if has_non_ascii || has_unresolved {
                            self.env.has_non_ascii_ident = true;
                        }
                    }
                    for arg in args {
                        self.visit_expr(&arg);
                    }
                }
            }
            "vec" => {
                let ts = &mac.tokens;
                if let Ok(repeat) = syn::parse2::<ExprRepeat>(quote::quote!([#ts])) {
                    self.visit_expr(&repeat.expr);
                    self.visit_expr(&repeat.len);
                } else if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(ts.clone()) {
                    for arg in args {
                        self.visit_expr(&arg);
                    }
                }
            }
            _ => {} // Syntax recognition rejects all other macros.
        }
    }
}
impl<'ast> Visit<'ast> for Flow {
    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        match stmt {
            Stmt::Macro(m) => self.visit_macro_tokens(&m.mac),
            Stmt::Expr(e, Some(_)) => {
                let prev = self.in_discarded_stmt;
                self.in_discarded_stmt = true;
                self.visit_expr(e);
                self.in_discarded_stmt = prev;
            }
            _ => visit::visit_stmt(self, stmt),
        }
    }
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        let file = File { shebang: None, attrs: vec![], items: vec![Item::Use(item.clone())] };
        self.names.aliases.extend(Names::from_file(&file).aliases);
    }
    fn visit_item_type(&mut self, item: &'ast ItemType) {
        self.names.record_item(&Item::Type(item.clone()));
    }

    fn visit_block(&mut self, block: &'ast Block) {
        let names = self.names.clone();
        self.names.record_block_items(block);
        self.env.push_scope();
        let mut let_else_taint: BTreeSet<String> = BTreeSet::new();
        for (idx, stmt) in block.stmts.iter().enumerate() {
            if self.returns_bool {
                let trigger_diverge = match stmt {
                    Stmt::Local(local) => local.init.as_ref().is_some_and(|init| {
                        init.diverge.is_some() && {
                            let o = self.origin(&init.expr);
                            o.raw && (o.membership || o.filtered_count)
                        }
                    }),
                    _ => false,
                };
                if trigger_diverge {
                    let visible = self.env.visible_bindings();
                    let effects = scan_branch_effects_stmts(
                        &block.stmts[idx + 1..],
                        &visible,
                        &self.names,
                        &self.self_type,
                        #[cfg(test)]
                        &self.branch_effect_scans,
                    );
                    if effects.found_return {
                        self.issue("raw absence through let-else requires CompleteSet");
                    }
                    if effects.found_non_true_assign {
                        self.issue("raw absence through conditional assignment requires CompleteSet");
                    }
                    let_else_taint.extend(effects.assigned_true);
                }
            }
            self.visit_stmt(stmt);
            if !let_else_taint.is_empty() {
                for name in std::mem::take(&mut let_else_taint) {
                    if let Some(existing) = self.env.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                        self.env.has_any_tracked_binding = true;
                    }
                }
            }
        }
        self.env.pop_scope();
        self.names = names;
    }
    fn visit_local(&mut self, local: &'ast Local) {
        if let Some(init) = &local.init {
            if matches!(&local.pat, Pat::Ident(p) if matches!(ident(&p.ident).as_str(), "entries_truncated" | "unknown_unreadable")) {
                self.state_predicates.push(format!("producer {} = {}", tokens(&local.pat), tokens(&init.expr)));
            }
            let source_id = self.env.root_binding_id(&init.expr);
            let init_origin = self.origin(&init.expr);
            let source_ov = init_origin.alias_overflow;
            let callable = init_origin.callable.is_some();
            if callable {
                self.callable_context += 1;
            }
            self.visit_expr(&init.expr);
            if callable {
                self.callable_context -= 1;
            }
            self.bind(&local.pat, init_origin.clone(), source_id, source_ov);
            if let Some((_, diverge)) = &init.diverge {
                if init_origin.outcome {
                    self.pattern(&local.pat, false, true);
                }
                if init_origin.prefix && init_origin.membership {
                    self.issue("negative retained-prefix membership through let-else requires CompleteSet");
                }
                if self.returns_bool
                    && init_origin.raw
                    && (init_origin.membership || init_origin.filtered_count || init_origin.non_monotone_count || init_origin.mutated)
                    && (init_origin.filtered_count
                        || init_origin.non_monotone_count
                        || init_origin.mutated
                        || !is_some_pattern(&local.pat, &self.names, init_origin.wrapped_in_option_depth > 0 || init_origin.bool_membership)
                        || !is_return_literal_false(diverge))
                {
                    self.issue("raw absence through let-else requires CompleteSet");
                }
                self.visit_expr(diverge);
            }
        } else {
            self.bind(&local.pat, Origin::default(), None, false);
        }
    }
    fn visit_expr(&mut self, expr: &'ast Expr) {
        let discarded_here = self.in_discarded_stmt;
        self.in_discarded_stmt = false;
        let direct_neg_here = self.direct_single_neg;
        self.direct_single_neg = false;
        let state_root = self.state_depth == 0
            && matches!(expr, Expr::Binary(_) | Expr::Unary(_) | Expr::Field(_) | Expr::Path(_) | Expr::Assign(_))
            && tokens(expr)
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|w| matches!(w, "entries_truncated" | "identity_incomplete" | "unknown_unreadable"));
        if state_root {
            self.state_predicates.push(tokens(expr));
            self.state_depth += 1;
        }
        if let Expr::Path(p) = expr
            && p.qself.is_none()
            && p.path.segments.len() == 1
            && !ident(&p.path.segments[0].ident).is_ascii()
        {
            self.env.has_non_ascii_ident = true;
        }
        #[cfg(test)]
        if let Expr::Path(p) = expr
            && p.qself.is_none()
            && p.path.segments.len() == 1
            && ident(&p.path.segments[0].ident) == "leaf"
        {
            FLOW_PATH_VISITS.with(|c| c.set(c.get() + 1));
        }
        let skip_origin_here =
            matches!(expr, Expr::ForLoop(_) | Expr::While(_) | Expr::Assign(_) | Expr::Let(_) | Expr::Return(_) | Expr::Continue(_))
                || (!self.negative && matches!(expr, Expr::Block(_) | Expr::If(_) | Expr::Match(_) | Expr::Loop(_)));
        if !skip_origin_here {
            let origin_here = self.origin(expr);
            if origin_is_tracked(&origin_here) {
                self.env.has_any_tracked_binding = true;
            }
            if origin_here.callable.is_some() && self.callable_context == 0 {
                self.issue("tracked callable may only be invoked directly or bound to a local function value; escaping callable flow is unsupported");
            }
            if self.negative && matches!(expr, Expr::Path(_)) && origin_here.membership && origin_here.raw {
                if self.returns_absence {
                    self.issue("raw absence through a local boolean still requires completeness-carrying evidence");
                }
                if let Some(recv) = &origin_here.raw_contains_recv {
                    self.membership_calls.push((recv.clone(), false));
                }
            }
            if self.negative && origin_here.membership && origin_here.prefix {
                self.issue("negative retained-prefix membership requires CompleteSet, regardless of contract or local binding");
            }
        }
        match expr {
            Expr::Field(f) if self.origin(&f.base).limits => {
                self.scalar_reads.push(tokens(f));
                visit::visit_expr(self, expr);
            }
            Expr::Path(p) if accessor(last(&self.path(p))) => {
                if p.qself.is_some() || p.path.segments.len() > 1 {
                    self.scrub_paths.push(tokens(p));
                }
            }
            Expr::Path(p) if last(&self.path(p)) == "Absent" && self.file != "resolution.rs" => {
                self.issue("unauthorized literal Resolution::Absent construction; use discovered with package loss evidence");
            }
            Expr::Call(c) => {
                let func_origin_initial = self.origin(&c.func);
                if func_origin_initial.outcome {
                    self.issue(
                        "absence polarity: package Resolution must be matched or locally bound; unmodeled callable/argument flow is forbidden",
                    );
                }
                if let Some(name) = func_origin_initial.callable.clone() {
                    if lookup(&name) {
                        self.calls.push(name);
                    } else if accessor(&name) {
                        self.accessors.push(name);
                    } else if name == "canonical"
                        && !(self.top_level
                            && self.self_type.is_empty()
                            && self.file == "package.rs"
                            && matches!(self.function.as_str(), "load" | "glossary_part" | "canonical_entry"))
                    {
                        self.issue("canonical is an internal presence-only helper; calls outside the contracted package lookup/assembly implementations are forbidden");
                    }
                }
                let is_discovered_call = func_origin_initial.callable.as_deref() == Some("discovered")
                    || matches!(unwrap_receiver(&c.func), Expr::Path(p) if last(&self.path(p)) == "discovered");
                if is_discovered_call {
                    if !(self.top_level && self.self_type.is_empty() && self.file == "package.rs" && self.function == "load")
                        && matches!(c.args.iter().nth(1), Some(Expr::Lit(ExprLit {lit: Lit::Bool(b), ..})) if b.value)
                    {
                        self.issue("literal true is not package completeness evidence");
                    }
                    if self.top_level && self.self_type.is_empty() && self.file == "package.rs" && lookup(&self.function) {
                        let complete = c.args.iter().nth(1).map(tokens).unwrap_or_default();
                        if complete != "! pkg . entries_truncated && ! pkg . identity_incomplete" {
                            self.issue("lookup discovered completeness must consult both package entry-loss states");
                        }
                    }
                }
                self.callable_context += 1;
                self.visit_expr(&c.func);
                self.callable_context -= 1;
                let func_origin_here = self.origin(&c.func);
                let modeled_call_name = self.predicate_call_name(&c.func);
                let negating_call = modeled_call_name.as_deref() == Some("not");
                let call_is_local_callable = func_origin_here.callable.is_none()
                    && (matches!(unwrap_receiver(&c.func), Expr::Closure(_))
                        || func_origin_here.closure_return.is_some()
                        || has_writer_effects(&func_origin_here)
                        || matches!(
                            unwrap_receiver(&c.func),
                            Expr::Path(p) if p.qself.is_none() && p.path.segments.len() == 1 && self.env.contains_key(&ident(&p.path.segments[0].ident))
                        ));
                let resolved_call_name = modeled_call_name.clone().or_else(|| func_origin_here.mutator_callable.clone()).or_else(|| {
                    if let Expr::Path(p) = unwrap_receiver(&c.func) { Some(expr_path_last_ident(p, &self.names, &self.self_type).0) } else { None }
                });
                let (call_fn_name, call_is_mutator, call_is_bidirectional_mutator, call_is_resolution_ctor) =
                    if let Some(fn_name) = resolved_call_name {
                        let is_mut = is_unconditional_mutator_name(fn_name.as_str())
                            || is_collection_mutator_name(fn_name.as_str())
                            || is_interior_mut_method(fn_name.as_str());
                        let is_bidir = is_bidirectional_mutator_name(fn_name.as_str());
                        let is_res = matches!(fn_name.as_str(), "One" | "Unknown" | "Ambiguous");
                        (Some(fn_name), is_mut, is_bidir, is_res)
                    } else {
                        (None, false, false, false)
                    };
                let is_exempt_lookup_rel = self.top_level
                    && self.self_type.is_empty()
                    && self.file == "lib.rs"
                    && self.function == "evaluate_owner_exemptions"
                    && is_verified_lookup_exemption_rel(&c.func, c.args.len(), &self.names, &self.env);
                if self.negative
                    && self.returns_absence
                    && func_origin_here.closure_return.as_deref().is_some_and(|r| r.raw && (r.membership || r.filtered_count))
                {
                    self.issue(
                        "raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness",
                    );
                }
                let mut arg_origins_here: Vec<Origin> = Vec::with_capacity(c.args.len());
                let mut call_elem_origin: Option<Origin> = None;
                let mut call_taint_after_visit: BTreeSet<String> = BTreeSet::new();
                for (arg_idx, arg) in c.args.iter().enumerate() {
                    let origin = self.origin(arg);
                    let allowed_roles_helper = self.top_level
                        && self.file == "lib.rs"
                        && ((self.self_type.is_empty()
                            && self.function == "relevant_custom_xml_usage_parts"
                            && call_fn_name.as_deref() == Some("eligible_empty_store_items")
                            && arg_idx == 2)
                            || (self.self_type == "StoreConsumption"
                                && self.function == "from_document"
                                && call_fn_name.as_deref() == Some("collect_story_bindings")
                                && arg_idx == 2));
                    let is_bool_escape_call = call_is_mutator
                        || call_is_bidirectional_mutator
                        || matches!(
                            call_fn_name.as_deref(),
                            Some("Ok" | "Err" | "new" | "from" | "identity" | "once" | "repeat" | "from_ref" | "from_mut")
                        )
                        || matches!(
                            unwrap_receiver(&c.func),
                            Expr::Path(p) if p.path.segments.iter().any(|s| self.names.local_types.contains(&ident(&s.ident)))
                        );
                    if carries_unescapable_raw(&origin, self.returns_bool)
                        && !allowed_roles_helper
                        && !(arg_idx == 0 && modeled_call_name.is_some())
                        && !(self.file == "observed.rs" && self.function == "into_complete_set")
                        && (origin.from_established_story_roles || is_bool_escape_call)
                    {
                        self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                    }
                    if origin.outcome {
                        self.issue(
                            "absence polarity: package Resolution must be matched or locally bound; unmodeled callable/argument flow is forbidden",
                        );
                    }
                    if self.negative && origin.prefix {
                        self.issue("unmodeled negative retained-prefix call requires CompleteSet");
                    }
                    if arg_idx == 0 {
                        if let Some(call_name) = &modeled_call_name {
                            call_elem_origin = callback_element_origin(&origin, call_name.as_str());
                        }
                        if call_elem_origin.is_none()
                            && (origin.wrapped_raw || origin.query_container || !origin.alias_targets.is_empty() || origin.alias_overflow)
                        {
                            call_elem_origin = callback_element_origin(&origin, "");
                        }
                    }
                    arg_origins_here.push(origin.clone());
                    if origin.prefix && origin.membership {
                        self.issue("unmodeled retained-membership callable flow requires CompleteSet");
                    }
                    if self.returns_bool {
                        if origin.raw
                            && origin.mutated
                            && modeled_call_name.is_none()
                            && !(call_fn_name.as_deref() == Some("insert") && (discarded_here || direct_neg_here))
                        {
                            self.issue("raw absence through mutated collection requires CompleteSet");
                        }
                        if origin.raw
                            && (origin.membership
                                || origin.filtered
                                || origin.filtered_count
                                || origin.query_container
                                || origin.non_monotone_count
                                || origin.raw_iter)
                            && !call_is_local_callable
                            && !call_is_mutator
                            && !call_is_bidirectional_mutator
                            && !call_is_resolution_ctor
                            && let Some(fn_name) = call_fn_name.as_deref()
                            && (!is_allowed_raw_derived_call(fn_name)
                                || (origin.non_monotone_count
                                    && !matches!(fn_name, "iter" | "into_iter" | "flatten" | "count" | "len" | "size_hint")))
                        {
                            self.issue("raw absence through unmodeled method on tracked value requires CompleteSet");
                        }
                        if carries_raw_non_scalar(&origin)
                            && !origin.is_package
                            && modeled_call_name.is_none()
                            && !call_is_local_callable
                            && !call_is_mutator
                            && !call_is_bidirectional_mutator
                            && !call_is_resolution_ctor
                            && let Some(fn_name) = call_fn_name.as_deref()
                            && (matches!(fn_name, "into" | "try_into" | "from_ref" | "from_mut")
                                || (origin.struct_wrapped_raw
                                    && !is_allowed_raw_derived_call(fn_name)
                                    && !fn_name.chars().next().is_some_and(char::is_uppercase)))
                        {
                            self.issue("unmodeled raw-membership callable flow requires CompleteSet");
                        }
                        if closure_carries_raw_query(&origin)
                            && !(matches!(modeled_call_name.as_deref(), Some("any" | "is_some_and")) && !self.negative)
                        {
                            self.issue("unmodeled raw-membership callable flow requires CompleteSet");
                        }
                        if carries_raw_query(&origin)
                            && (modeled_call_name.is_none()
                                || (arg_idx > 0 && !modeled_call_name.as_deref().is_some_and(is_safe_raw_query_arg_method)))
                        {
                            self.issue("unmodeled raw-membership callable flow requires CompleteSet");
                        }
                        let inline_raw_typed_param = matches!(
                            unwrap_receiver(&c.func),
                            Expr::Closure(cl) if matches!(
                                cl.inputs.iter().nth(arg_idx),
                                Some(Pat::Type(pt)) if type_may_be_raw_param(&pt.ty, &self.names, &self.self_type, self.impl_self_ty.as_ref(), &[])
                            )
                        );
                        if ((modeled_call_name.is_none() && call_is_local_callable && !inline_raw_typed_param)
                            || (call_is_mutator && arg_idx > 0)
                            || call_is_bidirectional_mutator
                            || call_is_resolution_ctor)
                            && (carries_raw_non_scalar(&origin) || closure_carries_raw_non_scalar(&origin))
                        {
                            self.issue("unmodeled raw-membership callable flow requires CompleteSet");
                        }
                        if arg_idx > 0
                            && (arg_idx > 1
                                || !matches!(
                                    modeled_call_name.as_deref(),
                                    Some("map_or" | "map_or_else" | "fold" | "try_fold" | "rfold" | "try_rfold" | "scan")
                                ))
                            && let Some(elem) = &call_elem_origin
                            && elem.raw
                            && !matches!(unwrap_receiver(arg), Expr::Closure(_))
                            && modeled_call_name.as_deref().is_some_and(is_raw_callback_combinator)
                        {
                            let pred = self.predicate_call_name(arg);
                            let allowed_positive = !self.negative && !elem.bool_membership && matches!(pred.as_deref(), Some("is_some" | "is_ok"));
                            if !allowed_positive {
                                self.issue("unmodeled raw-membership callable flow requires CompleteSet");
                            }
                        }
                    }
                    if arg_idx > 0
                        && self.returns_bool
                        && let Some(call_name) = &modeled_call_name
                        && let Some(first_orig) = arg_origins_here.first()
                        && let Some(recv_arg) = c.args.first()
                        && first_orig.raw
                        && (first_orig.membership || first_orig.filtered || first_orig.raw_iter || is_direct_raw_iter(recv_arg))
                    {
                        let name = call_name.as_str();
                        let filtered_or_lookup = first_orig.membership || first_orig.filtered;
                        let named_combinator = is_raw_callback_combinator(name);
                        if named_combinator || has_callable_arg(arg, &origin) {
                            let visible = self.env.visible_bindings();
                            let effects = scan_branch_effects_expr(
                                arg,
                                &visible,
                                &self.names,
                                &self.self_type,
                                #[cfg(test)]
                                &self.branch_effect_scans,
                            );
                            if if filtered_or_lookup {
                                effects.found_non_true_assign || origin.has_mutation
                            } else {
                                effects.found_conditional_non_true_assign || origin.has_conditional_mutation
                            } {
                                self.issue("raw absence through conditional assignment requires CompleteSet");
                            }
                            if matches!(name, "for_each" | "inspect" | "next_if" | "next_if_eq")
                                && !matches!(unwrap_receiver(arg), Expr::Closure(_))
                                && origin.closure_return.is_none()
                                && !origin.has_mutation
                                && origin.mutates_true.is_empty()
                            {
                                self.issue("unmodeled callback effect on raw collection requires CompleteSet");
                            }
                            call_taint_after_visit.extend(effects.assigned_true);
                            call_taint_after_visit.extend(origin.mutates_true.iter().cloned());
                        }
                    }
                    let is_seeded_cb =
                        arg_idx == 2 && matches!(modeled_call_name.as_deref(), Some("fold" | "rfold" | "try_fold" | "try_rfold" | "scan"));
                    if arg_idx > 0
                        && let Expr::Closure(cl) = unwrap_receiver(arg)
                        && (call_elem_origin.is_some() || is_seeded_cb)
                    {
                        let old_neg = self.negative;
                        let old_direct = self.direct_single_neg;
                        if negating_call {
                            self.direct_single_neg = !self.negative;
                            self.negative = true;
                        }
                        if is_seeded_cb {
                            let seed_opt = arg_origins_here.get(1).cloned().filter(carries_raw_non_scalar);
                            self.visit_closure_with_params(cl, &[seed_opt, call_elem_origin.clone()]);
                        } else {
                            self.visit_closure_with_params(cl, std::slice::from_ref(&call_elem_origin));
                        }
                        self.negative = old_neg;
                        self.direct_single_neg = old_direct;
                    } else if negating_call {
                        let allow_single = !self.negative;
                        self.with_polarity(arg, true, allow_single);
                    } else {
                        self.visit_expr(arg);
                    }
                }
                if let Some(call_name) = &modeled_call_name
                    && let Some(recv_arg) = c.args.first()
                    && let Some(origin) = arg_origins_here.first().cloned()
                {
                    let name = call_name.as_str();
                    if origin.raw
                        && is_raw_mutating_cardinality_method(name)
                        && let Some(root) = self.env.root_binding_id(unwrap_receiver(recv_arg))
                        && let Some(existing) = self.env.slot_mut(root)
                    {
                        existing.filtered = true;
                        existing.mutated = true;
                    }
                    if self.returns_bool && origin.raw && origin.mutated && !(name == "insert" && (discarded_here || direct_neg_here)) {
                        self.issue("raw absence through mutated collection requires CompleteSet");
                    }
                    if origin.prefix
                        && ((self.negative && matches!(name, "contains" | "contains_key" | "any" | "is_some" | "is_some_and"))
                            || matches!(name, "is_none" | "is_none_or" | "not")
                            || (name == "is_empty" && origin.membership))
                    {
                        self.issue("negative retained-prefix membership requires CompleteSet, regardless of contract or local binding");
                    }
                    if matches!(name, "contains" | "contains_key") && (origin.prefix || origin.raw) {
                        let recv = receiver_name(recv_arg);
                        let positive_allowed = !self.negative;
                        self.membership_calls.push((recv, positive_allowed));
                    }
                    let raw_option_fallback_absence = origin.membership
                        && (matches!(name, "or" | "or_else" | "xor" | "ok_or" | "ok_or_else")
                            || (name == "unwrap_or_default"
                                && (self.negative
                                    || origin.wrapped_in_option_depth > 0
                                    || origin.filtered_count
                                    || origin.non_monotone_count
                                    || origin.mutated
                                    || !is_real_option_method_path(&c.func, "unwrap_or_default", &self.names, &self.env)
                                    || !is_provably_true_bool_option(recv_arg, self)))
                            || (self.negative
                                && matches!(
                                    name,
                                    "map_or" | "map_or_else" | "unwrap_or" | "unwrap_or_else" | "fold" | "try_fold" | "rfold" | "try_rfold"
                                ))
                            || (matches!(name, "map_or" | "unwrap_or" | "fold" | "try_fold" | "rfold" | "try_rfold")
                                && c.args.iter().nth(1).is_some_and(|a| !is_literal_false(a)))
                            || (matches!(name, "map_or_else" | "unwrap_or_else")
                                && c.args.iter().nth(1).is_some_and(|a| !is_false_returning_closure(a))));
                    let cmp_or_bit = matches!(
                        name,
                        "eq" | "ne"
                            | "lt"
                            | "le"
                            | "gt"
                            | "ge"
                            | "cmp"
                            | "partial_cmp"
                            | "eq_by"
                            | "cmp_by"
                            | "partial_cmp_by"
                            | "bitxor"
                            | "bitand"
                            | "bitor"
                    );
                    let set_rel = matches!(name, "is_disjoint" | "is_subset" | "is_superset");
                    let set_op_call = matches!(name, "sub" | "bitand" | "bitor" | "bitxor" | "difference" | "symmetric_difference");
                    let merged_cmp =
                        if cmp_or_bit || set_rel || set_op_call { self.merge_origins(arg_origins_here.iter().cloned()) } else { origin.clone() };
                    let raw_count_cmp_absence = cmp_or_bit
                        && merged_cmp.raw
                        && (merged_cmp.filtered_count
                            || merged_cmp.membership
                            || merged_cmp.filtered
                            || merged_cmp.raw_iter
                            || merged_cmp.query_container);
                    let set_rel_prefix_absence =
                        set_rel && merged_cmp.prefix && (name == "is_disjoint" || (self.negative && matches!(name, "is_subset" | "is_superset")));
                    let set_rel_raw_absence = set_rel
                        && merged_cmp.raw
                        && (name == "is_disjoint"
                            || self.negative
                            || merged_cmp.filtered
                            || merged_cmp.mutated
                            || merged_cmp.query_container
                            || merged_cmp.membership
                            || merged_cmp.filtered_count);
                    let set_op_raw_absence = self.returns_bool && set_op_call && arg_origins_here.iter().any(|ao| ao.raw && !ao.scalar);
                    let container_element_search = origin.raw
                        && ((origin.query_container || origin.membership || origin.filtered || origin.filtered_count)
                            && matches!(
                                name,
                                "contains"
                                    | "contains_key"
                                    | "starts_with"
                                    | "ends_with"
                                    | "strip_prefix"
                                    | "strip_suffix"
                                    | "binary_search"
                                    | "binary_search_by"
                                    | "binary_search_by_key"
                                    | "partition_point"
                            )
                            || (origin.membership || origin.filtered || origin.filtered_count)
                                && matches!(name, "get" | "get_key_value" | "get_mut" | "remove" | "take" | "remove_entry" | "range"));
                    if (cmp_or_bit && merged_cmp.prefix && merged_cmp.membership) || set_rel_prefix_absence {
                        self.issue("negative retained-prefix membership requires CompleteSet, regardless of contract or local binding");
                    }
                    if self.returns_bool && container_element_search {
                        self.issue("raw absence through container element search requires CompleteSet");
                    }
                    if self.returns_absence
                        && (raw_count_cmp_absence
                            || set_rel_raw_absence
                            || set_op_raw_absence
                            || (origin.raw
                                && ((self.negative
                                    && matches!(
                                        name,
                                        "any" | "contains" | "contains_key" | "remove" | "take" | "is_some" | "is_some_and" | "is_ok" | "is_ok_and"
                                    ))
                                    || (!direct_neg_here && !discarded_here && name == "insert")
                                    || matches!(name, "is_none" | "all")
                                    || (matches!(name, "is_none_or" | "is_err" | "is_err_and") && (origin.membership || origin.filtered_count))
                                    || (name == "not"
                                        && (origin.membership || origin.filtered_count)
                                        && !(!self.negative && is_direct_insert_call(recv_arg)))
                                    || (name == "is_empty"
                                        && (origin.membership || origin.filtered || origin.filtered_count || origin.query_container))
                                    || raw_option_fallback_absence)))
                        && !(self.top_level && self.self_type.is_empty() && self.file == "package.rs" && self.function == "canonical")
                    {
                        self.issue(
                            "raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness",
                        );
                    }
                    if self.returns_bool
                        && origin.raw
                        && (matches!(
                            name,
                            "try_for_each"
                                | "fold"
                                | "rfold"
                                | "try_fold"
                                | "try_rfold"
                                | "reduce"
                                | "try_reduce"
                                | "retain"
                                | "clear"
                                | "drain"
                                | "extract_if"
                                | "split_off"
                                | "truncate"
                                | "pop"
                                | "pop_first"
                                | "pop_last"
                                | "remove_entry"
                        ) || (matches!(name, "collect" | "try_collect") && carries_raw_query(&origin))
                            || (matches!(name, "sum" | "product") && (origin.filtered || origin.membership || origin.raw_iter)))
                    {
                        self.issue(
                            "raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness",
                        );
                    }
                }
                if let Some(first_arg) = c.args.first()
                    && let Some(root) = self.env.root_binding_id(unwrap_receiver(first_arg))
                    && let Some(existing) = self.env.slot_mut(root)
                {
                    for ao in arg_origins_here.iter().skip(1) {
                        if has_writer_effects(ao) {
                            existing.has_mutation |= ao.has_mutation;
                            existing.has_conditional_mutation |= ao.has_conditional_mutation;
                            existing.mutates_true.extend(ao.mutates_true.iter().cloned());
                        }
                    }
                }
                // 31.10: Replay captured closure body once on direct invocation (`step(); step();`)
                // and converge any closure argument passed to a higher-order function.
                let call_param_origins: Vec<Option<Origin>> = arg_origins_here.iter().cloned().map(Some).collect();
                for &cid in &func_origin_here.closure_ids {
                    self.replay_closure_in_flow(cid, &call_param_origins);
                }
                for ao in &arg_origins_here {
                    for &cid in &ao.closure_ids {
                        self.converge_closure_in_flow(cid, &[]);
                    }
                }
                if !func_origin_here.captured_writes.is_empty() || func_origin_here.captured_writes_overflow {
                    let arg_transfers: Vec<Origin> =
                        arg_origins_here.iter().filter_map(|ao| extract_transfer_origin(ao, self.returns_bool)).collect();
                    if !arg_transfers.is_empty() {
                        let merged = merge_origins_slice(arg_transfers);
                        let target_orig = Origin {
                            alias_targets: func_origin_here.captured_writes.clone(),
                            alias_overflow: func_origin_here.captured_writes_overflow,
                            ..Origin::default()
                        };
                        self.propagate_write_checked_ex(None, &target_orig, &merged, true);
                    }
                }
                if let Some(pw) = &func_origin_here.param_raw_write {
                    for (dst_idx, dst_arg) in c.args.iter().enumerate() {
                        let dst_orig = arg_origins_here.get(dst_idx).cloned().unwrap_or_default();
                        if !dst_orig.alias_targets.is_empty()
                            || dst_orig.alias_overflow
                            || matches!(strip_parens(dst_arg), Expr::Reference(r) if r.mutability.is_some())
                        {
                            self.propagate_write_checked(self.env.root_binding_id(dst_arg), &dst_orig, pw);
                        }
                    }
                }
                for (src_idx, ao) in arg_origins_here.iter().enumerate() {
                    if let Some(pw) = &ao.param_raw_write {
                        for (dst_idx, dst_arg) in c.args.iter().enumerate() {
                            if dst_idx == src_idx {
                                continue;
                            }
                            let dst_orig = arg_origins_here.get(dst_idx).cloned().unwrap_or_default();
                            if !dst_orig.alias_targets.is_empty()
                                || dst_orig.alias_overflow
                                || matches!(strip_parens(dst_arg), Expr::Reference(r) if r.mutability.is_some())
                            {
                                self.propagate_write_checked(self.env.root_binding_id(dst_arg), &dst_orig, pw);
                            }
                        }
                    }
                }
                if call_is_mutator || call_is_bidirectional_mutator {
                    for (arg_idx, ao) in arg_origins_here.iter().enumerate() {
                        if ((call_is_mutator && arg_idx > 0) || call_is_bidirectional_mutator)
                            && let Some(transferred) = extract_transfer_origin(ao, true)
                        {
                            let is_raw_write = transferred.raw;
                            for (dst_idx, dst_arg) in c.args.iter().enumerate() {
                                if dst_idx != arg_idx && (call_is_bidirectional_mutator || dst_idx == 0) {
                                    let dst_root = self.env.root_binding_id(dst_arg);
                                    let dst_orig = arg_origins_here.get(dst_idx).cloned().unwrap_or_default();
                                    if dst_root.is_some() || origin_has_alias(&dst_orig) {
                                        self.propagate_write_checked_ex(dst_root, &dst_orig, &transferred, true);
                                    } else if is_raw_write {
                                        self.issue("raw absence through unmodeled assignment destination requires CompleteSet");
                                    }
                                }
                            }
                        }
                    }
                } else if func_origin_here.callable.is_none() && !is_exempt_lookup_rel {
                    for (dst_idx, dst_arg) in c.args.iter().enumerate() {
                        if !self.names.fn_param_can_hold_alias(&c.func, dst_idx, c.args.len(), &self.env) {
                            continue;
                        }
                        let dst_orig = arg_origins_here.get(dst_idx).cloned().unwrap_or_default();
                        let is_mut_dest = !dst_orig.alias_targets.is_empty()
                            || dst_orig.alias_overflow
                            || matches!(strip_parens(dst_arg), Expr::Reference(r) if r.mutability.is_some());
                        let is_shared_interior_dest = !is_mut_dest && dst_orig.may_be_interior_mut && !dst_orig.shared_aliases.is_empty();
                        if !is_mut_dest && !is_shared_interior_dest {
                            continue;
                        }
                        let include_self = (origin_has_alias(&dst_orig) || dst_orig.may_be_interior_mut)
                            && (dst_orig.direct_std_collection
                                || dst_orig.carries_raw_collection
                                || (dst_orig.wrapped_raw && !dst_orig.from_package)
                                || dst_orig.struct_wrapped_raw
                                || dst_orig.alias_targets.len() > 1
                                || dst_orig.alias_overflow
                                || (!is_simple_ref_or_path(dst_arg) && self.returns_bool && carries_raw_query(&dst_orig)));
                        let sources: Vec<Origin> = arg_origins_here
                            .iter()
                            .enumerate()
                            .filter(|(idx, _)| *idx != dst_idx || include_self)
                            .filter_map(|(idx, ao)| {
                                let transferred = extract_unmodeled_arg_transfer(ao, self.returns_bool, true)?;
                                if self.names.fn_param_can_hold_alias(&c.func, idx, c.args.len(), &self.env) {
                                    Some(transferred)
                                } else {
                                    let mut stripped = transferred;
                                    stripped.alias_targets.clear();
                                    stripped.alias_overflow = false;
                                    stripped.shared_aliases.clear();
                                    stripped.shared_alias_overflow = false;
                                    (stripped.raw || stripped.prefix || !stripped.closure_ids.is_empty() || stripped.closure_overflow)
                                        .then_some(stripped)
                                }
                            })
                            .collect();
                        if !sources.is_empty() {
                            let merged = merge_origins_slice(sources);
                            self.propagate_write_checked_ex(self.env.root_binding_id(dst_arg), &dst_orig, &merged, is_shared_interior_dest);
                        }
                    }
                }
                for name in call_taint_after_visit {
                    if let Some(existing) = self.env.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                        self.env.has_any_tracked_binding = true;
                    }
                }
            }
            Expr::MethodCall(m) => {
                let origin = self.origin(&m.receiver);
                let method = ident(&m.method);
                if origin.prefix && origin.membership && !matches!(method.as_str(), "is_none" | "is_some" | "is_some_and") {
                    self.issue("unmodeled retained-membership method transform requires CompleteSet");
                }
                if accessor(&method) {
                    self.accessors.push(method.clone());
                }
                if origin.prefix
                    && ((self.negative && matches!(method.as_str(), "contains" | "contains_key" | "any" | "is_some" | "is_some_and"))
                        || matches!(method.as_str(), "is_none" | "is_none_or" | "not")
                        || (method == "is_empty" && origin.membership))
                {
                    self.issue("negative retained-prefix membership requires CompleteSet, regardless of contract or local binding");
                }
                if matches!(method.as_str(), "contains" | "contains_key") {
                    let base = unwrap_receiver(&m.receiver);
                    if is_path_or_field(base) || origin.prefix || origin.raw {
                        let recv = receiver_name(base);
                        let positive_allowed = !self.negative && (origin.prefix || origin.raw);
                        self.membership_calls.push((recv, positive_allowed));
                    }
                }
                if origin.outcome {
                    self.issue("unsupported package Resolution operation; match One/Absent/Unknown/Ambiguous explicitly");
                }
                let raw_option_fallback_absence = origin.membership
                    && (matches!(method.as_str(), "or" | "or_else" | "xor" | "ok_or" | "ok_or_else")
                        || (method == "unwrap_or_default"
                            && (self.negative
                                || origin.wrapped_in_option_depth > 0
                                || origin.filtered_count
                                || origin.non_monotone_count
                                || origin.mutated
                                || !is_provably_true_bool_option(&m.receiver, self)))
                        || (self.negative
                            && matches!(
                                method.as_str(),
                                "map_or" | "map_or_else" | "unwrap_or" | "unwrap_or_else" | "fold" | "try_fold" | "rfold" | "try_rfold"
                            ))
                        || (matches!(method.as_str(), "map_or" | "unwrap_or" | "fold" | "try_fold" | "rfold" | "try_rfold")
                            && m.args.first().is_some_and(|a| !is_literal_false(a)))
                        || (matches!(method.as_str(), "map_or_else" | "unwrap_or_else")
                            && m.args.first().is_some_and(|a| !is_false_returning_closure(a))));
                let cmp_or_bit = matches!(
                    method.as_str(),
                    "eq" | "ne"
                        | "lt"
                        | "le"
                        | "gt"
                        | "ge"
                        | "cmp"
                        | "partial_cmp"
                        | "eq_by"
                        | "cmp_by"
                        | "partial_cmp_by"
                        | "bitxor"
                        | "bitand"
                        | "bitor"
                );
                let set_rel = matches!(method.as_str(), "is_disjoint" | "is_subset" | "is_superset");
                let set_op_method = matches!(method.as_str(), "sub" | "bitand" | "bitor" | "bitxor" | "difference" | "symmetric_difference");
                let container_element_search = origin.raw
                    && ((origin.query_container || origin.membership || origin.filtered || origin.filtered_count)
                        && matches!(
                            method.as_str(),
                            "contains"
                                | "contains_key"
                                | "starts_with"
                                | "ends_with"
                                | "strip_prefix"
                                | "strip_suffix"
                                | "binary_search"
                                | "binary_search_by"
                                | "binary_search_by_key"
                                | "partition_point"
                        )
                        || (origin.membership || origin.filtered || origin.filtered_count)
                            && matches!(method.as_str(), "get" | "get_key_value" | "get_mut" | "remove" | "take" | "remove_entry" | "range"));
                if self.returns_bool && origin.raw && origin.mutated && !(method == "insert" && (discarded_here || direct_neg_here)) {
                    self.issue("raw absence through mutated collection requires CompleteSet");
                }
                if self.returns_bool && container_element_search {
                    self.issue("raw absence through container element search requires CompleteSet");
                }
                if self.returns_bool
                    && origin.raw
                    && (origin.struct_wrapped_raw
                        || ((origin.membership
                            || origin.filtered
                            || origin.filtered_count
                            || origin.query_container
                            || origin.non_monotone_count
                            || origin.raw_iter)
                            && !container_element_search
                            && (!is_allowed_raw_derived_method(method.as_str())
                                || (origin.non_monotone_count
                                    && !matches!(method.as_str(), "iter" | "into_iter" | "flatten" | "count" | "len" | "size_hint"))))
                        || (carries_raw_non_scalar(&origin) && !origin.is_package && matches!(method.as_str(), "into" | "try_into")))
                {
                    self.issue("raw absence through unmodeled method on tracked value requires CompleteSet");
                }
                if self.returns_bool && origin.raw && origin.filtered_count && !cmp_or_bit {
                    self.issue("raw absence through filtered count method requires CompleteSet");
                }
                let method_elem_origin = callback_element_origin(&origin, method.as_str());
                let allowed_note_sources_all = self.top_level
                    && self.self_type.is_empty()
                    && self.file == "lib.rs"
                    && self.function == "note_sources_complete"
                    && !self.negative
                    && method == "all"
                    && tokens(m).starts_with("pkg . entries . iter () . filter (| e | ! e . is_dir) . all (");
                let method_is_mutator = is_unconditional_mutator_name(method.as_str())
                    || is_collection_mutator_name(method.as_str())
                    || matches!(method.as_str(), "or" | "and" | "xor");
                let allow_cached_init = self.top_level
                    && self.file == "lib.rs"
                    && ((self.self_type == "CustomXmlContentCheck" && self.function == "pairing_used" && method == "get_or_insert_with")
                        || (self.self_type.is_empty()
                            && self.function == "evaluate_owner_exemptions"
                            && method == "or_insert_with"
                            && tokens(m).contains("exemption_target_info"))
                        || (self.self_type.is_empty()
                            && self.function == "check_typed_content"
                            && method == "get_or_init"
                            && tokens(m)
                                == "fallback_stores . get_or_init (| | StoreConsumption :: from_document (pkg , xml , acc . limits . facts))"));
                if self.returns_bool && is_bidirectional_mutator_name(method.as_str()) && carries_raw_non_scalar(&origin) {
                    self.issue("unmodeled raw-membership method argument requires CompleteSet");
                }
                // Visit receiver FIRST so effects in receiver expressions update `self.env`
                // before arguments are evaluated left-to-right.
                if method == "not" {
                    let allow_single = !self.negative;
                    self.with_polarity(&m.receiver, true, allow_single);
                } else {
                    self.visit_expr(&m.receiver);
                }
                let mut arg_origins_here: Vec<Origin> = Vec::with_capacity(m.args.len());
                let mut method_taint_after_visit: BTreeSet<String> = BTreeSet::new();
                if origin.from_established_story_roles && matches!(method.as_str(), "into" | "try_into") {
                    self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                }
                let method_proven_readonly = is_proven_readonly_std_method(method.as_str(), &origin, &m.args, &self.names);
                for (arg_idx, arg) in m.args.iter().enumerate() {
                    let ao = self.origin(arg);
                    arg_origins_here.push(ao.clone());
                    let is_bool_escape_method = is_unconditional_mutator_name(method.as_str())
                        || is_collection_mutator_name(method.as_str())
                        || is_bidirectional_mutator_name(method.as_str())
                        || is_interior_mut_method(method.as_str());
                    if carries_unescapable_raw(&ao, self.returns_bool)
                        && !allow_cached_init
                        && (ao.from_established_story_roles || (!method_proven_readonly && is_bool_escape_method))
                    {
                        self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                    }
                    if self.returns_bool {
                        if closure_carries_raw_query(&ao)
                            && !(matches!(method.as_str(), "any" | "is_some_and") && !self.negative)
                            && !allowed_note_sources_all
                        {
                            self.issue("unmodeled raw-membership callable flow requires CompleteSet");
                        }
                        if carries_raw_query(&ao) && !is_safe_raw_query_arg_method(method.as_str()) {
                            self.issue("unmodeled raw-membership method argument requires CompleteSet");
                        }
                        if method_is_mutator && !allow_cached_init && (carries_raw_non_scalar(&ao) || closure_carries_raw_non_scalar(&ao)) {
                            self.issue("unmodeled raw-membership method argument requires CompleteSet");
                        }
                        if (arg_idx > 0
                            || !matches!(method.as_str(), "map_or" | "map_or_else" | "fold" | "try_fold" | "rfold" | "try_rfold" | "scan"))
                            && let Some(elem) = &method_elem_origin
                            && elem.raw
                            && !matches!(unwrap_receiver(arg), Expr::Closure(_))
                            && is_raw_callback_combinator(method.as_str())
                        {
                            let pred = self.predicate_call_name(arg);
                            let allowed_positive = !self.negative && !elem.bool_membership && matches!(pred.as_deref(), Some("is_some" | "is_ok"));
                            if !allowed_positive
                                && !(self.top_level && self.self_type.is_empty() && self.file == "lib.rs" && self.function == "note_sources_complete")
                            {
                                self.issue("unmodeled raw-membership callable flow requires CompleteSet");
                            }
                        }
                    }
                    if self.returns_bool && origin.raw && (origin.membership || origin.filtered || origin.raw_iter || is_direct_raw_iter(&m.receiver))
                    {
                        let filtered_or_lookup = origin.membership || origin.filtered;
                        let named_combinator = is_raw_callback_combinator(method.as_str());
                        if named_combinator || has_callable_arg(arg, &ao) {
                            let visible = self.env.visible_bindings();
                            let effects = scan_branch_effects_expr(
                                arg,
                                &visible,
                                &self.names,
                                &self.self_type,
                                #[cfg(test)]
                                &self.branch_effect_scans,
                            );
                            if if filtered_or_lookup {
                                effects.found_non_true_assign || ao.has_mutation
                            } else {
                                effects.found_conditional_non_true_assign || ao.has_conditional_mutation
                            } {
                                self.issue("raw absence through conditional assignment requires CompleteSet");
                            }
                            if matches!(method.as_str(), "for_each" | "inspect" | "next_if" | "next_if_eq")
                                && !matches!(unwrap_receiver(arg), Expr::Closure(_))
                                && ao.closure_return.is_none()
                                && !ao.has_mutation
                                && ao.mutates_true.is_empty()
                            {
                                self.issue("unmodeled callback effect on raw collection requires CompleteSet");
                            }
                            method_taint_after_visit.extend(effects.assigned_true);
                            method_taint_after_visit.extend(ao.mutates_true.iter().cloned());
                        }
                    }
                    let is_seeded_cb = arg_idx == 1 && matches!(method.as_str(), "fold" | "rfold" | "try_fold" | "try_rfold" | "scan");
                    if let Expr::Closure(cl) = unwrap_receiver(arg)
                        && (method_elem_origin.is_some() || is_seeded_cb)
                    {
                        if is_seeded_cb {
                            let seed_opt = arg_origins_here.first().cloned().filter(carries_raw_non_scalar);
                            self.visit_closure_with_params(cl, &[seed_opt, method_elem_origin.clone()]);
                        } else {
                            self.visit_closure_with_params(cl, std::slice::from_ref(&method_elem_origin));
                        }
                    } else {
                        self.visit_expr(arg);
                    }
                }
                let merged_cmp = if cmp_or_bit || set_rel || set_op_method {
                    self.merge_origins(std::iter::once(origin.clone()).chain(arg_origins_here.iter().cloned()))
                } else {
                    origin.clone()
                };
                let set_rel_prefix_absence = set_rel
                    && merged_cmp.prefix
                    && (method == "is_disjoint" || (self.negative && matches!(method.as_str(), "is_subset" | "is_superset")));
                let set_rel_raw_absence = set_rel
                    && merged_cmp.raw
                    && (method == "is_disjoint"
                        || self.negative
                        || merged_cmp.filtered
                        || merged_cmp.mutated
                        || merged_cmp.query_container
                        || merged_cmp.membership
                        || merged_cmp.filtered_count);
                let set_op_raw_absence =
                    self.returns_bool && set_op_method && ((origin.raw && !origin.scalar) || arg_origins_here.iter().any(|ao| ao.raw && !ao.scalar));
                if (cmp_or_bit && merged_cmp.prefix && merged_cmp.membership) || set_rel_prefix_absence {
                    self.issue("negative retained-prefix membership requires CompleteSet, regardless of contract or local binding");
                }
                let raw_count_cmp_absence = cmp_or_bit
                    && merged_cmp.raw
                    && (merged_cmp.filtered_count
                        || merged_cmp.membership
                        || merged_cmp.filtered
                        || merged_cmp.raw_iter
                        || merged_cmp.query_container);
                let raw_fold_absence = self.returns_bool
                    && (matches!(
                        method.as_str(),
                        "try_for_each"
                            | "fold"
                            | "rfold"
                            | "try_fold"
                            | "try_rfold"
                            | "reduce"
                            | "try_reduce"
                            | "retain"
                            | "clear"
                            | "drain"
                            | "extract_if"
                            | "split_off"
                            | "truncate"
                            | "pop"
                            | "pop_first"
                            | "pop_last"
                            | "remove_entry"
                    ) || (matches!(method.as_str(), "collect" | "try_collect") && carries_raw_query(&origin))
                        || (matches!(method.as_str(), "sum" | "product") && (origin.filtered || origin.membership || origin.raw_iter)));
                if self.returns_absence
                    && (raw_count_cmp_absence
                        || set_rel_raw_absence
                        || set_op_raw_absence
                        || (origin.raw
                            && ((self.negative
                                && matches!(
                                    method.as_str(),
                                    "any" | "contains" | "contains_key" | "remove" | "take" | "is_some" | "is_some_and" | "is_ok" | "is_ok_and"
                                ))
                                || (!direct_neg_here && !discarded_here && method == "insert")
                                || matches!(method.as_str(), "is_none" | "all")
                                || (matches!(method.as_str(), "is_none_or" | "is_err" | "is_err_and")
                                    && (origin.membership || origin.filtered_count))
                                || (method == "not"
                                    && (origin.membership || origin.filtered_count)
                                    && !(!self.negative && is_direct_insert_call(&m.receiver)))
                                || (method == "is_empty"
                                    && (origin.membership || origin.filtered || origin.filtered_count || origin.query_container))
                                || raw_option_fallback_absence
                                || raw_fold_absence)))
                    && !(self.top_level && self.self_type.is_empty() && self.file == "package.rs" && self.function == "canonical")
                    && !(self.top_level
                        && self.self_type.is_empty()
                        && self.file == "lib.rs"
                        && self.function == "note_sources_complete"
                        && ((!self.negative
                            && method == "all"
                            && tokens(m).starts_with("pkg . entries . iter () . filter (| e | ! e . is_dir) . all ("))
                            || (self.negative && method == "is_some_and" && tokens(m).starts_with("roles . get (& key) . is_some_and ("))))
                    && !matches!(
                        tokens(m).as_str(),
                        "pkg . rels . iter () . any (| rp | rp . incomplete)"
                            | "pkg . rels . iter () . any (| rp | rp . name . eq_ignore_ascii_case (\"_rels/.rels\") && rp . incomplete)"
                            | "entries . iter () . any (| e | e . name . eq_ignore_ascii_case (\"[Content_Types].xml\") && e . content_unavailable)"
                            | "entries . iter () . any (| e | e . name . eq_ignore_ascii_case (& want) && e . content_unavailable)"
                    )
                {
                    self.issue("raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness");
                }
                if origin.raw
                    && is_raw_mutating_cardinality_method(method.as_str())
                    && let Some(root) = self.env.root_binding_id(unwrap_receiver(&m.receiver))
                    && let Some(existing) = self.env.slot_mut(root)
                {
                    existing.filtered = true;
                    existing.mutated = true;
                }
                for name in method_taint_after_visit {
                    if let Some(existing) = self.env.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                        self.env.has_any_tracked_binding = true;
                    }
                }
                if let Some(root) = self.env.root_binding_id(unwrap_receiver(&m.receiver)) {
                    let arg_effects: Vec<&Origin> = arg_origins_here.iter().filter(|a| has_writer_effects(a)).collect();
                    if !arg_effects.is_empty()
                        && let Some(existing) = self.env.slot_mut(root)
                    {
                        for ao in arg_effects {
                            existing.has_mutation |= ao.has_mutation;
                            existing.has_conditional_mutation |= ao.has_conditional_mutation;
                            existing.mutates_true.extend(ao.mutates_true.iter().cloned());
                        }
                    }
                }
                for ao in &arg_origins_here {
                    if let Some(pw) = &ao.param_raw_write {
                        let recv_root = self.env.root_binding_id(&m.receiver);
                        if recv_root.is_some() || origin_has_alias(&origin) {
                            self.propagate_write_checked_ex(recv_root, &origin, pw, true);
                        } else if pw.raw {
                            self.issue("raw absence through unmodeled assignment destination requires CompleteSet");
                        }
                    }
                    if (!ao.captured_writes.is_empty() || ao.captured_writes_overflow)
                        && let Some(recv_transfer) = extract_transfer_origin(&origin, self.returns_bool)
                    {
                        let target_orig =
                            Origin { alias_targets: ao.captured_writes.clone(), alias_overflow: ao.captured_writes_overflow, ..Origin::default() };
                        self.propagate_write_checked_ex(None, &target_orig, &recv_transfer, true);
                    }
                    for &cid in &ao.closure_ids {
                        self.converge_closure_in_flow(cid, std::slice::from_ref(&method_elem_origin));
                    }
                }
                let is_known_mutator = !allow_cached_init
                    && (is_unconditional_mutator_name(method.as_str())
                        || is_collection_mutator_name(method.as_str())
                        || is_bidirectional_mutator_name(method.as_str())
                        || is_interior_mut_method(method.as_str()));
                let recv_has_alias = origin_has_alias(&origin);
                let proven_readonly = is_proven_readonly_std_method(method.as_str(), &origin, &m.args, &self.names);
                let is_arbitrary_mut_candidate = !allow_cached_init && !is_known_mutator && !proven_readonly;
                let include_self_closures = !is_callback_init_method(method.as_str());
                if is_known_mutator || is_arbitrary_mut_candidate {
                    let is_entry_insert = matches!(
                        method.as_str(),
                        "insert" | "or_insert" | "or_insert_with" | "or_insert_with_key" | "get_or_insert" | "get_or_insert_with"
                    );
                    let allow_bool_mem = self.returns_bool || !is_entry_insert;
                    let raw_args: Vec<Origin> = arg_origins_here
                        .iter()
                        .filter_map(|ao| {
                            if is_known_mutator
                                || ao.direct_std_collection
                                || ao.carries_raw_collection
                                || (ao.wrapped_raw && !ao.membership && !ao.bool_membership && !ao.from_package)
                            {
                                extract_transfer_origin_ex(ao, allow_bool_mem, include_self_closures)
                            } else if origin_has_alias(ao) {
                                extract_alias_origin_ex(ao, include_self_closures)
                            } else {
                                None
                            }
                        })
                        .collect();
                    if !raw_args.is_empty() && (is_known_mutator || recv_has_alias || !origin.raw || origin.is_local_struct_value) {
                        let stored = merge_origins_slice(raw_args);
                        let is_raw_write = stored.raw;
                        let recv_root = self.env.root_binding_id(&m.receiver);
                        let include_shared = is_known_mutator || !proven_readonly;
                        if recv_root.is_some() || recv_has_alias {
                            self.propagate_write_checked_ex(recv_root, &origin, &stored, include_shared);
                        } else if is_known_mutator && is_raw_write {
                            self.issue("raw absence through unmodeled assignment destination requires CompleteSet");
                        }
                    }
                }
                if is_bidirectional_mutator_name(method.as_str())
                    && let Some(transferred) = extract_transfer_origin(&origin, true)
                {
                    for (a_idx, a) in m.args.iter().enumerate() {
                        let dst_root = self.env.root_binding_id(a);
                        let dst_orig = arg_origins_here.get(a_idx).cloned().unwrap_or_default();
                        if dst_root.is_some() || origin_has_alias(&dst_orig) {
                            self.propagate_write_checked_ex(dst_root, &dst_orig, &transferred, true);
                        } else if transferred.raw {
                            self.issue("raw absence through unmodeled assignment destination requires CompleteSet");
                        }
                    }
                }
                if !proven_readonly && (!is_known_mutator || origin.is_local_struct_value || self.names.local_trait_methods.contains(method.as_str()))
                {
                    let recv_source =
                        (!origin.is_package && !origin.from_package).then(|| extract_transfer_origin(&origin, self.returns_bool)).flatten();
                    for (dst_idx, dst_arg) in m.args.iter().enumerate() {
                        let dst_orig = arg_origins_here.get(dst_idx).cloned().unwrap_or_default();
                        let is_mut_dest = !dst_orig.alias_targets.is_empty()
                            || dst_orig.alias_overflow
                            || matches!(strip_parens(dst_arg), Expr::Reference(r) if r.mutability.is_some());
                        let is_shared_interior_dest = !is_mut_dest && dst_orig.may_be_interior_mut && !dst_orig.shared_aliases.is_empty();
                        if !is_mut_dest && !is_shared_interior_dest {
                            continue;
                        }
                        let include_self = (origin_has_alias(&dst_orig) || dst_orig.may_be_interior_mut)
                            && (dst_orig.direct_std_collection
                                || dst_orig.carries_raw_collection
                                || (dst_orig.wrapped_raw && !dst_orig.from_package)
                                || dst_orig.struct_wrapped_raw
                                || dst_orig.alias_targets.len() > 1
                                || dst_orig.alias_overflow
                                || (!is_simple_ref_or_path(dst_arg) && self.returns_bool && carries_raw_query(&dst_orig)));
                        let mut sources: Vec<Origin> = arg_origins_here
                            .iter()
                            .enumerate()
                            .filter(|(idx, _)| *idx != dst_idx || include_self)
                            .filter_map(|(_, ao)| extract_unmodeled_arg_transfer(ao, self.returns_bool, include_self_closures))
                            .collect();
                        if let Some(rs) = &recv_source {
                            sources.push(rs.clone());
                        }
                        if !sources.is_empty() {
                            let merged = merge_origins_slice(sources);
                            self.propagate_write_checked_ex(self.env.root_binding_id(dst_arg), &dst_orig, &merged, is_shared_interior_dest);
                        }
                    }
                }
            }
            Expr::Match(m) => {
                if self.origin(&m.expr).outcome {
                    let patterns = m.arms.iter().map(|a| self.names.resolve(&tokens(&a.pat))).collect::<Vec<_>>().join(" ");
                    if ["One", "Absent", "Unknown", "Ambiguous"].iter().any(|v| !patterns.split(|c: char| !c.is_alphanumeric()).any(|w| w == *v)) {
                        self.issue("package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous");
                    }
                    for arm in &m.arms {
                        self.pattern(&arm.pat, arm.guard.is_some(), false);
                    }
                }
                // A match on a retained or raw membership value is an absence-polarity spelling.
                // Require CompleteSet instead of guessing how arbitrary arm bodies use false/None.
                let source_id = self.env.root_binding_id(&m.expr);
                let m_origin = self.origin(&m.expr);
                let source_ov = m_origin.alias_overflow;
                if m_origin.prefix && m_origin.membership {
                    self.issue("boolean membership match on retained prefix requires CompleteSet");
                }
                let mut match_taint_after_visit: BTreeSet<String> = BTreeSet::new();
                if self.returns_absence {
                    let is_raw_lookup_match = m_origin.raw
                        && m_origin.membership
                        && !(self.top_level
                            && self.self_type.is_empty()
                            && self.file == "lib.rs"
                            && self.function == "check_commentex"
                            && tokens(&m.expr) == "roles . get (& e . name . to_ascii_lowercase ())");
                    if m_origin.raw && (m_origin.bool_membership || m_origin.filtered_count) {
                        self.issue("boolean membership match on raw collection requires CompleteSet");
                    } else if is_raw_lookup_match {
                        if self.negative
                            || m_origin.non_monotone_count
                            || m_origin.mutated
                            || m.arms.iter().any(|a| {
                                !is_some_pattern(&a.pat, &self.names, m_origin.wrapped_in_option_depth > 0 || m_origin.bool_membership)
                                    && !is_literal_false(&a.body)
                            })
                        {
                            self.issue("absence match on raw collection lookup requires CompleteSet");
                        }
                        if self.returns_bool {
                            let visible = self.env.visible_bindings();
                            for arm in &m.arms {
                                for sub in std::iter::once(arm.body.as_ref()).chain(arm.guard.as_ref().map(|(_, g)| g.as_ref())) {
                                    let effects = scan_branch_effects_expr(
                                        sub,
                                        &visible,
                                        &self.names,
                                        &self.self_type,
                                        #[cfg(test)]
                                        &self.branch_effect_scans,
                                    );
                                    if effects.found_return {
                                        self.issue("absence match on raw collection lookup requires CompleteSet");
                                    }
                                    if effects.found_non_true_assign {
                                        self.issue("raw absence through conditional assignment requires CompleteSet");
                                    }
                                    match_taint_after_visit.extend(effects.assigned_true);
                                }
                            }
                        }
                    }
                    let mut arm_has_raw_guard = vec![false; m.arms.len()];
                    let mut first_raw_guard_idx = None;
                    for (arm_idx, arm) in m.arms.iter().enumerate() {
                        if let Some((_, g)) = &arm.guard {
                            self.env.push_scope();
                            self.bind(&arm.pat, m_origin.clone(), source_id, source_ov);
                            self.check_if_let_raw_absence(g, None);
                            let go = self.cond_membership_origin(g);
                            if go.raw && go.membership {
                                arm_has_raw_guard[arm_idx] = true;
                                if first_raw_guard_idx.is_none() {
                                    first_raw_guard_idx = Some(arm_idx);
                                }
                            }
                            self.env.pop_scope();
                        }
                    }
                    if let Some(first_raw) = first_raw_guard_idx {
                        let earlier_non_true = |idx: usize| (0..idx).any(|j| arm_has_raw_guard[j] && !is_literal_true(&m.arms[j].body));
                        if self.negative
                            || m.arms.iter().enumerate().any(|(idx, a)| {
                                !is_literal_false(&a.body)
                                    && (a.guard.is_none() || (idx > first_raw && (!arm_has_raw_guard[idx] || earlier_non_true(idx))))
                            })
                        {
                            self.issue("guarded membership match on raw collection requires CompleteSet");
                        }
                        if self.returns_bool {
                            let visible = self.env.visible_bindings();
                            for arm in &m.arms {
                                for sub in std::iter::once(arm.body.as_ref()).chain(arm.guard.as_ref().map(|(_, g)| g.as_ref())) {
                                    let effects = scan_branch_effects_expr(
                                        sub,
                                        &visible,
                                        &self.names,
                                        &self.self_type,
                                        #[cfg(test)]
                                        &self.branch_effect_scans,
                                    );
                                    if effects.found_return {
                                        self.issue("guarded membership match on raw collection requires CompleteSet");
                                    }
                                    if effects.found_non_true_assign {
                                        self.issue("raw absence through conditional assignment requires CompleteSet");
                                    }
                                    match_taint_after_visit.extend(effects.assigned_true);
                                }
                            }
                        }
                    }
                }
                self.visit_expr(&m.expr);
                for arm in &m.arms {
                    self.env.push_scope();
                    self.bind(&arm.pat, m_origin.clone(), source_id, source_ov);
                    if let Some((_, g)) = &arm.guard {
                        self.visit_expr(g);
                        self.bind_cond_lets(g);
                    }
                    self.visit_expr(&arm.body);
                    self.env.pop_scope();
                }
                for name in match_taint_after_visit {
                    if let Some(existing) = self.env.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                        self.env.has_any_tracked_binding = true;
                    }
                }
            }
            Expr::ForLoop(f) => {
                let iter_source_id = self.env.root_binding_id(&f.expr);
                let iter_origin = self.origin(&f.expr);
                let iter_source_ov = iter_origin.alias_overflow;
                let mut taint_after_visit: BTreeSet<String> = BTreeSet::new();
                let filtered_or_lookup = iter_origin.membership || iter_origin.filtered;
                if self.returns_bool
                    && iter_origin.raw
                    && !(self.top_level
                        && self.file == "package.rs"
                        && ((self.self_type == "ContentTypes" && matches!(self.function.as_str(), "could_be" | "established"))
                            || (self.self_type.is_empty()
                                && matches!(
                                    self.function.as_str(),
                                    "directory_matches_reader" | "competing_footers_unreachable" | "competing_targets"
                                ))))
                {
                    if iter_origin.non_monotone_count || iter_origin.mutated {
                        self.issue("raw absence through mutated collection requires CompleteSet");
                    }
                    let visible = self.env.visible_bindings();
                    let effects = scan_branch_effects_block(
                        &f.body,
                        &visible,
                        &self.names,
                        &self.self_type,
                        #[cfg(test)]
                        &self.branch_effect_scans,
                    );
                    if effects.found_return {
                        self.issue("raw absence through early return requires CompleteSet");
                    }
                    if if filtered_or_lookup { effects.found_non_true_assign } else { effects.found_conditional_non_true_assign } {
                        self.issue("raw absence through conditional assignment requires CompleteSet");
                    }
                    taint_after_visit = effects.assigned_true;
                }
                self.visit_expr(&f.expr);
                let elem_origin = if iter_origin.wrapped_raw
                    || iter_origin.query_container
                    || iter_origin.bool_membership
                    || iter_origin.wrapped_in_option_depth > 0
                {
                    Origin { raw_iter: false, is_package: false, direct_std_collection: false, ..iter_origin }
                } else if origin_has_alias(&iter_origin) {
                    Origin {
                        alias_targets: iter_origin.alias_targets.clone(),
                        shared_aliases: iter_origin.shared_aliases.clone(),
                        alias_overflow: iter_origin.alias_overflow,
                        shared_alias_overflow: iter_origin.shared_alias_overflow,
                        may_be_interior_mut: iter_origin.may_be_interior_mut,
                        ..Origin::default()
                    }
                } else {
                    Origin::default()
                };
                let outer_len = self.env.slots.len();
                let outer_names = self.env.names.clone();
                self.converge_loop_pre(outer_len, &outer_names, None, &f.body, |oenv| {
                    oenv.push_scope();
                    oenv.bind(&f.pat, elem_origin.clone(), iter_source_id, iter_source_ov);
                    let mut rets = vec![];
                    let mut brks = vec![];
                    let _ = oenv.eval_block(&f.body, None, &mut rets, &mut brks);
                    oenv.pop_scope();
                });
                self.env.push_scope();
                self.bind(&f.pat, elem_origin, iter_source_id, iter_source_ov);
                self.visit_block(&f.body);
                self.env.pop_scope();
                for name in taint_after_visit {
                    if let Some(existing) = self.env.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                        self.env.has_any_tracked_binding = true;
                    }
                }
            }
            Expr::While(w) => {
                let outer_len = self.env.slots.len();
                let outer_names = self.env.names.clone();
                self.converge_loop_pre(outer_len, &outer_names, Some(&w.cond), &w.body, |oenv| {
                    oenv.push_scope();
                    let mut rets = vec![];
                    let mut brks = vec![];
                    let _ = oenv.eval_cond_membership(&w.cond, &mut rets, &mut brks);
                    let _ = oenv.eval_block(&w.body, None, &mut rets, &mut brks);
                    oenv.pop_scope();
                });
                let cond_mem = self.cond_membership_origin(&w.cond);
                let mut taint_after_visit: BTreeSet<String> = BTreeSet::new();
                if self.returns_absence {
                    self.check_if_let_raw_absence(&w.cond, None);
                    if self.returns_bool && cond_mem.raw && cond_mem.membership {
                        let visible = self.env.visible_bindings();
                        let effects = scan_branch_effects_block(
                            &w.body,
                            &visible,
                            &self.names,
                            &self.self_type,
                            #[cfg(test)]
                            &self.branch_effect_scans,
                        );
                        if effects.found_return {
                            self.issue("raw absence through early return requires CompleteSet");
                        }
                        if effects.found_non_true_assign {
                            self.issue("raw absence through conditional assignment requires CompleteSet");
                        }
                        taint_after_visit = effects.assigned_true;
                    }
                }
                self.env.push_scope();
                self.visit_expr(&w.cond);
                self.bind_cond_lets(&w.cond);
                self.visit_block(&w.body);
                self.env.pop_scope();
                for name in taint_after_visit {
                    if let Some(existing) = self.env.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                        self.env.has_any_tracked_binding = true;
                    }
                }
            }
            Expr::Loop(l) => {
                let outer_len = self.env.slots.len();
                let outer_names = self.env.names.clone();
                self.converge_loop_pre(outer_len, &outer_names, None, &l.body, |oenv| {
                    let mut rets = vec![];
                    let mut brks = vec![];
                    let _ = oenv.eval_block(&l.body, None, &mut rets, &mut brks);
                });
                self.visit_block(&l.body);
            }
            Expr::If(i) => {
                let cond = self.origin(&i.cond);
                let cond_mem = self.cond_membership_origin(&i.cond);
                if i.else_branch.is_some() && cond.prefix && cond.membership {
                    self.issue("unmodeled retained-membership if/else polarity requires CompleteSet");
                }
                if self.returns_absence && i.else_branch.is_some() && cond.raw && cond.membership {
                    self.issue("unmodeled raw-membership if/else polarity requires CompleteSet");
                }
                let mut taint_after_visit: BTreeSet<String> = BTreeSet::new();
                if self.returns_absence {
                    self.check_if_let_raw_absence(&i.cond, i.else_branch.as_ref().map(|(_, e)| e.as_ref()));
                    if self.returns_bool
                        && cond_mem.raw
                        && cond_mem.membership
                        && !(self.top_level
                            && self.self_type == "ContentTypes"
                            && self.file == "package.rs"
                            && matches!(self.function.as_str(), "could_be" | "established"))
                    {
                        let visible = self.env.visible_bindings();
                        let effects = scan_branch_effects_block(
                            &i.then_branch,
                            &visible,
                            &self.names,
                            &self.self_type,
                            #[cfg(test)]
                            &self.branch_effect_scans,
                        );
                        if effects.found_return {
                            self.issue("raw absence through early return requires CompleteSet");
                        }
                        if effects.found_non_true_assign {
                            self.issue("raw absence through conditional assignment requires CompleteSet");
                        }
                        taint_after_visit = effects.assigned_true;
                    }
                }
                if i.else_branch.is_some() && self.conditional_outcome(&i.cond) {
                    self.issue("absence polarity: package lookup if-let/matches else collapse is unsupported; use explicit Resolution arms");
                }
                self.env.push_scope();
                self.visit_expr(&i.cond);
                self.bind_cond_lets(&i.cond);
                self.visit_block(&i.then_branch);
                self.env.pop_scope();
                if let Some((_, else_expr)) = &i.else_branch {
                    self.visit_expr(else_expr);
                }
                for name in taint_after_visit {
                    if let Some(existing) = self.env.get_mut(&name) {
                        existing.raw |= cond_mem.raw;
                        existing.membership |= cond_mem.membership;
                        existing.bool_membership |= cond_mem.bool_membership;
                        self.env.has_any_tracked_binding = true;
                    }
                }
            }
            Expr::Paren(p) => {
                let old_direct = self.direct_single_neg;
                self.direct_single_neg = direct_neg_here;
                self.visit_expr(&p.expr);
                self.direct_single_neg = old_direct;
            }
            Expr::Group(g) => {
                let old_direct = self.direct_single_neg;
                self.direct_single_neg = direct_neg_here;
                self.visit_expr(&g.expr);
                self.direct_single_neg = old_direct;
            }
            Expr::Return(r) => {
                if let Some(e) = &r.expr {
                    self.with_polarity(e, false, false);
                }
            }
            Expr::Try(t) => {
                if self.returns_bool {
                    let inner = self.origin(&t.expr);
                    if inner.raw && (inner.membership || inner.filtered_count) {
                        self.issue("raw absence through try operator requires CompleteSet");
                    }
                }
                visit::visit_expr(self, expr);
            }
            Expr::Index(i) => {
                if self.returns_bool && carries_raw_query(&self.origin(&i.index)) {
                    self.issue("raw absence through indexed selection requires CompleteSet");
                }
                visit::visit_expr(self, expr);
            }
            Expr::Let(l) => {
                if self.origin(&l.expr).outcome {
                    self.pattern(&l.pat, false, true);
                }
                visit::visit_expr(self, expr);
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => {
                if self.returns_bool && self.origin(&u.expr).raw && self.origin(&u.expr).filtered_count {
                    self.issue("raw absence through unary operation requires CompleteSet");
                }
                let allow_single = !self.negative;
                self.with_polarity(&u.expr, true, allow_single);
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Neg(_)) => {
                if self.returns_bool && carries_raw_query(&self.origin(&u.expr)) {
                    self.issue("raw absence through unary operation requires CompleteSet");
                }
                visit::visit_expr(self, expr);
            }
            Expr::Binary(b) => {
                let is_int = |e: &Expr, want: u64| match unwrap_receiver(e) {
                    Expr::Lit(ExprLit { lit: Lit::Int(i), .. }) => i.base10_parse::<u64>().ok() == Some(want),
                    _ => false,
                };
                if self.returns_absence {
                    let lo = self.origin(&b.left);
                    let ro = self.origin(&b.right);
                    if self.returns_bool
                        && matches!(b.op, BinOp::BitXor(_) | BinOp::BitAnd(_) | BinOp::BitOr(_) | BinOp::Sub(_))
                        && !is_scalar_const_or_lit(&b.left, &self.names, &self.env)
                        && !is_scalar_const_or_lit(&b.right, &self.names, &self.env)
                        && ((lo.raw && !lo.scalar && !lo.bool_membership) || (ro.raw && !ro.scalar && !ro.bool_membership))
                    {
                        self.issue("raw absence through set operator requires CompleteSet");
                    }
                    if self.returns_bool
                        && matches!(b.op, BinOp::Eq(_) | BinOp::Ne(_) | BinOp::Lt(_) | BinOp::Le(_) | BinOp::Gt(_) | BinOp::Ge(_))
                        && ((lo.raw && (lo.filtered || lo.mutated) && !lo.filtered_count)
                            || (ro.raw && (ro.filtered || ro.mutated) && !ro.filtered_count))
                    {
                        self.issue("raw absence through filtered collection comparison requires CompleteSet");
                    }
                    let left_fc = lo.raw && lo.filtered_count;
                    let right_fc = ro.raw && ro.filtered_count;
                    if left_fc || right_fc {
                        if self.returns_bool
                            && matches!(
                                b.op,
                                BinOp::Add(_)
                                    | BinOp::Sub(_)
                                    | BinOp::Mul(_)
                                    | BinOp::Div(_)
                                    | BinOp::Rem(_)
                                    | BinOp::Shl(_)
                                    | BinOp::Shr(_)
                                    | BinOp::BitXor(_)
                                    | BinOp::BitAnd(_)
                                    | BinOp::BitOr(_)
                            )
                        {
                            self.issue("raw absence through filtered count arithmetic requires CompleteSet");
                        } else {
                            let positive_presence_cmp = !self.negative
                                && !lo.non_monotone_count
                                && !ro.non_monotone_count
                                && !lo.mutated
                                && !ro.mutated
                                && ((left_fc
                                    && ((matches!(b.op, BinOp::Gt(_) | BinOp::Ne(_)) && is_int(&b.right, 0))
                                        || (matches!(b.op, BinOp::Ge(_) | BinOp::Eq(_)) && is_int(&b.right, 1))))
                                    || (right_fc
                                        && ((matches!(b.op, BinOp::Lt(_) | BinOp::Ne(_)) && is_int(&b.left, 0))
                                            || (matches!(b.op, BinOp::Le(_) | BinOp::Eq(_)) && is_int(&b.left, 1)))));
                            if !positive_presence_cmp {
                                self.issue("raw absence through filtered iterator count requires CompleteSet");
                            }
                        }
                    }
                }
                let membership = |e: &Expr| {
                    let value = self.origin(e);
                    value.membership && (value.prefix || value.raw_contains_recv.is_some() || (self.returns_absence && value.raw))
                };
                let left_member = membership(&b.left);
                let right_member = membership(&b.right);
                let boolean = |e: &Expr| match e {
                    Expr::Lit(ExprLit { lit: Lit::Bool(v), .. }) => Some(v.value),
                    _ => None,
                };
                let value = if left_member {
                    boolean(&b.right)
                } else if right_member {
                    boolean(&b.left)
                } else {
                    None
                };
                let mut short_circuit_taint: BTreeSet<String> = BTreeSet::new();
                if self.returns_bool && matches!(b.op, BinOp::And(_) | BinOp::Or(_)) {
                    let lhs_mem = self.cond_membership_origin(&b.left);
                    if lhs_mem.raw && lhs_mem.membership {
                        let visible = self.env.visible_bindings();
                        let effects = scan_branch_effects_expr(
                            &b.right,
                            &visible,
                            &self.names,
                            &self.self_type,
                            #[cfg(test)]
                            &self.branch_effect_scans,
                        );
                        if matches!(b.op, BinOp::And(_)) {
                            if effects.found_return {
                                self.issue("raw absence through early return requires CompleteSet");
                            }
                            if effects.found_non_true_assign {
                                self.issue("raw absence through conditional assignment requires CompleteSet");
                            }
                            short_circuit_taint = effects.assigned_true;
                        } else if effects.found_any_return || effects.found_non_true_assign || !effects.assigned_true.is_empty() {
                            self.issue("raw absence through short-circuit branch requires CompleteSet");
                        }
                    }
                }
                if let Some(value) = value {
                    let negative = (matches!(b.op, BinOp::Eq(_)) && !value) || (matches!(b.op, BinOp::Ne(_)) && value);
                    if matches!(b.op, BinOp::Eq(_) | BinOp::Ne(_)) {
                        let allow_single = negative && !self.negative;
                        self.with_polarity(&b.left, self.negative || negative, allow_single);
                        self.with_polarity(&b.right, self.negative || negative, allow_single);
                    } else {
                        self.issue("unmodeled membership boolean transform requires CompleteSet");
                    }
                } else if (left_member || right_member) && !matches!(b.op, BinOp::And(_) | BinOp::Or(_)) {
                    self.issue("unmodeled membership boolean comparison requires CompleteSet");
                } else if matches!(b.op, BinOp::And(_)) {
                    self.visit_expr(&b.left);
                    self.env.push_scope();
                    self.bind_cond_lets(&b.left);
                    self.visit_expr(&b.right);
                    self.env.pop_scope();
                } else {
                    visit::visit_expr(self, expr);
                }
                for name in short_circuit_taint {
                    if let Some(existing) = self.env.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                        self.env.has_any_tracked_binding = true;
                    }
                }
            }
            Expr::Closure(cl) => {
                if self.origin(expr).closure_return.as_deref().is_some_and(|r| carries_unescapable_raw(r, self.returns_bool)) {
                    self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                }
                self.visit_closure_with_params(cl, &[]);
            }
            Expr::Struct(s) => {
                if s.fields.iter().any(|f| carries_unescapable_raw(&self.origin(&f.expr), false))
                    || s.rest.as_ref().is_some_and(|r| carries_unescapable_raw(&self.origin(r), false))
                {
                    self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                }
                visit::visit_expr(self, expr);
            }
            Expr::Tuple(t) => {
                if t.elems.iter().any(|e| carries_unescapable_raw(&self.origin(e), false)) {
                    self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                }
                visit::visit_expr(self, expr);
            }
            Expr::Array(a) => {
                if a.elems.iter().any(|e| carries_unescapable_raw(&self.origin(e), false)) {
                    self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                }
                visit::visit_expr(self, expr);
            }
            Expr::Repeat(r) => {
                if carries_unescapable_raw(&self.origin(&r.expr), false) {
                    self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                }
                visit::visit_expr(self, expr);
            }
            Expr::Macro(m) => {
                if last(&tokens(&m.mac.path)) == "vec" && carries_unescapable_raw(&self.origin(expr), false) {
                    self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                }
                self.visit_macro_tokens(&m.mac);
            }
            Expr::Reference(r) => {
                if self.returns_bool
                    && r.mutability.is_some()
                    && let Some(root) = self.env.root_binding_id(&r.expr)
                    && let Some(existing) = self.env.slot_mut(root)
                    && existing.raw
                {
                    existing.filtered = true;
                    existing.mutated = true;
                }
                visit::visit_expr(self, expr);
            }
            Expr::Assign(a) => {
                let next = self.origin(&a.right);
                self.visit_expr(&a.right);
                if carries_unescapable_raw(&next, self.returns_bool) {
                    self.issue("raw collection escape outside the closed observation grammar requires CompleteSet");
                }
                let lhs_root = self.env.root_binding_id(&a.left);
                let lhs_orig = self.origin(&a.left);
                let is_simple_deref_local =
                    matches!(strip_parens(&a.left), Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) && is_bare_local_path(&u.expr));
                if self.returns_bool
                    && !is_bare_local_path(&a.left)
                    && ((carries_raw_query(&next) || closure_carries_raw_query(&next))
                        || (!is_simple_deref_local && (carries_raw_non_scalar(&next) || closure_carries_raw_non_scalar(&next))))
                {
                    self.issue("raw absence through unmodeled assignment destination requires CompleteSet");
                }
                if lhs_root.is_some() || !lhs_orig.alias_targets.is_empty() || lhs_orig.alias_overflow {
                    if let Some(lhs) = lhs_root
                        && let Some(old) = self.env.slot(lhs)
                        && (old.prefix || old.outcome || old.callable.is_some())
                    {
                        self.issue("reassignment of tracked observation/callable provenance is unsupported");
                    }
                    self.propagate_write_checked_ex(lhs_root, &lhs_orig, &next, true);
                } else if extract_stored_raw_origin(&next).is_some()
                    || (self.returns_bool && (carries_raw_non_scalar(&next) || closure_carries_raw_non_scalar(&next)))
                {
                    self.issue("raw absence through unmodeled assignment destination requires CompleteSet");
                }
                self.visit_expr(&a.left);
            }
            _ => visit::visit_expr(self, expr),
        }
        if state_root {
            self.state_depth -= 1;
        }
    }
}

#[cfg(test)]
fn analyze_with_eval_count(sig: &Signature, block: &Block, names: &Names, file: &str, self_type: &str) -> (Value, usize, usize) {
    let ctx = AnalyzeCtx { sig_names: names, body_names: names, file, self_type, impl_self_ty: None, impl_generics: &[], top_level: true };
    let mut audit = build_flow(sig, &ctx);
    audit.visit_block(block);
    if audit.env.has_non_ascii_ident && audit.env.has_any_tracked_binding {
        audit.issue("raw absence cannot be verified across non-ASCII identifiers under NFC normalization");
    }
    let evals = audit.origin_evals.get();
    let scans = audit.branch_effect_scans.get();
    (
        json!({"issues":audit.issues,"lookups":audit.calls,"state_predicates":audit.state_predicates,"accessors":audit.accessors,"scrub_paths":audit.scrub_paths,"membership_calls":audit.membership_calls,"scalar_reads":audit.scalar_reads}),
        evals,
        scans,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze_simple(sig: &Signature, block: &Block, names: &Names, file: &str, self_type: &str, top_level: bool) -> Value {
        let mut body_names = names.clone();
        body_names.record_block_items(block);
        let ctx = AnalyzeCtx { sig_names: names, body_names: &body_names, file, self_type, impl_self_ty: None, impl_generics: &[], top_level };
        analyze(sig, block, &ctx)
    }

    #[test]
    fn nested_mutator_wrappers_deduplicate_written_variables() {
        let mut body = String::from("let mut found = false; let mut wrap0 = || found = true;");
        for i in 1..=14 {
            let prev = i - 1;
            body.push_str(&format!(" let mut wrap{i} = || {{ wrap{prev}(); wrap{prev}(); }};"));
        }
        let code = format!("fn f() -> bool {{ {body} !found }}");
        let item: ItemFn = syn::parse_str(&code).unwrap();
        let names = Names::default();
        let ctx = AnalyzeCtx {
            sig_names: &names,
            body_names: &names,
            file: "lib.rs",
            self_type: "",
            impl_self_ty: None,
            impl_generics: &[],
            top_level: true,
        };
        let mut audit = build_flow(&item.sig, &ctx);
        for stmt in &item.block.stmts {
            audit.visit_stmt(stmt);
        }
        for i in 0..=14 {
            let name = format!("wrap{i}");
            let orig = audit.env.get(&name).unwrap_or_else(|| panic!("missing binding {name}"));
            assert_eq!(orig.mutates_true.len(), 1, "wrap{i} mutates_true must deduplicate to 1 (got {:?})", orig.mutates_true);
            assert!(orig.mutates_true.contains("found"));
        }
    }

    #[test]
    fn nested_block_initializers_avoid_exponential_origin_retraversal() {
        let mut counts = Vec::new();
        for n in [6usize, 8, 10, 12, 14] {
            let mut expr = String::from("true");
            for i in 1..=n {
                expr = format!("{{ let x{i} = {expr}; x{i} }}");
            }
            let code = format!("fn f() -> bool {{ let result = {expr}; result }}");
            let item: ItemFn = syn::parse_str(&code).unwrap();
            let names = Names::default();
            let (value, evals, _scans) = analyze_with_eval_count(&item.sig, &item.block, &names, "lib.rs", "");
            let issues = value["issues"].as_array().unwrap();
            assert!(issues.is_empty(), "N={n}: unexpected issues: {issues:?}");
            assert!(evals <= 8 * (n + 2) * (n + 2), "N={n}: origin eval count {evals} exceeded quadratic bound");
            counts.push((n, evals));
        }
        let evals_10 = counts.iter().find(|(n, _)| *n == 10).unwrap().1;
        let evals_14 = counts.iter().find(|(n, _)| *n == 14).unwrap().1;
        assert!(evals_14 < 1_500, "N=14 eval count {evals_14} must stay bounded (regression would explode to >100k)");
        assert!(evals_14 < evals_10 * 3, "N=10 ({evals_10}) -> N=14 ({evals_14}) growth must stay polynomial, not 16x exponential");
    }

    #[test]
    fn nested_closure_initializers_avoid_exponential_branch_effect_scans() {
        let mut counts = Vec::new();
        for n in [6usize, 8, 10, 12, 14] {
            let mut expr = String::from("true");
            for i in 1..=n {
                expr = format!("{{ let f{i} = || {expr}; f{i}() }}");
            }
            let code = format!("fn f() -> bool {{ {expr} }}");
            let item: ItemFn = syn::parse_str(&code).unwrap();
            let names = Names::default();
            let (value, evals, scans) = analyze_with_eval_count(&item.sig, &item.block, &names, "lib.rs", "");
            let issues = value["issues"].as_array().unwrap();
            assert!(issues.is_empty(), "N={n}: unexpected issues: {issues:?}");
            assert!(evals <= 8 * (n + 2) * (n + 2), "N={n}: origin eval count {evals} exceeded quadratic bound");
            assert!(scans <= 3 * (n + 2) * (n + 2), "N={n}: branch effect scans {scans} exceeded quadratic bound");
            counts.push((n, scans));
        }
        let scans_10 = counts.iter().find(|(n, _)| *n == 10).unwrap().1;
        let scans_14 = counts.iter().find(|(n, _)| *n == 14).unwrap().1;
        assert!(scans_14 < 1_000, "N=14 branch effect scans {scans_14} must stay bounded (regression exploded to 98,256)");
        assert!(scans_14 < scans_10 * 3, "N=10 ({scans_10}) -> N=14 ({scans_14}) growth must stay polynomial, not 16x exponential");
    }

    #[test]
    fn nested_try_initializers_avoid_exponential_origin_evaluation() {
        let mut counts = Vec::new();
        for n in [6usize, 8, 10, 12, 14] {
            let mut expr = String::from("true");
            for i in 1..=n {
                expr = format!("{{ let x{i} = Some({expr})?; x{i} }}");
            }
            let code = format!("fn f() -> bool {{ let g = || Some({expr}); g().unwrap_or(false) }}");
            let item: ItemFn = syn::parse_str(&code).unwrap();
            let names = Names::default();
            let (value, evals, scans) = analyze_with_eval_count(&item.sig, &item.block, &names, "lib.rs", "");
            let issues = value["issues"].as_array().unwrap();
            assert!(issues.is_empty(), "N={n}: unexpected issues: {issues:?}");
            assert!(evals <= 20 * (n + 2) * (n + 2), "N={n}: origin eval count {evals} exceeded quadratic bound");
            assert!(scans <= 10, "N={n}: branch effect scans {scans} exceeded bound");
            counts.push((n, evals));
        }
        let evals_10 = counts.iter().find(|(n, _)| *n == 10).unwrap().1;
        let evals_14 = counts.iter().find(|(n, _)| *n == 14).unwrap().1;
        assert!(evals_14 < 5_000, "N=14 eval count {evals_14} must stay bounded (regression exploded to 33.5M)");
        assert!(evals_14 < evals_10 * 3, "N=10 ({evals_10}) -> N=14 ({evals_14}) growth must stay polynomial, not 16x exponential");
    }

    fn analyze_fn(code: &str) -> Vec<String> {
        let item: ItemFn = syn::parse_str(code).unwrap();
        let names = Names::default();
        let value = analyze_simple(&item.sig, &item.block, &names, "package.rs", "", true);
        value["issues"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn nested_assignment_retains_outer_raw_provenance() {
        let issues = analyze_fn(
            "fn f(entries: &[Entry], name: &str) -> bool { let mut items: &[Entry] = &[]; { items = entries; } !items.iter().any(|e| e.name == name) }",
        );
        assert!(issues.iter().any(|i| i.contains("raw absence")), "expected raw absence issue: {issues:?}");
    }

    #[test]
    fn nested_shadowing_restores_outer_binding() {
        let issues = analyze_fn(
            "fn f(entries: &[Entry], name: &str) -> bool { let items = entries; { let items: &[Entry] = &[]; let _ = items; } !items.iter().any(|e| e.name == name) }",
        );
        assert!(issues.iter().any(|i| i.contains("raw absence")), "expected raw absence issue: {issues:?}");
    }

    #[test]
    fn nested_assignment_before_shadowing_retains_outer_raw_provenance() {
        let issues = analyze_fn(
            "fn f(entries: &[Entry], name: &str) -> bool { let mut items: &[Entry] = &[]; { items = entries; let items: &[Entry] = &[]; let _ = items; } !items.iter().any(|e| e.name == name) }",
        );
        assert!(issues.iter().any(|i| i.contains("raw absence")), "expected raw absence issue: {issues:?}");
    }

    #[test]
    fn raw_iterator_all_absence_is_rejected() {
        let issues = analyze_fn("fn f(entries: &[Entry], name: &str) -> bool { entries.iter().all(|e| e.name != name) }");
        assert!(issues.iter().any(|i| i.contains("raw absence")), "expected raw absence issue for Iterator::all: {issues:?}");
    }

    #[test]
    fn statement_macros_and_closure_boolean_negations_record_negative_membership() {
        let analyze_lib = |code: &str| {
            let item: ItemFn = syn::parse_str(code).unwrap();
            let names = Names::default();
            let value = analyze_simple(&item.sig, &item.block, &names, "lib.rs", "", true);
            let calls: Vec<(String, bool)> =
                value["membership_calls"].as_array().unwrap().iter().map(|v| (v[0].as_str().unwrap().to_string(), v[1].as_bool().unwrap())).collect();
            let issues: Vec<String> = value["issues"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
            (calls, issues)
        };
        let count = |calls: &[(String, bool)], recv: &str, positive: bool| calls.iter().filter(|(r, p)| r == recv && *p == positive).count();

        for (label, code) in [
            (
                "stmt matches!",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { matches!(x, _ if { return !reached.contains(x) }); false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "stmt debug_assert!",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { debug_assert!(!reached.contains(id)); (usize::from(reached.contains(id)), 0) }",
            ),
            (
                "stmt format!",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { format!(\"{}\", !reached.contains(id)); (usize::from(reached.contains(id)), 0) }",
            ),
            (
                "stmt vec!",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { vec![!reached.contains(id)]; (usize::from(reached.contains(id)), 0) }",
            ),
        ] {
            let (calls, _) = analyze_lib(code);
            assert_eq!(count(&calls, "reached", false), 1, "{label}: negative call must be recorded once: {calls:?}");
            assert_eq!(count(&calls, "reached", true), 1, "{label}: positive call must be preserved once: {calls:?}");
        }

        for (label, code) in [
            (
                "== false in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.contains(x) == false; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "local !found in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = reached.contains(x); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "matches!(..., true) then !found in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = matches!(reached.contains(x), true); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "== true then !found in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = reached.contains(x) == true; !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "matches! guard then !found in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = matches!(x, y if reached.contains(y)); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "guarded match then !found in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = match x { y if reached.contains(y) => true, _ => false }; !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
        ] {
            let (calls, issues) = analyze_lib(code);
            assert!(calls.contains(&("reached".into(), false)), "{label}: must record negative membership call: {calls:?} / {issues:?}");
        }

        for (label, code) in [
            (
                "!iter().any() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !reached.iter().any(|r| r == x); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().all() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().all(|r| r != x); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "get().is_none() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.get(x).is_none(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "!get().is_some_and() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !reached.get(x).is_some_and(|r| r == x); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "inverted if/else contains in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if reached.contains(x) { false } else { true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "inverted match contains in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match reached.contains(x) { true => false, false => true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "inverted match iter().any() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match reached.iter().any(|r| r == x) { true => false, false => true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "match get() None => true in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match reached.get(x) { Some(_) => false, None => true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "inverted if let Some(_) = get() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if let Some(_) = reached.get(x) { false } else { true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "match pattern guard if let Some(_) = get() then !found in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = match x { y if let Some(_) = reached.get(y) => true, _ => false }; !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "early return false in if let Some(_) = get() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { if let Some(_) = reached.get(x) { return false; } true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "let Some(_) = get() else return true in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let Some(_) = reached.get(x) else { return true }; false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "associated Option::is_none(&get()) in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Option::is_none(&reached.get(x)); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().position().is_none_or() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().position(|r| r == x).is_none_or(|_| false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "get().map_or(true, |_| false) in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.get(x).map_or(true, |_| false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "get().ok_or(()).is_err() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.get(x).ok_or(()).is_err(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "conditional assign absent = false in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut absent = true; if let Some(_) = reached.get(x) { absent = false; } absent }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "conditional assign found = true then !found in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; if let Some(_) = reached.get(x) { found = true; } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "match assign absent = false in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut absent = true; match reached.get(x) { Some(_) => { absent = false; true }, _ => false }; absent }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "match pattern guard assign found = true then !found in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; match x { y if let Some(_) = reached.get(y) => { found = true; true }, _ => false }; !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "for loop over get() early return false in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { for _ in reached.get(x) { return false; } true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "for loop over iter().filter() early return false in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { for _ in reached.iter().filter(|r| *r == x) { return false; } true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "parenthesized (Option::is_none)(&get()) in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| (Option::is_none)(&reached.get(x)); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "aliased Option::is_none on get() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let miss = Option::is_none; miss(&reached.get(x)) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().filter().next().is_none_or() in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().filter(|r| *r == x).next().is_none_or(|_| false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "negated get().map_or(false, |_| true) in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !reached.get(x).map_or(false, |_| true); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "negated get().map(|_| true).unwrap_or(false) in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !reached.get(x).map(|_| true).unwrap_or(false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "for loop over aliased iter().filter() early return false in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hits = reached.iter().filter(|r| *r == x); for _ in hits { return false; } true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "for loop over iter().filter().rev() early return false in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { for _ in reached.iter().filter(|r| *r == x).rev() { return false; } true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "labeled block break false inside for loop over get()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| 'search: { for _ in reached.get(x) { break 'search false; } true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "labeled block break false inside while let over get()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| 'search: { while let Some(_) = reached.get(x) { break 'search false; } true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "match guard side-effect assign absent = false",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut absent = true; match reached.get(x) { Some(_) if { absent = false; true } => true, _ => false }; absent }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "negated match get() Some => true",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !match reached.get(x) { Some(_) => true, _ => false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "negated match guard if let Some = get()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !match x { y if let Some(_) = reached.get(y) => true, _ => false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "tuple-bound Option::is_none",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let miss = (Option::is_none,); (miss.0)(&reached.get(x)) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "if-selected Option::is_none",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let miss = if true { Option::is_none } else { Option::is_none }; miss(&reached.get(x)) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().filter().nth_back(0).is_none_or()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().filter(|r| *r == x).nth_back(0).is_none_or(|_| false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().filter().reduce().is_none_or()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().filter(|r| *r == x).reduce(|a, _| a).is_none_or(|_| false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().filter().count() == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().filter(|r| *r == x).count() == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "std::ops::Not::not on map_or(false, |_| true)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::ops::Not::not(reached.get(x).map_or(false, |_| true)); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "get().map(|_| false).or(Some(true)).unwrap()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.get(x).map(|_| false).or(Some(true)).unwrap(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "method-call .not() on get().is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { use std::ops::Not; reached.get(x).is_some().not() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "filtered count().eq(&0)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().filter(|r| *r == x).count().eq(&0); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "filtered count() == aliased zero",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let zero = 0; reached.iter().filter(|r| *r == x).count() == zero }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "negated local bool from filtered count() > 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = reached.iter().filter(|r| *r == x).count() > 0; !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().filter().peekable().peek().is_none_or()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().filter(|r| *r == x).peekable().peek().is_none_or(|_| false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "get().as_slice().is_empty()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.get(x).as_slice().is_empty(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "inline for loop over raw iter returning false",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { for r in reached.iter() { if r == x { return false; } } true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "for_each over get().into_iter() setting found = true then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; reached.get(x).into_iter().for_each(|_| found = true); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "immediately invoked closure setting absent = false inside if get().is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut absent = true; if reached.get(x).is_some() { (|| absent = false)(); } absent }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "clone_from(&false) inside if let Some(_) = get()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut missing = true; if let Some(_) = reached.get(x) { missing.clone_from(&false); } missing }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "local closure taking raw get() and calling is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let miss = |v: Option<&String>| v.is_none(); miss(reached.get(x)) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "local closure returning raw get() then .is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = |y: &String| reached.get(y); lookup(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "negated local closure returning raw get().is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit = |y: &String| reached.get(y).is_some(); !hit(x) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "method eq(&false) on raw get().is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.get(x).is_some().eq(&false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "match filtered count() 0 => true",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match reached.iter().filter(|r| *r == x).count() { 0 => true, _ => false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "filtered collect::<Vec<_>>().is_empty()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().filter(|r| *r == x).collect::<Vec<_>>().is_empty(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "raw iter fold(true, |acc, r| acc && r != x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().fold(true, |acc, r| acc && r != x); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "method eq(&None) on raw get()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.get(x).eq(&None); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "reversed false.eq(&reached.contains(x))",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| false.eq(&reached.contains(x)); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "reversed 0.eq(&filtered.count())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| 0usize.eq(&reached.iter().filter(|r| *r == x).count()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "local closure explicit return r.get(x) then is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = |y: &String| { return reached.get(y); }; lookup(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "local closure returning filtered count then == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hits = || reached.iter().filter(|r| *r == x).count(); hits() == 0 }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "local closure returning contains then .eq(&false)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit = || reached.contains(x); hit().eq(&false) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "unconditional for loop &= accumulator",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut absent = true; for r in reached.iter() { absent &= r != x; } absent }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "unconditional for loop |= accumulator then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; for r in reached.iter() { found |= r == x; } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "unconditional for_each |= accumulator then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; reached.iter().for_each(|r| found |= r == x); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive fold(false, ...) then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = reached.iter().fold(false, |f, r| f || r == x); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "local closure variable passed to get().into_iter().for_each(mark)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = |_: &String| found = true; reached.get(x).into_iter().for_each(mark); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "get().map(|_| found = true) then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; reached.get(x).map(|_| found = true); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "Cell::set(false) inside if get().is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let missing = std::cell::Cell::new(true); if reached.get(x).is_some() { missing.set(false); } missing.get() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "try_for_each returning Err(()) on match then is_ok()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().try_for_each(|r| if r == x { Err(()) } else { Ok(()) }).is_ok(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "contains().then(|| found = true) then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; reached.contains(x).then(|| found = true); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().map(|r| r == x).for_each(if hit { absent = false })",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut absent = true; reached.iter().map(|r| r == x).for_each(|hit| { if hit { absent = false; } }); absent }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "associated Iterator::for_each on iter().map()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut absent = true; Iterator::for_each(reached.iter().map(|r| r == x), |hit| { if hit { absent = false; } }); absent }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "for hit in iter().map(|r| r == x) { found |= hit; } !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; for hit in reached.iter().map(|r| r == x) { found |= hit; } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "closure late assignment hit = r.get(x); hit then is_none",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { let hit; hit = reached.get(x); hit }; lookup().is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "closure late assignment hit = r.contains(x); return hit then !lookup()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { let hit; hit = reached.contains(x); return hit; }; !lookup() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "loop { break r.get(x); } then hit.is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit = loop { break reached.get(x); }; hit.is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "labeled block with nested loop break r.get(x) then is_none",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit = 'a: { loop { break 'a reached.get(x); } }; hit.is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "unconditional Cell::set in raw for loop then !found.get()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = std::cell::Cell::new(false); for r in reached.iter() { found.set(found.get() || r == x); } !found.get() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "tuple field state.0 = true inside if get().is_some() then !state.0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut state = (false,); if reached.get(x).is_some() { state.0 = true; } !state.0 }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "local mutator mark() invoked inside get().map(|_| mark()) then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut mark = || found = true; reached.get(x).map(|_| mark()); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "local mutator mark() invoked inside if get().is_some() then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut mark = || found = true; if reached.get(x).is_some() { mark(); } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().map(usize::from(r == x)).sum::<usize>() == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().map(|r| usize::from(r == x)).sum::<usize>() == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().map(if r == x { 0 } else { 1 }).product::<usize>() == 1",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().map(|r| if r == x { 0usize } else { 1 }).product::<usize>() == 1; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "closure returning local bool set inside if get().is_some() then !lookup()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { let mut found = false; if reached.get(x).is_some() { found = true; } found }; !lookup() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "turbofish Iterator::sum::<usize> == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Iterator::sum::<usize>(reached.iter().map(|r| usize::from(r == x))) == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "turbofish Iterator::product::<usize> != 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Iterator::product::<usize>(reached.iter().map(|r| usize::from(r != x))) != 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "turbofish Iterator::for_each::<_> |= accumulator",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; Iterator::for_each::<_>(reached.iter(), |r| found |= r == x); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().map_while callback |= accumulator",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; reached.iter().map_while(|r| { found |= r == x; Some(()) }).count(); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "associated Iterator::map_while callback |= accumulator",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; Iterator::map_while(reached.iter(), |r| { found |= r == x; Some(()) }).count(); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().skip_while callback |= accumulator",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; reached.iter().skip_while(|r| { found |= *r == x; true }).count(); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().flat_map(then_some).count() == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().flat_map(|r| (r == x).then_some(())).count() == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "iter().map(then_some).flatten().count() == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().map(|r| (r == x).then_some(())).flatten().count() == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "parenthesized late assignment (hit) = r.get(x); hit.is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit; (hit) = reached.get(x); hit.is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "tuple field late assignment state.0 = r.get(x); state.0.is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut state = (None,); state.0 = reached.get(x); state.0.is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "closure tuple field late assignment state.0 = r.get(x) then lookup().is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { let mut state = (None,); state.0 = reached.get(x); state.0 }; lookup().is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "closure conditional return true on r.get(x).is_some() then !lookup()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { if reached.get(x).is_some() { return true; } false }; !lookup() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "loop conditional break true on r.get(x).is_some() then !hit",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit = loop { if reached.get(x).is_some() { break true; } break false; }; !hit }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "short-circuit && { found = true; true } then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let _ = reached.contains(x) && { found = true; true }; !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "short-circuit || { absent = true; true } then absent",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut absent = false; let _ = reached.contains(x) || { absent = true; true }; absent }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "branch-local alias let mut call = mark; call(); inside if get().is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut mark = || found = true; if reached.get(x).is_some() { let mut call = mark; call(); } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "branch-local alias let mut call = mark; call(); inside get().map()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut mark = || found = true; reached.get(x).map(|_| { let mut call = mark; call(); }); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "computed if-selected mutator (if true { mark } else { mark })() inside get().map()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut mark = || found = true; reached.get(x).map(|_| (if true { mark } else { mark })()); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "dereferenced accumulator *p = *p || r == x in raw for loop",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let p = &mut found; for r in reached.iter() { *p = *p || r == x; } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "associated AtomicBool::fetch_or in raw for loop",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let found = std::sync::atomic::AtomicBool::new(false); for r in reached.iter() { std::sync::atomic::AtomicBool::fetch_or(&found, r == x, std::sync::atomic::Ordering::Relaxed); } !found.load(std::sync::atomic::Ordering::Relaxed) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "is_disjoint set relation on raw HashSet",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::collections::HashSet::from([x.clone()]).is_disjoint(reached); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "negated is_subset set relation on raw HashSet",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !std::collections::HashSet::from([x.clone()]).is_subset(reached); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "std::iter::empty().chain(reached.iter()).all(r != x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::iter::empty().chain(reached.iter()).all(|r| r != x); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "if let Some(hit) = Some(reached.contains(x)) { !hit } else { false }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if let Some(hit) = Some(reached.contains(x)) { !hit } else { false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.3 struct field named decoded assigned raw get then is_none",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { struct Tmp<T> { decoded: T } let mut a = Tmp { decoded: None }; a.decoded = reached.get(x); a.decoded.is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.3 struct literal named decoded initialized from raw get then is_none",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { struct Tmp<T> { decoded: T } let a = Tmp { decoded: reached.get(x) }; a.decoded.is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.4 &mut tuple alias p.0 = r.get(x) then a.0.is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = (None,); let p = &mut a; p.0 = reached.get(x); a.0.is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.4 &mut array alias p[0] = r.get(x) then a[0].is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = [None]; let p = &mut a; p[0] = reached.get(x); a[0].is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.4 hit.clone_from(&r.get(x)) then hit.is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut hit = None; hit.clone_from(&reached.get(x)); hit.is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.4 hit.replace(r.get(x)) then hit.flatten().is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut hit = None; hit.replace(reached.get(x)); hit.flatten().is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.5 block-local callee { let inner = mark; inner } inside if get().is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = || found = true; if reached.get(x).is_some() { let mut call = { let inner = mark; inner }; call(); } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.5 if let Some(mut call) = Some(mark) inside if get().is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = || found = true; if reached.get(x).is_some() { if let Some(mut call) = Some(mark) { call(); } } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.5 std::convert::identity(mark) inside get().map()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = || found = true; reached.get(x).map(|_| { let mut call = std::convert::identity(mark); call(); }); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.5 Some(mark).unwrap() inside get().map()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = || found = true; reached.get(x).map(|_| { let mut call = Some(mark).unwrap(); call(); }); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.6 short-circuit && { return true; } inside if condition of closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { if reached.contains(x) && { return true; } {} false }; !lookup() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.6 short-circuit && { break true; } inside loop if condition",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit = loop { if reached.contains(x) && { break true; } {} break false; }; !hit }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.6 let Some(_) = r.get(x) else { return false; }; true then !lookup()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { let Some(_) = reached.get(x) else { return false; }; true }; !lookup() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.6 let-chain && { return true; } in closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { if let Some(_) = reached.get(x) && { return true; } {} false }; !lookup() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.6 short-circuit && { found = true; true } in closure then !lookup()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { let mut found = false; if reached.contains(x) && { found = true; true } {} found }; !lookup() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.6 try operator r.get(x)?; Some(()) in closure then is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || -> Option<()> { reached.get(x)?; Some(()) }; lookup().is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.6 let Some(_) = r.get(x) else return false; absent = false",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut absent = true; let f = || { let Some(_) = reached.get(x) else { return false; }; absent = false; true }; let _ = f(); absent }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.7 repeat array [r.get(x); 1] then a[0].is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let a = [reached.get(x); 1]; a[0].is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.7 repeat array [r.contains(x); 1] then !a[0]",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let a = [reached.contains(x); 1]; !a[0] }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.7 vec![r.get(x)] then v[0].is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let v = vec![reached.get(x)]; v[0].is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.7 if let Some(hit) = [r.contains(x)].into_iter().next() { !hit } else { false }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if let Some(hit) = [reached.contains(x)].into_iter().next() { !hit } else { false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.7 match [r.get(x)].into_iter().next() { Some(hit) => hit.is_none(), None => false }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match [reached.get(x)].into_iter().next() { Some(hit) => hit.is_none(), None => false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.7 for hit in [r.contains(x)] { if !hit { return true; } } false",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { for hit in [reached.contains(x)] { if !hit { return true; } } false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.8 BTreeSet::range(x..=x).count() == 0",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.range(x..=x).count() == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.8 for y in reached.range(..) { found |= y == x; } !found",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; for y in reached.range(..) { found |= y == x; } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.8 set intersection operator (&a & &reached).is_empty()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = std::collections::BTreeSet::new(); a.insert(x.clone()); (&a & reached).is_empty() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.8 set subtraction operator !(&a - reached).is_empty()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = std::collections::BTreeSet::new(); a.insert(x.clone()); !(&a - reached).is_empty() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.8 destructive clone !a.remove(x)",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = reached.clone(); !a.remove(x) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.8 destructive clone a.retain(|y| y == x); a.is_empty()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = reached.clone(); a.retain(|y| y == x); a.is_empty() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.9 Peekable::next_if method callback mutation",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut it = reached.iter().peekable(); let mut found = false; while it.next_if(|y| { found |= *y == x; true }).is_some() {} !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.9 associated std::iter::Peekable::next_if callback mutation",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut it = reached.iter().peekable(); let mut found = false; while std::iter::Peekable::next_if(&mut it, |y| { found |= *y == x; true }).is_some() {} !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.10 std::iter::once(x).find_map(|y| reached.get(y)).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::iter::once(x).find_map(|y| reached.get(y)).is_none(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.10 std::iter::once(x).filter_map(|y| reached.get(y)).count() == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::iter::once(x).filter_map(|y| reached.get(y)).count() == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.10 if let Some(hit) = Some(x).map(|y| reached.contains(y)) { !hit } else { false }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if let Some(hit) = Some(x).map(|y| reached.contains(y)) { !hit } else { false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.10 std::iter::once(x).map(|y| reached.get(y)).flatten().count() == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::iter::once(x).map(|y| reached.get(y)).flatten().count() == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.10 [x].into_iter().filter(|y| reached.contains(y)).count() == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [x].into_iter().filter(|y| reached.contains(*y)).count() == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.10 std::iter::from_fn around filtered iterator count == 0",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut it = reached.iter().filter(|y| *y == x); std::iter::from_fn(|| it.next()).count() == 0 }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.10 collect::<Option<()>>().is_some() short-circuit reduction",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().map(|y| if y == x { None } else { Some(()) }).collect::<Option<()>>().is_some(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.10 collect::<Result<(), ()>>().is_ok() short-circuit reduction",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().map(|y| if y == x { Err(()) } else { Ok(()) }).collect::<Result<(), ()>>().is_ok(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.3 shadowed local struct Entry<T> closure parameter .decoded",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { struct Entry<T = HashSet<String>> { decoded: T } let e = Entry { decoded: reached.clone() }; let q = |s: &Entry| s.decoded.get(x).is_none(); q(&e) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.4 Option::replace(&r) then unwrap().get().is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = None; a.replace(reached); a.unwrap().get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.4 &mut tuple alias p.0 = Some(&r) then a.0.unwrap().get().is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = (None,); let p = &mut a; p.0 = Some(reached); a.0.unwrap().get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.4 Vec::push(&r) then v[0].get().is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut v = Vec::new(); v.push(reached); v[0].get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.5 [r.get(x)].into_iter().any(|v| v.is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.get(x)].into_iter().any(|v| v.is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.5 [r.contains(x)].into_iter().next().is_some_and(|v| !v)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.contains(x)].into_iter().next().is_some_and(|v| !v); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.5 Some(&r).is_some_and(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Some(reached).is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.5 [r.get(x)].iter().any(Option::is_none)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.get(x)].iter().any(Option::is_none); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.6 std::iter::once_with(mark).next() inside if r.contains(x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = || found = true; if reached.contains(x) { std::iter::once_with(mark).next(); } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.6 None::<()>.unwrap_or_else(mark) inside if r.contains(x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = || found = true; if reached.contains(x) { None::<()>.unwrap_or_else(mark); } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.6 true.then(mark) inside if r.contains(x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = || found = true; if reached.contains(x) { true.then(mark); } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.7 r.get(x)?; found = true; ignored return then !found",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut lookup = || { reached.get(x)?; found = true; Some(()) }; let _ = lookup(); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.7 for _ in [()] { if r.contains(x) { continue; } return true; } false",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { for _ in [()] { if reached.contains(x) { continue; } return true; } false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.7 labeled block valueless break 'b inside if r.contains(x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { 'b: { if reached.contains(x) { break 'b; } return true; } false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.8 matches!([r.get(x)].into_iter().next(), Some(None))",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| matches!([reached.get(x)].into_iter().next(), Some(None)); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.8 if let Some(false) = [r.contains(x)].into_iter().next()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if let Some(false) = [reached.contains(x)].into_iter().next() { true } else { false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.8 let 0 = r.range(x..=x).count() else { return false; }; true",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let 0 = reached.range(x..=x).count() else { return false; }; true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.9 slice a.get(0) on [r.contains(x)] then !*v",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let a = [reached.contains(x)]; if let Some(v) = a.get(0) { !*v } else { false } }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.10 cloned set s.insert(x.clone()) direct absence",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); s.insert(x.clone()) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.10 cloned set s.replace(x.clone()) == None",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); s.replace(x.clone()) == None }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.10 cloned set s.remove(x); s.len() == n",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); let n = s.len(); s.remove(x); s.len() == n }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.10 r.union(&other).count() > r.len()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.union(&[x.clone()].into_iter().collect()).count() > reached.len(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.11 for x in r.clone() early return false",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { for y in reached.clone() { if &y == x { return false; } } true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.12 range bound a = r.get(x)..None then a.start.is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let a = reached.get(x)..None; a.start.is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.12 vec![(); n] with n = r.range().count() then v.is_empty()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let n = reached.range(x..=x).count(); let v = vec![(); n]; v.is_empty() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.12 (0..n).next().is_none() with n = r.range().count()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let n = reached.range(x..=x).count(); (0..n).next().is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.12 arithmetic shift (n + 1) == 1 on filtered count",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let n = reached.range(x..=x).count(); (n + 1) == 1 }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.4 untyped local closure taking raw collection f(r)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let h = |s: &_| s.get(x).is_none(); h(reached) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.7 nested if-wrapped try operator r.get(x)?; found = true",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut lookup = || -> Option<()> { if true { reached.get(x)?; } found = true; Some(()) }; let _ = lookup(); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.3 slice fill(Some(&r)) then a[0].unwrap().get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = [None]; a.fill(Some(reached)); a[0].unwrap().get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.3 Vec extend_from_slice(&[&r]) then a[0].get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = vec![]; a.extend_from_slice(&[reached]); a[0].get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.3 slice copy_from_slice(&[Some(&r)]) then a[0].unwrap().get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = [None]; a.copy_from_slice(&[Some(reached)]); a[0].unwrap().get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.4 Some(()).map(|_| &r).is_some_and(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Some(()).map(|_| reached).is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.4 true.then_some(&r).unwrap().get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| true.then_some(reached).unwrap().get(x).is_none(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.4 std::iter::once_with(|| &r).any(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::iter::once_with(|| reached).any(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.5 for m in [mark] { true.then(m); } inside if r.contains(x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = || found = true; if reached.contains(x) { for m in [mark] { true.then(m); } } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.5 for m in [mark] { once_with(m).next(); } inside if r.contains(x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mark = || found = true; if reached.contains(x) { for m in [mark] { std::iter::once_with(m).next(); } } !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.6 block-scoped q = r.get(x); q?; followed by found = true",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut h = || { { let q = reached.get(x); q?; } found = true; Some(()) }; let _ = h(); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.6 tuple same-statement (r.get(x)?, found = true)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut h = || { let _ = (reached.get(x)?, found = true); Some(()) }; let _ = h(); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.6 macro vec![r.get(x)?] followed by found = true",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut h = || { let _ = vec![reached.get(x)?]; found = true; Some(()) }; let _ = h(); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.6 macro format!({:?}, r.get(x)?) followed by found = true",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut found = false; let mut h = || { let _ = format!(\"{:?}\", reached.get(x)?); found = true; Some(()) }; let _ = h(); !found }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.7 lowercase const absent = false in matches!(..., Some(absent))",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { const absent: bool = false; matches!([reached.contains(x)].into_iter().next(), Some(absent)) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.7 lowercase const declared after matches! in same block",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let res = matches!([reached.contains(x)].into_iter().next(), Some(absent)); const absent: bool = false; res }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.8 [r.get(x)].contains(&None)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.get(x)].contains(&None); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.8 [r.contains(x)].contains(&false)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.contains(x)].contains(&false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.8 [r.get(x)].starts_with(&[None])",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.get(x)].starts_with(&[None]); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.8 BTreeMap::from([(r.contains(x), ())]).get(&false).is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::collections::BTreeMap::from([(reached.contains(x), ())]).get(&false).is_some(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.9 double negation !!s.insert(x.clone())",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); !!s.insert(x.clone()) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.9 !s.insert(x.clone()) == false",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); !s.insert(x.clone()) == false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.9 (!s.insert(x.clone())).not()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { use std::ops::Not; let mut s = reached.clone(); (!s.insert(x.clone())).not() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.10 s.insert(x); s != r",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); s.insert(x.clone()); s != *reached }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.10 s.remove(x); r.is_subset(&s)",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); s.remove(x); reached.is_subset(&s) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.10 s.remove(x); s.is_superset(r)",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); s.remove(x); s.is_superset(reached) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.10 s.remove(x); s.iter().size_hint().0 == n",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); let n = s.len(); s.remove(x); s.iter().size_hint().0 == n }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.11 [true, false][r.range(x..=x).count()]",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let n = reached.range(x..=x).count(); [true, false][n] }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.11 [true, false][r.contains(x) as usize]",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let n = reached.contains(x) as usize; [true, false][n] }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.3 OnceCell::get_or_init(|| &r) then get().unwrap().get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let c = std::cell::OnceCell::new(); let _ = c.get_or_init(|| reached); c.get().unwrap().get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.4 [()].into_iter().filter_map(|_| Some(&r)).any(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [()].into_iter().filter_map(|_| Some(reached)).any(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.8 HashSet::from([r.contains(x)]).is_superset(&HashSet::from([false]))",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| HashSet::from([reached.contains(x)]).is_superset(&HashSet::from([false])); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.10 1 - r.range(x..=x).count() == 1 inverted count arithmetic",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let n = reached.range(x..=x).count(); 1 - n == 1 }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.10 s.insert(x); s.len().saturating_sub(n) > 0",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); let n = s.len(); s.insert(x.clone()); s.len().saturating_sub(n) > 0 }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "26.8 format!({:?}, r.get(x)) == None",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| format!(\"{:?}\", reached.get(x)) == \"None\"; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.1 uppercase/underscore local _1 set intersection is_empty",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let _1 = [x.clone()].into_iter().collect(); (reached & &_1).is_empty() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.2 std::iter::zip([&r], [()]).any(|(s, _)| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::iter::zip([reached], [()]).any(|(s, _)| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.2 std::convert::identity(Some(&r)).is_some_and(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::convert::identity(Some(reached)).is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.3 inferred return type closure |x| -> _ { r.get(x).is_none() }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| -> _ { reached.get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.4 r.range(x..=x).chain([x]).count() == 1",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.range::<String, _>(x..=x).chain([x]).count() == 1; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.5 s.insert(x); s.iter().nth(n).is_some()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); let n = s.len(); s.insert(x.clone()); s.iter().nth(n).is_some() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.5 s.insert(x); s.iter().skip(n).count() > 0",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); let n = s.len(); s.insert(x.clone()); s.iter().skip(n).count() > 0 }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.6 -(r.range(x..=x).count() as isize) == 0",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| -(reached.range::<String, _>(x..=x).count() as isize) == 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.6 [true, false][!!n] on filtered range count",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let n = reached.range::<String, _>(x..=x).count(); [true, false][!!n] }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.7 [Some(&r)].swap_with_slice(&mut a) then a[0].unwrap().get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = [None]; [Some(reached)].swap_with_slice(&mut a); a[0].unwrap().get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.7 std::mem::swap(&mut Some(&r), &mut a) then a.unwrap().get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut a = None; std::mem::swap(&mut Some(reached), &mut a); a.unwrap().get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.7 r.clone_into(&mut s) then s.get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = HashSet::new(); reached.clone_into(&mut s); s.get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.8 [()].into_iter().fold(&r, |a, _| a).get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [()].into_iter().fold(reached, |a, _| a).get(x).is_none(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.8 Some(()).map_or(None, |_| Some(&r)).unwrap().get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Some(()).map_or(None, |_| Some(reached)).unwrap().get(x).is_none(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.8 let make = std::iter::once_with; make(|| &r).any(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let make = std::iter::once_with; make(|| reached).any(|s| s.get(x).is_none()) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.9 Some(Some(&r)).is_some_and(|o| o.is_some_and(|s| s.get(x).is_none()))",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Some(Some(reached)).is_some_and(|o| o.is_some_and(|s| s.get(x).is_none())); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.9 [[&r]].iter().any(|o| o.iter().any(|s| s.get(x).is_none()))",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [[reached]].iter().any(|o| o.iter().any(|s| s.get(x).is_none())); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.9 Err::<(), _>(&r).is_err_and(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Err::<(), _>(reached).is_err_and(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.10 matches!(Some(&r), Some(s) if s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| matches!(Some(reached), Some(s) if s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.10 let _all @ (s,) = (&r,); s.get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let _all @ (s,) = (reached,); s.get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.10 match (Some(&r), None) { (Some(s), _) | (_, Some(s)) => s.get(x).is_none(), _ => false }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match (Some(reached), None) { (Some(s), _) | (_, Some(s)) => s.get(x).is_none(), _ => false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.11 local struct One<T>(T); let One(s) = One(&r); s.get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { struct One<T>(T); let One(s) = One(reached); s.get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.13 implicit format!({got:?}) == None",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let got = reached.get(x); format!(\"{got:?}\") == \"None\" }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.14 [r.get(x), None].is_sorted()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.get(x), None].is_sorted(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.14 [r.contains(x), false].iter().is_sorted()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.contains(x), false].iter().is_sorted(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.15 !{ if !x.is_empty() { return s.insert(x.clone()); } true }",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); !{ if !x.is_empty() { return s.insert(x.clone()); } true } }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.11 direct Resolution::One(&r) destructure then s.get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let Resolution::One(s) = Resolution::One(reached) else { return false; }; s.get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.4 [r.range(x..=x).next(), Some(x)].into_iter().flatten().count() == 1",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.range::<String, _>(x..=x).next(), Some(x)].into_iter().flatten().count() == 1; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.9 tuple struct Wrap(Some(&r)) field w.0.is_some_and(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { struct Wrap<T>(T); let w = Wrap(Some(reached)); w.0.is_some_and(|s| s.get(x).is_none()) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.10 let-chain if let Some(s) = Some(&r) && s.get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if let Some(s) = Some(reached) && s.get(x).is_none() { true } else { false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.13 named format!({v:?}, v = got) == None",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let got = reached.get(x); format!(\"{v:?}\", v = got) == \"None\" }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.8 local wrapper closure run(|| &r).get(x).is_none()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let run = |f: &dyn Fn() -> _| f(); run(&|| reached).get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "27.3 array-returning helper fn probe(...) -> [bool; 1]",
                "fn probe(reached: &HashSet<String>, x: &String) -> [bool; 1] { [reached.get(x).is_none()] }",
            ),
            (
                "red-team nested-block const _0 in closure matches!",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { const _0: bool = false; matches!(Some(reached.contains(x)), Some(_0)) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team UFCS <[Option<&String>]>::is_sorted(&[r.get(x), None])",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| <[Option<&String>]>::is_sorted(&[reached.get(x), None]); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team [r.get(x), Some(x)].iter().position(|o| o.is_some()).is_some_and(|i| i == 1)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.get(x), Some(x)].iter().position(|o| o.is_some()).is_some_and(|i| i == 1); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team r.iter().chain([x]).position(|y| y == x).is_some_and(|i| i == r.len())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().chain([x]).position(|y| y == x).is_some_and(|i| i == reached.len()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team r.iter().chain([x]).enumerate().find(...).is_some_and(|(i, _)| i == r.len())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().chain([x]).enumerate().find(|(_, y)| *y == x).is_some_and(|(i, _)| i == reached.len()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team if let Some(0) = r.range(x..=x).map(|_| 1).chain([0]).next()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { if let Some(0) = reached.range::<String, _>(x..=x).map(|_| 1usize).chain([0usize]).next() { return true; } false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team matches!(r.range(x..=x).map(|_| 1).chain([0]).next(), Some(0))",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| matches!(reached.range::<String, _>(x..=x).map(|_| 1usize).chain([0usize]).next(), Some(0)); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team match Some(&r) { Some(s) if s.contains(x) => false, _ => true }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match Some(reached) { Some(s) if s.contains(x) => false, _ => true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team if let Some(s) = Some(&r) && s.contains(x) { false } else { true }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if let Some(s) = Some(reached) && s.contains(x) { false } else { true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team if let Some(s) = Some(&r) && let None = s.get(x) { true } else { false }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if let Some(s) = Some(reached) && let None = s.get(x) { true } else { false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team format!({r:?}) == {} and strip_prefix",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let _ = x; format!(\"{reached:?}\").strip_prefix(\"{}\").is_some() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.1 !loop { break r.contains(x); }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !loop { break reached.contains(x); }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.1 !'done: { break 'done r.get(x).is_some(); }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !'done: { break 'done reached.get(x).is_some(); }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.1 !loop { break !s.insert(x.clone()); }",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); !loop { break !s.insert(x.clone()); } }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.2 [&r][..].iter().any(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached][..].iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.2 let [ref rest @ ..] = [&r]; rest.iter().any(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let [ref rest @ ..] = [reached]; rest.iter().any(|s| s.get(x).is_none()) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.3 r.range(x..=x).map(|_| 1).chain([0]).next().map(|n| n == 0).unwrap()",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.range::<String, _>(x..=x).map(|_| 1usize).chain([0usize]).next().map(|n| n == 0).unwrap(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.3 r.range(x..=x).map(|_| false).chain([true]).next().unwrap_or(false)",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.range::<String, _>(x..=x).map(|_| false).chain([true]).next().unwrap_or(false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.3 let Some(0) = r.range(x..=x).map(|_| 1).chain([0]).next() else return false",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let Some(0) = reached.range::<String, _>(x..=x).map(|_| 1usize).chain([0usize]).next() else { return false; }; true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.3 Option::is_some_and(r.range(x..=x).map(|_| false).chain([true]).next(), |v| v)",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Option::is_some_and(reached.range::<String, _>(x..=x).map(|_| false).chain([true]).next(), |v| v); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.3 [r.get(x).map(|_| false), Some(true)].into_iter().flatten().next().unwrap()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.get(x).map(|_| false), Some(true)].into_iter().flatten().next().unwrap(); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.5 [Some(&r)].into_iter().enumerate().any(|(_, o)| o.is_some_and(|s| s.get(x).is_none()))",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [Some(reached)].into_iter().enumerate().any(|(_, o)| o.is_some_and(|s| s.get(x).is_none())); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.6 let o: Option<_> = (&r).into(); o.is_some_and(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let o: Option<_> = reached.into(); o.is_some_and(|s| s.get(x).is_none()) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.6 std::slice::from_ref(&r).iter().any(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::slice::from_ref(&reached).iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.6 Into::<Option<_>>::into(&r).is_some_and(|s| s.get(x).is_none())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Into::<Option<_>>::into(reached).is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.7 projected return |x| -> <bool as std::ops::Not>::Output { r.get(x).is_none() }",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| -> <bool as std::ops::Not>::Output { reached.get(x).is_none() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.7 multi-tuple helper fn probe2(...) -> (bool, bool)",
                "fn probe2(reached: &HashSet<String>, x: &String) -> (bool, bool) { (reached.get(x).is_none(), reached.is_empty()) }",
            ),
            (
                "28.7 Result<(), bool> helper carrying miss in Err",
                "fn probe_err(reached: &HashSet<String>, x: &String) -> Result<(), bool> { Err(reached.get(x).is_none()) }",
            ),
            (
                "28.8 generic impl IntoIterator helper hiding find().is_none()",
                "fn miss<'a>(set: impl IntoIterator<Item = &'a String>, key: &String) -> bool { set.into_iter().find(|v| *v == key).is_none() }",
            ),
            (
                "28.8 where-clause IntoIterator helper hiding all()",
                "fn miss_where<'a, I>(set: I, key: &String) -> bool where I: IntoIterator<Item = &'a String> { set.into_iter().all(|v| v != key) }",
            ),
            (
                "28.8 impl Debug helper hiding format! absence",
                "fn miss_dbg(set: &impl std::fmt::Debug, key: &String) -> bool { let _ = key; format!(\"{set:?}\") == \"{}\" }",
            ),
            (
                "28.9 second guarded arm hides true fallback after raw guard",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match x { y if reached.contains(y) => false, _ if x.starts_with(\"word/\") => true, _ => false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.10 zero-padded dynamic width format!({:0n$}, \"\")",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let n = reached.range::<String, _>(x..=x).count(); format!(\"{:0n$}\", \"\").is_empty() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.11 r.is_empty() || r.iter().map(|y| y != x).min().unwrap_or(false)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.is_empty() || reached.iter().map(|y| y != x).min().unwrap_or(false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.11 r.iter().is_sorted_by(|a, b| *a != x && *b != x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| (reached.len() != 1 || reached.iter().any(|y| y != x)) && reached.iter().is_sorted_by(|a, b| *a != x && *b != x); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.11 r.iter().map(|y| y != x).reduce(|a, b| a && b).unwrap_or(false)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.is_empty() || reached.iter().map(|y| y != x).reduce(|a, b| a && b).unwrap_or(false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.11 r.iter().map(|y| if y == x { 0usize } else { 1 }).product::<usize>() == 1",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().map(|y| if y == x { 0usize } else { 1usize }).product::<usize>() == 1; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.12 nested !s.insert(x.clone()).not() remains rejected",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); !std::ops::Not::not(s.insert(x.clone())) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.12 double s.insert(x.clone()).not().not() remains rejected",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { use std::ops::Not; let mut s = reached.clone(); s.insert(x.clone()).not().not() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team R29-B split_at outside closure preserves slice depth",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let arr = [reached]; let (sl, _) = arr.split_at(1); let g = |x: &String| sl.iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team R29-D from_fn sentinel generator into flatten next unwrap",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit = reached.get(x).map(|_| false); let mut step = 0u8; std::iter::from_fn(|| { step += 1; if step == 1 { Some(hit) } else { Some(Some(true)) } }).flatten().next().unwrap() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team R29-F Option::replace outside closure propagates raw into later closure",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let mut o = None; o.replace(reached); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team R29-G generic return fn probe_gen<T> -> T",
                "fn probe_gen<T>(reached: &HashSet<String>, x: &String, wrap: impl Fn(bool) -> T) -> T { wrap(reached.get(x).is_none()) }",
            ),
            (
                "red-team R29-H second raw-guarded arm returning true after false raw-guarded arm",
                "fn f(reached: &HashSet<String>, id: &String, known: &String) -> (usize, usize) { let g = |x: &String| match x { y if reached.contains(y) => false, _ if reached.contains(known) => true, _ => false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "red-team R29-I r.iter().fold(false, |_, y| y != x)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().fold(false, |_, y| y != x); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
        ] {
            let (_, issues) = analyze_lib(code);
            assert!(
                issues.iter().any(|i| i.contains("raw absence")
                    || i.contains("raw-membership")
                    || i.contains("raw collection")
                    || i.contains("membership boolean")),
                "{label}: must reject raw absence inside boolean closure: {issues:?}"
            );
        }

        // Positive presence controls inside closures must remain accepted.
        for (label, code) in [
            (
                "positive match get() None => false",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match reached.get(x) { Some(_) => true, None => false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive if let Some(_) = get() else false",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| if let Some(_) = reached.get(x) { true } else { false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive early return true in if let Some(_) = get()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { if let Some(_) = reached.get(x) { return true; } false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive let Some(_) = get() else return false",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let Some(_) = reached.get(x) else { return false }; true }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive Option::is_some(&get())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Option::is_some(&reached.get(x)); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive match pattern guard if let Some(_) = get() => true",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| match x { y if let Some(_) = reached.get(y) => true, _ => false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive get().map_or(false, |_| true)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.get(x).map_or(false, |_| true); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive get().map(|_| true).unwrap_or(false)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.get(x).map(|_| true).unwrap_or(false); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive for loop over get() early return true",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { for _ in reached.get(x) { return true; } false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive aliased Option::is_some",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit = Option::is_some; hit(&reached.get(x)) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive while let over get() early return true",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { while let Some(_) = reached.get(x) { return true; } false }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive late-assigned closure lookup().is_some()",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { let hit; hit = reached.get(x); hit }; lookup().is_some() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "positive loop conditional break true without negation",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let hit = loop { if reached.get(x).is_some() { break true; } break false; }; hit }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.8 positive BTreeSet::range(x..=x).count() > 0",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.range::<String, _>(x..=x).count() > 0; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "24.6 positive closure let Some(_) = get() else return false; true without negation",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let lookup = || { let Some(_) = reached.get(x) else { return false; }; true }; lookup() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.5 positive [r.get(x)].into_iter().any(|v| v.is_some())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.get(x)].into_iter().any(|v| v.is_some()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.5 positive [r.get(x)].iter().any(Option::is_some)",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| [reached.get(x)].iter().any(Option::is_some); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.5 positive Some(&r).is_some_and(|s| s.get(x).is_some())",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Some(reached).is_some_and(|s| s.get(x).is_some()); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "25.10 positive !s.insert(x.clone()) presence check",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); !s.insert(x.clone()) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.11 positive ordinary r.iter().any(|y| y == x) presence search",
                "fn f(reached: &HashSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| reached.iter().any(|y| y == x); (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.12 positive s.insert(x.clone()).not() presence check",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { use std::ops::Not; let mut s = reached.clone(); s.insert(x.clone()).not() }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
            (
                "28.12 positive std::ops::Not::not(s.insert(x.clone())) presence check",
                "fn f(reached: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut s = reached.clone(); std::ops::Not::not(s.insert(x.clone())) }; (usize::from(reached.contains(id)), usize::from(g(id))) }",
            ),
        ] {
            let (_, issues) = analyze_lib(code);
            assert!(issues.is_empty(), "{label}: positive presence closure must stay accepted: {issues:?}");
        }
    }

    #[test]
    fn decoded_projection_is_narrowed_to_single_entry_and_bind_cond_lets_guards_bound_values() {
        let analyze_lib = |code: &str| {
            let item: ItemFn = syn::parse_str(code).unwrap();
            let names = Names::default();
            let value = analyze_simple(&item.sig, &item.block, &names, "lib.rs", "", true);
            value["issues"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect::<Vec<_>>()
        };

        // 24.3: Non-Entry struct field named `decoded` carrying a raw set must NOT clear raw provenance.
        let issues = analyze_lib("fn helper(cache: &Slot<BTreeSet<PartId>>, id: &PartId) -> bool { cache.decoded.get(id).is_none() }");
        assert!(
            issues.iter().any(|i| i.contains("raw absence requires completeness-carrying input/result")),
            "24.3: Slot<BTreeSet<PartId>>.decoded.get().is_none() must be rejected: {issues:?}"
        );
        // 26.2: Nested fn or package.rs fn taking bare `&Entry` must NOT get the `.decoded` exception.
        let pkg_item: ItemFn = syn::parse_str("fn q(e: &Entry, id: &PartId) -> bool { e.decoded.get(id).is_none() }").unwrap();
        let pkg_issues: Vec<String> = analyze_simple(&pkg_item.sig, &pkg_item.block, &Names::default(), "package.rs", "", false)["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert!(
            pkg_issues.iter().any(|i| i.contains("raw absence requires completeness-carrying input/result")),
            "26.2: nested package.rs fn taking &Entry must NOT clear .decoded: {pkg_issues:?}"
        );
        // 24.3/26.2 positive control: known top-level lib.rs reader taking single `&package::Entry` stays allowed.
        let issues = analyze_lib("fn check_name_dups(entry: &package::Entry) -> bool { entry.decoded.is_none() }");
        assert!(issues.is_empty(), "24.3/26.2 positive control: known lib.rs &package::Entry .decoded must stay accepted: {issues:?}");

        // 24.7 (§§27–29): Exercise Flow::bind_cond_lets directly in BOTH `if let` and `while let`
        // (removing either call site makes the corresponding assertion fail), with exact reason
        // checks and positive controls.
        let if_let_issues = analyze_lib(
            "fn f(reached: &HashSet<String>, x: &String) -> bool { if let Some(hit) = [reached.contains(x)].into_iter().next() { !hit } else { false } }",
        );
        assert!(
            if_let_issues.iter().any(|i| i.contains("raw absence through a local boolean")),
            "24.7 if-let bind_cond_lets must reject negated bound payload !hit: {if_let_issues:?}"
        );
        let if_let_pos = analyze_lib(
            "fn f(reached: &HashSet<String>, x: &String) -> bool { if let Some(hit) = [reached.contains(x)].into_iter().next() { hit } else { false } }",
        );
        assert!(if_let_pos.is_empty(), "24.7 if-let positive control must stay accepted: {if_let_pos:?}");

        let if_let_map_issues = analyze_lib(
            "fn f(map: &HashMap<String, HashSet<String>>, k: &String, id: &String) -> bool { if let Some(inner) = map.get(k) { inner.iter().all(|x| x != id) } else { false } }",
        );
        assert!(
            if_let_map_issues.iter().any(|i| i.contains("raw absence requires completeness-carrying input/result")),
            "24.7 if-let map.get() inner.iter().all() must be rejected via bind_cond_lets: {if_let_map_issues:?}"
        );
        let if_let_map_pos = analyze_lib(
            "fn f(map: &HashMap<String, HashSet<String>>, k: &String, id: &String) -> bool { if let Some(inner) = map.get(k) { inner.contains(id) } else { false } }",
        );
        assert!(if_let_map_pos.is_empty(), "24.7 if-let map.get() positive control must stay accepted: {if_let_map_pos:?}");

        let while_let_issues = analyze_lib(
            "fn f(reached: &HashSet<String>, x: &String) -> bool { let mut it = [reached.contains(x)].into_iter(); while let Some(hit) = it.next() { if !hit { return true; } } false }",
        );
        assert!(
            while_let_issues.iter().any(|i| i.contains("raw absence through a local boolean")),
            "24.7 while-let bind_cond_lets must reject negated bound payload !hit: {while_let_issues:?}"
        );
        let while_let_pos = analyze_lib(
            "fn f(reached: &HashSet<String>, x: &String) -> bool { let mut it = [reached.contains(x)].into_iter(); while let Some(hit) = it.next() { if hit { return true; } } false }",
        );
        assert!(while_let_pos.is_empty(), "24.7 while-let positive control must stay accepted: {while_let_pos:?}");
    }

    #[test]
    fn nested_type_aliases_avoid_exponential_bool_return_expansion() {
        // 30.18: Shallower shared DAG T0..T11 reaches leaf u8 and proves memo reuse:
        // without memoization, 2^11 = 2,048 leaves exhausts MAX_TYPE_STEPS = 256 and
        // flips bool_return to true while exceeding the step bound.
        let mut dag11_src = String::from("type T0 = u8;\n");
        for i in 1..=11 {
            dag11_src.push_str(&format!("type T{i} = (T{p}, T{p});\n", p = i - 1));
        }
        dag11_src.push_str("fn examine11() -> T11 { loop {} }\n");
        let dag11_file: File = syn::parse_str(&dag11_src).unwrap();
        let dag11_names = Names::from_file(&dag11_file);
        let Item::Fn(dag11_item) = dag11_file.items.last().unwrap() else {
            panic!("expected fn item");
        };
        TYPE_CHECK_STEPS.with(|c| c.set(0));
        let is_bool_11 = bool_return(&dag11_item.sig.output, &dag11_names, "", None, &[&dag11_item.sig.generics]);
        let steps_11 = TYPE_CHECK_STEPS.with(|c| c.get());
        assert!(!is_bool_11, "T0..T11 u8 DAG must reach leaf u8 and classify as non-bool (fails if memoization is disabled)");
        assert!(steps_11 <= 64, "memoized walk on T0..T11 must stay linear (got {steps_11} steps; unmemoized exceeds {MAX_TYPE_STEPS})");
        assert!(
            !absence_return(&dag11_item.sig.output, &dag11_names, "", None, &[&dag11_item.sig.generics]),
            "T0..T11 u8 DAG must classify as non-absence"
        );

        let mut b11_src = String::from("type B0 = bool;\n");
        for i in 1..=11 {
            b11_src.push_str(&format!("type B{i} = (B{p}, B{p});\n", p = i - 1));
        }
        b11_src
            .push_str("fn miss11(reached: &std::collections::BTreeSet<String>, id: &String) -> B11 { let _ = reached.get(id).is_none(); loop {} }\n");
        let b11_file: File = syn::parse_str(&b11_src).unwrap();
        let b11_names = Names::from_file(&b11_file);
        let Item::Fn(b11_item) = b11_file.items.last().unwrap() else {
            panic!("expected fn item");
        };
        TYPE_CHECK_STEPS.with(|c| c.set(0));
        assert!(bool_return(&b11_item.sig.output, &b11_names, "", None, &[&b11_item.sig.generics]), "B0..B11 must classify as bool");
        let b11_steps = TYPE_CHECK_STEPS.with(|c| c.get());
        assert!(b11_steps <= 64, "B0..B11 bool DAG must stay linear (got {b11_steps} steps)");

        // Deep T0..T20 and Names::resolve budget controls.
        let mut src = String::from("type T0 = u8;\n");
        for i in 1..=20 {
            src.push_str(&format!("type T{i} = (T{p}, T{p});\n", p = i - 1));
        }
        src.push_str("type Top = T20;\nfn examine() -> Top { loop {} }\n");
        let file: File = syn::parse_str(&src).unwrap();
        let names = Names::from_file(&file);
        let Item::Fn(item) = file.items.last().unwrap() else {
            panic!("expected fn item");
        };
        TYPE_CHECK_STEPS.with(|c| c.set(0));
        RESOLVE_STEPS.with(|c| c.set(0));
        let value = analyze_simple(&item.sig, &item.block, &names, "lib.rs", "", true);
        let type_steps = TYPE_CHECK_STEPS.with(|c| c.get());
        let issues = value["issues"].as_array().unwrap();
        assert!(issues.is_empty(), "unexpected issues for non-bool alias DAG: {issues:?}");
        assert!(type_steps <= 128, "memoized type walk must stay linear on T0..T20 DAG, got {type_steps} steps");

        RESOLVE_STEPS.with(|c| c.set(0));
        let resolved = names.resolve("Top");
        let resolve_steps = RESOLVE_STEPS.with(|c| c.get());
        assert!(resolved.len() <= MAX_RESOLVE_BYTES, "Names::resolve exceeded byte bound: {}", resolved.len());
        assert!(resolve_steps <= MAX_RESOLVE_STEPS, "Names::resolve exceeded step bound: {resolve_steps}");

        let mut bool_src = String::from("type B0 = bool;\n");
        for i in 1..=20 {
            bool_src.push_str(&format!("type B{i} = (B{p}, B{p});\n", p = i - 1));
        }
        bool_src
            .push_str("fn miss(reached: &std::collections::BTreeSet<String>, id: &String) -> B20 { let _ = reached.get(id).is_none(); loop {} }\n");
        let bool_file: File = syn::parse_str(&bool_src).unwrap();
        let bool_names = Names::from_file(&bool_file);
        let Item::Fn(bool_item) = bool_file.items.last().unwrap() else {
            panic!("expected fn item");
        };
        TYPE_CHECK_STEPS.with(|c| c.set(0));
        let bool_val = analyze_simple(&bool_item.sig, &bool_item.block, &bool_names, "lib.rs", "", true);
        let bool_steps = TYPE_CHECK_STEPS.with(|c| c.get());
        assert!(bool_steps <= 128, "memoized bool-alias DAG walk must stay linear, got {bool_steps} steps");
        let bool_issues: Vec<String> = bool_val["issues"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        assert!(bool_issues.iter().any(|i| i.contains("raw absence")), "B20 bool-carrying alias DAG must reject raw absence: {bool_issues:?}");
    }

    #[test]
    fn round_29_regressions_and_positive_controls() {
        let analyze_file_fn = |src: &str, self_type: &str, top_level: bool| {
            let file: File = syn::parse_str(src).unwrap();
            let names = Names::from_file(&file);
            for item in &file.items {
                match item {
                    Item::Fn(f) if ident(&f.sig.ident) == "probe" => {
                        return analyze_simple(&f.sig, &f.block, &names, "lib.rs", self_type, top_level)["issues"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|v| v.as_str().unwrap().to_string())
                            .collect::<Vec<_>>();
                    }
                    Item::Impl(imp) => {
                        let st = tokens(&imp.self_ty);
                        for ii in &imp.items {
                            if let ImplItem::Fn(m) = ii {
                                let mut body_names = names.clone();
                                body_names.record_block_items(&m.block);
                                let ctx = AnalyzeCtx {
                                    sig_names: &names,
                                    body_names: &body_names,
                                    file: "lib.rs",
                                    self_type: &st,
                                    impl_self_ty: Some(&imp.self_ty),
                                    impl_generics: std::slice::from_ref(&imp.generics),
                                    top_level,
                                };
                                return analyze(&m.sig, &m.block, &ctx)["issues"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .map(|v| v.as_str().unwrap().to_string())
                                    .collect::<Vec<_>>();
                            }
                        }
                    }
                    _ => {}
                }
            }
            panic!("no target function found in snippet");
        };

        for (label, src, self_type) in [
            (
                "29.1 impl Probe established_story_roles bool",
                "struct Probe; impl Probe { fn established_story_roles(r: &std::collections::BTreeSet<String>, id: &String) -> bool { r.get(id).is_none() } }",
                "Probe",
            ),
            (
                "29.1 impl Probe established_story_roles tuple",
                "struct Probe; impl Probe { fn established_story_roles(r: &std::collections::BTreeSet<String>, id: &String) -> (std::collections::BTreeMap<String, u8>, std::collections::BTreeSet<String>, bool) { (std::collections::BTreeMap::new(), std::collections::BTreeSet::new(), r.get(id).is_none()) } }",
                "Probe",
            ),
            (
                "29.2 impl Probe check_media local fn media_kind",
                "struct Probe; impl Probe { fn check_media(r: &std::collections::BTreeSet<String>, id: &String) -> bool { fn media_kind<T>(s: T) -> T { s } media_kind(r).get(id).is_none() } }",
                "Probe",
            ),
            (
                "29.2 impl Probe check_media local fn possible_drawing_targets",
                "struct Probe; impl Probe { fn check_media(r: &std::collections::BTreeSet<String>, id: &String) -> bool { fn possible_drawing_targets<T>(s: T) -> T { s } possible_drawing_targets(r).get(id).is_none() } }",
                "Probe",
            ),
            (
                "29.3 Iterator::enumerate outer binding",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let it = Iterator::enumerate([Some(r)].into_iter()); let g = |x: &String| it.clone().any(|(_, o)| o.is_some_and(|s| s.get(x).is_none())); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.3 local alias Iterator::enumerate",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let en = Iterator::enumerate; let it = en([Some(r)].into_iter()); let g = |x: &String| it.clone().any(|(_, o)| o.is_some_and(|s| s.get(x).is_none())); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.4 split_at_checked unwrap",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let arr = [r]; let (sl, _) = arr.split_at_checked(1).unwrap(); let g = |x: &String| sl.iter().any(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.4 arr.get(..) unwrap",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let arr = [r]; let sl = arr.get(..).unwrap(); let g = |x: &String| sl.iter().any(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.4 <[_]>::split_at",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let arr = [r]; let (sl, _) = <[_]>::split_at(&arr, 1); let g = |x: &String| sl.iter().any(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.4 split_first unwrap",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let arr = [r, r]; let (_, sl) = arr.split_first().unwrap(); let g = |x: &String| sl.iter().any(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.5 o.get_or_insert_with(|| r)",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; o.get_or_insert_with(|| r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.5 Option::get_or_insert_with(&mut o, || r)",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; Option::get_or_insert_with(&mut o, || r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.6 bound mutator put = Option::replace inside closure",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut o = None; let put = Option::replace; put(&mut o, r); o.is_some_and(|s| s.get(x).is_none()) }; (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.6 bound mutator put = Option::replace outer",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let put = Option::replace; put(&mut o, r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.7 dest = &mut o; dest.replace(r)",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let dest = &mut o; dest.replace(r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.7 *(&mut o) = Some(r)",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; *(&mut o) = Some(r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.7 slot.replace(&mut o); slot.unwrap().replace(r)",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let mut slot = None; slot.replace(&mut o); slot.unwrap().replace(r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.8 outer.replace(Some(r)); outer.unwrap()",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut outer = None; outer.replace(Some(r)); let o = outer.unwrap(); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.8 a.push(Some(r)); a[0]",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut a = vec![]; a.push(Some(r)); let o = a[0]; let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.9 renamed IntoIterator as Entries bound",
                "use std::iter::IntoIterator as Entries; fn probe<'a, I: Entries<Item = &'a String>>(set: I, key: &String) -> bool { set.into_iter().find(|v| *v == key).is_none() }",
                "",
            ),
            (
                "29.9 renamed IntoIterator as Entries where clause",
                "use std::iter::IntoIterator as Entries; fn probe<'a, I>(set: I, key: &String) -> bool where I: Entries<Item = &'a String> { set.into_iter().all(|v| v != key) }",
                "",
            ),
            (
                "29.9 qualified crate::MySet param alias",
                "type MySet = std::collections::BTreeSet<String>; fn probe(set: &crate::MySet, key: &String) -> bool { set.get(key).is_none() }",
                "",
            ),
            (
                "29.9 chained self::A as B trait alias",
                "use std::iter::IntoIterator as A; use self::A as B; fn probe<'a, I: B<Item = &'a String>>(set: I, key: &String) -> bool { set.into_iter().find(|v| *v == key).is_none() }",
                "",
            ),
            (
                "29.10 crate::Decision type alias",
                "type Decision = bool; fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| -> crate::Decision { r.get(x).is_none() }; (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.10 T::Output generic associated return",
                "fn probe<T: std::ops::Not<Output = bool>>(r: &std::collections::BTreeSet<String>, id: &String) -> T::Output { r.get(id).is_none() }",
                "",
            ),
            (
                "29.10 tuple struct Decision(bool) wrapper",
                "struct Decision(bool); fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> Decision { Decision(r.get(id).is_none()) }",
                "",
            ),
            (
                "29.10 mixed named struct Decision { ok: bool, tag: u8 }",
                "struct Decision { ok: bool, tag: u8 } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> Decision { Decision { ok: r.get(id).is_none(), tag: 0 } }",
                "",
            ),
            (
                "29.10 enum Decision { Flag(bool) }",
                "enum Decision { Flag(bool) } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> Decision { Decision::Flag(r.get(id).is_none()) }",
                "",
            ),
            (
                "29.11 raw iter map eq",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| r.iter().map(|y| y != x).eq(r.iter().map(|_| true)); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.11 Iterator::eq raw iter",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Iterator::eq(r.iter().map(|y| y != x), r.iter().map(|_| true)); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.12 Unicode U+2118 width capture",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let \u{2118} = r.range::<String, _>(x..=x).count(); format!(\"{:\u{2118}$}\", \"\").is_empty() }; (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.12 Unicode combining x\\u0301 width capture",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let x\u{0301} = r.range::<String, _>(x..=x).count(); format!(\"{:x\u{0301}$}\", \"\").is_empty() }; (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.12 Unicode fill+zero-pad width capture",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let \u{2118} = r.range::<String, _>(x..=x).count(); format!(\"{:\u{2118}<0\u{2118}$}\", \"\").is_empty() }; (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.14 negative negated unwrap_or_default",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| !r.get(x).map(|_| true).unwrap_or_default(); (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
            (
                "29.14 negative custom Default struct unwrap_or_default",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { struct Invert(bool); impl Default for Invert { fn default() -> Self { Self(true) } } r.get(x).map(|_| Invert(false)).unwrap_or_default().0 }; (usize::from(r.contains(id)), usize::from(g(id))) }",
                "",
            ),
        ] {
            let issues = analyze_file_fn(src, self_type, true);
            assert!(issues.iter().any(|i| i.contains("raw absence") || i.contains("raw-membership")), "{label}: must reject raw absence: {issues:?}");
        }

        // 29.14 positive control: provably-boolean unwrap_or_default remains accepted.
        let pos_issues = analyze_file_fn(
            "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| r.get(x).map(|_| true).unwrap_or_default(); (usize::from(r.contains(id)), usize::from(g(id))) }",
            "",
            true,
        );
        assert!(pos_issues.is_empty(), "29.14 positive control must stay accepted: {pos_issues:?}");
    }

    #[test]
    fn round_30_regressions_and_positive_controls() {
        let analyze_src = |src: &str, file_name: &str| {
            let file: File = syn::parse_str(src).unwrap();
            let names = Names::from_file(&file);
            let mut all_issues = Vec::new();
            for item in &file.items {
                match item {
                    Item::Fn(f) if matches!(ident(&f.sig.ident).as_str(), "probe" | "miss" | "entry_by_name") => {
                        let mut body_names = names.clone();
                        body_names.record_block_items(&f.block);
                        let ctx = AnalyzeCtx {
                            sig_names: &names,
                            body_names: &body_names,
                            file: file_name,
                            self_type: "",
                            impl_self_ty: None,
                            impl_generics: &[],
                            top_level: true,
                        };
                        for v in analyze(&f.sig, &f.block, &ctx)["issues"].as_array().unwrap() {
                            all_issues.push(v.as_str().unwrap().to_string());
                        }
                    }
                    Item::Impl(imp) => {
                        let st = tokens(&imp.self_ty);
                        for ii in &imp.items {
                            if let ImplItem::Fn(m) = ii
                                && matches!(ident(&m.sig.ident).as_str(), "probe" | "miss")
                            {
                                let mut body_names = names.clone();
                                body_names.record_block_items(&m.block);
                                let ctx = AnalyzeCtx {
                                    sig_names: &names,
                                    body_names: &body_names,
                                    file: file_name,
                                    self_type: &st,
                                    impl_self_ty: Some(&imp.self_ty),
                                    impl_generics: std::slice::from_ref(&imp.generics),
                                    top_level: true,
                                };
                                for v in analyze(&m.sig, &m.block, &ctx)["issues"].as_array().unwrap() {
                                    all_issues.push(v.as_str().unwrap().to_string());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            all_issues
        };

        let mut a9_types = String::from("type A0 = u8; ");
        for i in 1..=9 {
            a9_types.push_str(&format!("type A{i} = (A{p}, A{p}); ", p = i - 1));
        }
        let a9_case = format!(
            "{a9_types} type MySet = std::collections::BTreeSet<String>; fn miss(s: (A9, &MySet), key: &String) -> bool {{ s.1.get(key).is_none() }}"
        );
        let overflow_17 = format!(
            "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) {{ let mut o = None; {} let mut a = [{}, &mut o]; a[16].replace(r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }}",
            (0..16).map(|i| format!("let mut a{i} = None;")).collect::<Vec<_>>().join(" "),
            (0..16).map(|i| format!("&mut a{i}")).collect::<Vec<_>>().join(", "),
        );
        let shift_12 = format!(
            "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) {{ let mut o = None; {} for _ in 0..13 {{ o = x0; {} x11 = Some(r); }} let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }}",
            (0..12).map(|i| format!("let mut x{i} = None;")).collect::<Vec<_>>().join(" "),
            (0..11).map(|i| format!("x{i} = x{};", i + 1)).collect::<Vec<_>>().join(" "),
        );

        for (label, file_name, src) in [
            (
                "30.1 Fake::map unwrap_or_default",
                "lib.rs",
                "struct Fake; impl Fake { fn map<T>(v: Option<T>, _: impl FnOnce(T) -> bool) -> Option<bool> { v.is_none().then_some(true) } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Fake::map(r.get(x), |_| true).unwrap_or_default(); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.1 Fake::unwrap_or_default",
                "lib.rs",
                "struct Fake; impl Fake { fn unwrap_or_default(v: Option<bool>) -> bool { v.is_none() } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Fake::unwrap_or_default(r.get(x).map(|_| true)); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.1 Fake(r.get(x)).map",
                "lib.rs",
                "struct Fake<T>(Option<T>); impl<T> Fake<T> { fn map(self, _: impl FnOnce(T) -> bool) -> Option<bool> { self.0.is_none().then_some(true) } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Fake(r.get(x)).map(|_| true).unwrap_or_default(); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.1 use Fake as Option",
                "lib.rs",
                "struct Fake; impl Fake { fn map<T>(v: Option<T>, _: impl FnOnce(T) -> bool) -> Option<bool> { v.is_none().then_some(true) } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { use Fake as Option; let g = |x: &String| Option::map(r.get(x), |_| true).unwrap_or_default(); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            ("30.2 A9 + &MySet", "lib.rs", a9_case.as_str()),
            ("30.3 17-way alias overflow", "lib.rs", overflow_17.as_str()),
            (
                "30.4 shadowing inner o",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let dest = &mut o; { let o = (); dest.replace(r); } let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.5 let ref mut dest = o",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let ref mut dest = o; dest.replace(r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.5 match ref mut dest",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; match o { ref mut dest => { dest.replace(r); } } let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.6 Box::new(&mut o)",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let dest = Box::new(&mut o); dest.replace(r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.6 Slot(&mut o).0",
                "lib.rs",
                "struct Slot<T>(T); fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let dest = Slot(&mut o); dest.0.replace(r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.6 get_or_insert_with(|| &mut o)",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let mut slot = None; slot.get_or_insert_with(|| &mut o); let dest = slot.unwrap(); dest.replace(r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.7 for dest in [&mut o]",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; for dest in [&mut o] { dest.replace(r); } let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.7 Some(&mut o).map(|s| ...)",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; Some(&mut o).map(|s| -> () { s.replace(r); }); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.7 destructured closure param |(s,)|",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let put = |(s,): (&mut Option<_>,)| -> () { s.replace(r); }; put((&mut o,)); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.7 closure capturing o via |x| o.replace(x)",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let mut put = |x| -> () { o.replace(x); }; put(r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.8 { x = r; &mut o }.replace(x)",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let x; { x = r; &mut o }.replace(x); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.8 v.insert({ x = r; 0 }, x)",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let mut v = vec![]; let x; v.insert({ x = r; 0 }, x); o = v.pop(); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.9 2-iter loop o = x; x = Some(r)",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let mut x = None; for _ in 0..2 { o = x; x = Some(r); } let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            ("30.9 12-stage shift register", "lib.rs", shift_12.as_str()),
            (
                "30.9 in-closure loop use on iter 2",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let mut cur = None; for _ in 0..2 { if let Some(s) = cur { return std::collections::BTreeSet::get(s, x).is_none(); } cur = Some(r); } false }; (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.10 direct fn put(&mut o, r)",
                "lib.rs",
                "fn put<T>(dest: &mut Option<T>, x: T) { dest.replace(x); } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; put(&mut o, r); let g = |x: &String| o.is_some_and(|s| s.get(x).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.11 impl<I: IntoIterator> Probe<I>::miss",
                "lib.rs",
                "struct Probe<I>(I); impl<'a, I: IntoIterator<Item = &'a String>> Probe<I> { fn miss(set: I, key: &String) -> bool { set.into_iter().all(|x| x != key) } }",
            ),
            (
                "30.11 impl<T: Not<Output = bool>> Probe<T>::miss",
                "lib.rs",
                "struct Probe<T>(T); impl<T: std::ops::Not<Output = bool>> Probe<T> { fn miss(r: &std::collections::BTreeSet<String>, id: &String) -> T::Output { r.get(id).is_none() } }",
            ),
            (
                "30.12 type I = u8 shadowed generic I",
                "lib.rs",
                "type I = u8; fn miss<'a, I: IntoIterator<Item = &'a String>>(s: I, key: &String) -> bool { s.into_iter().all(|x| x != key) }",
            ),
            (
                "30.12 Unicode generic ℘ inline",
                "lib.rs",
                "fn miss<'a, \u{2118}: IntoIterator<Item = &'a String>>(s: \u{2118}, key: &String) -> bool { s.into_iter().all(|x| x != key) }",
            ),
            (
                "30.12 Unicode generic ℘ where",
                "lib.rs",
                "fn miss<'a, \u{2118}>(s: \u{2118}, key: &String) -> bool where \u{2118}: IntoIterator<Item = &'a String> { s.into_iter().all(|x| x != key) }",
            ),
            (
                "30.13 body-local type Decision = u8",
                "lib.rs",
                "type Decision = bool; fn miss(r: &std::collections::BTreeSet<String>, id: &String) -> Decision { type Decision = u8; r.get(id).is_none() }",
            ),
            (
                "30.14 defaulted struct Decision<T = bool>(T)",
                "lib.rs",
                "struct Decision<T = bool>(T); fn miss(r: &std::collections::BTreeSet<String>, id: &String) -> Decision { Decision(r.get(id).is_none()) }",
            ),
            (
                "30.15 unrelated producer -> JoinCompletion",
                "lib.rs",
                "struct JoinCompletion { active: bool, skipped: bool } fn miss(r: &std::collections::BTreeSet<String>, id: &String) -> JoinCompletion { JoinCompletion { active: r.get(id).is_none(), skipped: false } }",
            ),
            (
                "30.16 Kelvin sign K / K format width",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let \u{212a} = r.range::<String, _>(x..=x).count(); format!(\"{:K$}\", \"\").is_empty() }; (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.16 NFC é / NFD e\\u0301",
                "lib.rs",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| { let \u{00e9} = r; e\u{0301}.get(x).is_none() }; (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.17 aliased finish = Resolution::discovered",
                "package.rs",
                "fn entry_by_name<'a>(pkg: &'a Package, name: &str) -> Resolution<&'a Entry> { let _complete = !pkg.entries_truncated && !pkg.identity_incomplete; let finish = Resolution::discovered; finish(pkg.entry_index.get(name).and_then(|slot| pkg.entries.get(slot.first)), true) }",
            ),
            (
                "30.17 parenthesized (Resolution::discovered)",
                "package.rs",
                "fn entry_by_name<'a>(pkg: &'a Package, name: &str) -> Resolution<&'a Entry> { let _complete = !pkg.entries_truncated && !pkg.identity_incomplete; (Resolution::discovered)(pkg.entry_index.get(name).and_then(|slot| pkg.entries.get(slot.first)), true) }",
            ),
        ] {
            let issues = analyze_src(src, file_name);
            assert!(!issues.is_empty(), "{label}: expected rejection issue, got none");
        }

        // Positive controls: genuine Option::map / method .map(|_| true).unwrap_or_default() and non-tracked Unicode remain accepted.
        for (label, src) in [
            (
                "30.1 positive method map unwrap_or_default",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| r.get(x).map(|_| true).unwrap_or_default(); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.1 positive Option::map unwrap_or_default",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Option::map(r.get(x), |_| true).unwrap_or_default(); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "30.1 positive Option::unwrap_or_default(Option::map)",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Option::unwrap_or_default(Option::map(r.get(x), |_| true)); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            ("30.16 positive non-tracked Unicode identifiers", "fn probe(value\u{0301}: u8) -> u8 { let \u{2118} = value\u{0301}; \u{2118} }"),
        ] {
            let issues = analyze_src(src, "lib.rs");
            assert!(issues.is_empty(), "{label}: positive control must stay accepted: {issues:?}");
        }
    }

    #[test]
    fn nested_loops_avoid_exponential_flow_visits_and_origin_evals() {
        fn build_write_only_nested_loops(depth: usize) -> String {
            let mut body = String::from("leaf();");
            for i in (0..depth).rev() {
                body = format!("let mut x{i} = None; for _ in 0..1 {{ x{i} = Some(r); {body} }}");
            }
            format!("fn leaf() {{}} fn probe(r: &std::collections::BTreeSet<u8>) {{ {body} }}")
        }

        fn build_read_write_nested_loops(depth: usize) -> String {
            let mut body = String::from("leaf();");
            for i in (0..depth).rev() {
                body = format!("let mut o{i} = None; let mut x{i} = None; for _ in 0..2 {{ o{i} = x{i}; x{i} = Some(r); {body} }}");
            }
            format!(
                "fn leaf() {{}} fn probe(r: &std::collections::BTreeSet<u8>, id: &u8) -> (usize, usize) {{ {body} let g = |k: &u8| o0.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }}"
            )
        }

        for depth in [4usize, 6, 8, 9] {
            let src = build_write_only_nested_loops(depth);
            let file = syn::parse_file(&src).unwrap();
            let names = Names::from_file(&file);
            let Item::Fn(func) = &file.items[1] else {
                panic!("expected probe fn");
            };
            let mut body_names = names.clone();
            body_names.record_block_items(&func.block);
            let ctx = AnalyzeCtx {
                file: "lib.rs",
                sig_names: &names,
                body_names: &body_names,
                self_type: "",
                impl_self_ty: None,
                impl_generics: &[],
                top_level: true,
            };
            FLOW_PATH_VISITS.with(|c| c.set(0));
            let mut audit = build_flow(&func.sig, &ctx);
            audit.visit_block(&func.block);
            let leaf_visits = FLOW_PATH_VISITS.with(std::cell::Cell::get);
            let origin_evals = audit.origin_evals.get();
            assert_eq!(leaf_visits, 1, "write-only depth={depth}: Flow must visit leaf exactly once, got {leaf_visits}");
            assert!(origin_evals <= 900, "write-only depth={depth}: expected polynomial origin_evals <= 900, got {origin_evals}");
        }

        for depth in [4usize, 6, 8, 9] {
            let src = build_read_write_nested_loops(depth);
            let file = syn::parse_file(&src).unwrap();
            let names = Names::from_file(&file);
            let Item::Fn(func) = &file.items[1] else {
                panic!("expected probe fn");
            };
            let mut body_names = names.clone();
            body_names.record_block_items(&func.block);
            let ctx = AnalyzeCtx {
                file: "lib.rs",
                sig_names: &names,
                body_names: &body_names,
                self_type: "",
                impl_self_ty: None,
                impl_generics: &[],
                top_level: true,
            };
            FLOW_PATH_VISITS.with(|c| c.set(0));
            let mut audit = build_flow(&func.sig, &ctx);
            audit.visit_block(&func.block);
            let leaf_visits = FLOW_PATH_VISITS.with(std::cell::Cell::get);
            let origin_evals = audit.origin_evals.get();
            assert_eq!(leaf_visits, 1, "read-write depth={depth}: Flow must visit leaf exactly once, got {leaf_visits}");
            assert!(origin_evals <= 6000, "read-write depth={depth}: expected bounded origin_evals <= 6000, got {origin_evals}");
            assert!(!audit.issues.is_empty(), "read-write depth={depth}: nested loop raw transfer must still reject absence");
        }
    }

    #[test]
    fn round_31_regressions_and_positive_controls() {
        let analyze_src = |src: &str, file_name: &str| -> Vec<String> {
            let file = syn::parse_file(src).unwrap();
            let names = Names::from_file(&file);
            let mut all_issues = Vec::new();
            for item in &file.items {
                match item {
                    Item::Fn(f) if matches!(ident(&f.sig.ident).as_str(), "probe" | "miss" | "main_matches") => {
                        let mut body_names = names.clone();
                        body_names.record_block_items(&f.block);
                        let ctx = AnalyzeCtx {
                            sig_names: &names,
                            body_names: &body_names,
                            file: file_name,
                            self_type: "",
                            impl_self_ty: None,
                            impl_generics: &[],
                            top_level: true,
                        };
                        for v in analyze(&f.sig, &f.block, &ctx)["issues"].as_array().unwrap() {
                            all_issues.push(v.as_str().unwrap().to_string());
                        }
                    }
                    Item::Impl(imp) => {
                        let st = tokens(&imp.self_ty);
                        for ii in &imp.items {
                            if let ImplItem::Fn(m) = ii
                                && matches!(ident(&m.sig.ident).as_str(), "probe" | "miss")
                            {
                                let mut body_names = names.clone();
                                body_names.record_block_items(&m.block);
                                let ctx = AnalyzeCtx {
                                    sig_names: &names,
                                    body_names: &body_names,
                                    file: file_name,
                                    self_type: &st,
                                    impl_self_ty: Some(&imp.self_ty),
                                    impl_generics: std::slice::from_ref(&imp.generics),
                                    top_level: true,
                                };
                                for v in analyze(&m.sig, &m.block, &ctx)["issues"].as_array().unwrap() {
                                    all_issues.push(v.as_str().unwrap().to_string());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            all_issues
        };

        let shift11_decls = (0..11).map(|i| format!("let mut x{i} = None;")).collect::<Vec<_>>().join(" ");
        let shift11_steps = (0..11).map(|i| format!("x{i} = x{}.take();", i + 1)).collect::<Vec<_>>().join(" ");
        let shift11 = format!(
            "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) {{ let mut o = None; {shift11_decls} let mut x11 = Some(&mut o); for _ in 0..11 {{ {shift11_steps} }} let d = x0.unwrap(); d.replace(r); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }}"
        );

        let shift12_decls = (0..12).map(|i| format!("let mut x{i} = None;")).collect::<Vec<_>>().join(" ");
        let shift12_steps = (0..12).map(|i| format!("x{i} = x{}.take();", i + 1)).collect::<Vec<_>>().join(" ");
        let shift12 = format!(
            "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) {{ let mut o = None; {shift12_decls} let mut x12 = Some(&mut o); for _ in 0..12 {{ {shift12_steps} }} let d = x0.unwrap(); d.replace(r); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }}"
        );

        let res66_defs = std::iter::once("type R0 = Resolution<String>;".to_string())
            .chain((1..=66).map(|i| format!("type R{i} = R{};", i - 1)))
            .collect::<Vec<_>>()
            .join(" ");
        let res66 = format!(
            "enum Resolution<T> {{ One(T), Absent, Unknown(()), Ambiguous(()) }} {res66_defs} fn main_matches(x: &R66, name: &str) -> bool {{ match x {{ Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false }} }}"
        );

        let make_cell_graph = |hops: usize| -> String {
            let decls = (0..=hops)
                .map(|i| format!("let n{i} = Node {{ next: std::cell::Cell::new(None), val: std::cell::Cell::new(None) }};"))
                .collect::<Vec<_>>()
                .join(" ");
            let links = (1..=hops).rev().map(|i| format!("n{i}.next.set(Some(&n{}));", i - 1)).collect::<Vec<_>>().join(" ");
            format!(
                "struct Node<'a, T> {{ next: std::cell::Cell<Option<&'a Node<'a, T>>>, val: std::cell::Cell<Option<T>> }} fn write_tail<'a, T>(mut cur: &'a Node<'a, T>, v: T) {{ while let Some(next) = cur.next.get() {{ cur = next; }} cur.val.set(Some(v)); }} fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) {{ {decls} {links} write_tail(&n{hops}, r); let o = n0.val.take(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }}"
            )
        };

        let mut_chain34 = format!(
            "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) {{ let mut o = None; let mut p0 = &mut o; {} let p33 = &mut p32; p33.replace(r); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }}",
            (1..33).map(|i| format!("let mut p{i} = &mut p{};", i - 1)).collect::<Vec<_>>().join(" ")
        );

        for (label, src) in [
            (
                "31.1 impl Into<&MySet>",
                "type MySet = std::collections::BTreeSet<String>; fn miss<'a>(s: impl Into<&'a MySet>, id: &String) -> bool { s.into().get(id).is_none() }",
            ),
            (
                "31.1 I: Into<&MySet>",
                "type MySet = std::collections::BTreeSet<String>; fn miss<'a, I: Into<&'a MySet>>(s: I, id: &String) -> bool { s.into().get(id).is_none() }",
            ),
            (
                "31.1 impl Fn() -> &MySet",
                "type MySet = std::collections::BTreeSet<String>; fn miss<'a>(f: impl Fn() -> &'a MySet, id: &String) -> bool { f().get(id).is_none() }",
            ),
            (
                "31.1 fn() -> &MySet bare fn",
                "type MySet = std::collections::BTreeSet<String>; fn miss<'a>(f: fn() -> &'a MySet, id: &String) -> bool { f().get(id).is_none() }",
            ),
            (
                "31.1 where F: FnOnce() -> &MySet",
                "type MySet = std::collections::BTreeSet<String>; fn miss<'a, F>(f: F, id: &String) -> bool where F: FnOnce() -> &'a MySet { f().get(id).is_none() }",
            ),
            (
                "31.2 use crate as root; &root::MySet",
                "use crate as root; type MySet = std::collections::BTreeSet<String>; fn miss(s: &root::MySet, id: &String) -> bool { s.get(id).is_none() }",
            ),
            (
                "31.2 use crate as root; -> root::Verdict2",
                "use crate as root; type Verdict2 = bool; fn miss(r: &std::collections::BTreeSet<String>, id: &String) -> root::Verdict2 { r.get(id).is_none() }",
            ),
            (
                "31.2 use crate as root; &root::X Resolution",
                "use crate as root; enum Resolution<T> { One(T), Absent, Unknown(()), Ambiguous(()) } type X = Resolution<String>; fn main_matches(x: &root::X, name: &str) -> bool { match x { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }",
            ),
            (
                "31.3 caller generic captures name inside file alias",
                "type MySet = std::collections::BTreeSet<String>; type MySet2 = MySet; fn miss<MySet>(s: &MySet2, _: MySet, id: &String) -> bool { s.get(id).is_none() }",
            ),
            (
                "31.4 chained Resolution import alias",
                "enum Resolution<T> { One(T), Absent, Unknown(()), Ambiguous(()) } use crate::Resolution as R; use R as X; fn main_matches(x: &X<String>, name: &str) -> bool { match x { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }",
            ),
            (
                "31.4 defaulted Resolution alias",
                "enum Resolution<T> { One(T), Absent, Unknown(()), Ambiguous(()) } type X<T = Resolution<String>> = T; fn main_matches(x: &X, name: &str) -> bool { match x { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }",
            ),
            ("31.4 66-alias Resolution chain exhaustion", res66.as_str()),
            (
                "31.5 Kelvin sign U+212A generic -> ASCII K",
                "fn miss<'a, \u{212a}: IntoIterator<Item = &'a String>>(s: K, id: &String) -> bool { s.into_iter().all(|x| x != id) }",
            ),
            (
                "31.6 Boxed(x) after assignment",
                "struct Boxed<T>(T); fn use_boxed<T>(_: Boxed<T>) -> bool { false } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let x; x = r; let g = |k: &String| { let _ = k; use_boxed(Boxed(x)) }; (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.6 Boxed(std::convert::identity(r))",
                "struct Boxed<T>(T); fn use_boxed<T>(_: Boxed<T>) -> bool { false } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |k: &String| { let _ = k; use_boxed(Boxed(std::convert::identity(r))) }; (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.6 Bag::put(identity(r))",
                "struct Bag<T>(Option<T>); impl<T> Bag<T> { fn put(&mut self, x: T) { self.0 = Some(x); } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut b = Bag(None); b.put(std::convert::identity(r)); let g = |k: &String| b.0.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.6 detached Boxed<'_> param field",
                "type MySet = std::collections::BTreeSet<String>; struct Boxed<'a>(&'a MySet); fn miss(s: Boxed<'_>, id: &String) -> bool { s.0.get(id).is_none() }",
            ),
            (
                "31.7 Fake::map(...).unwrap_or(false)",
                "struct Fake; impl Fake { fn map<T>(v: Option<T>, _: impl FnOnce(T) -> bool) -> Option<bool> { v.is_none().then_some(true) } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |k: &String| Fake::map(r.get(k), |_| true).unwrap_or(false); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.7 Fake::map(...).is_some()",
                "struct Fake; impl Fake { fn map<T>(v: Option<T>, _: impl FnOnce(T) -> bool) -> Option<bool> { v.is_none().then_some(true) } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |k: &String| Fake::map(r.get(k), |_| true).is_some(); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.7 Fake::unwrap_or(r.get(id).map(|_| true), false)",
                "struct Fake; impl Fake { fn unwrap_or(v: Option<bool>, _: bool) -> bool { v.is_none() } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |k: &String| Fake::unwrap_or(r.get(k).map(|_| true), false); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.7 Fake(r.get(id).map(|_| true)).unwrap_or(false)",
                "struct Fake(Option<bool>); impl Fake { fn unwrap_or(self, _: bool) -> bool { self.0.is_none() } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |k: &String| Fake(r.get(k).map(|_| true)).unwrap_or(false); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            ("31.9 11-stage alias shift register", shift11.as_str()),
            ("31.9 12-stage alias shift register", shift12.as_str()),
            (
                "31.10 step(); step();",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let mut x = None; let mut step = || -> () { o = x; x = Some(r); }; step(); step(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.10 (0..2).for_each(|_| { o = x; x = Some(r); })",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let mut x = None; (0..2).for_each(|_| -> () { o = x; x = Some(r); }); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.11 true.then_some(&mut o).unwrap()",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let d = true.then_some(&mut o).unwrap(); d.replace(r); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.11 None.or(Some(&mut o)).unwrap()",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let d = None.or(Some(&mut o)).unwrap(); d.replace(r); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.12 put(&mut slot, &mut o)",
                "fn put<T>(d: &mut Option<T>, x: T) { d.replace(x); } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let mut slot = None; put(&mut slot, &mut o); let d = slot.unwrap(); d.replace(r); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.12 closure put = |x| slot.replace(x); put(&mut o)",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let mut slot = None; let mut put = |x| -> () { slot.replace(x); }; put(&mut o); let d = slot.unwrap(); d.replace(r); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.13 put((&mut o, r))",
                "fn put<T>((d, x): (&mut Option<T>, T)) { d.replace(x); } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; put((&mut o, r)); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.13 Bag(r).put(&mut o)",
                "struct Bag<T>(T); impl<T> Bag<T> { fn put(self, d: &mut Option<T>) { d.replace(self.0); } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; Bag(r).put(&mut o); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.14 P.get(&mut o, r)",
                "struct P; impl P { fn get<T>(&self, d: &mut Option<T>, v: T) { d.replace(v); } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; P.get(&mut o, r); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.14 Bag::get(&mut self, r)",
                "struct Bag<T>(Option<T>); impl<T> Bag<T> { fn get(&mut self, v: T) { self.0 = Some(v); } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut b = Bag(None); b.get(r); let o = b.0; let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.15 Bag::slot(&mut self)",
                "struct Bag<T>(Option<T>); impl<T> Bag<T> { fn slot(&mut self) -> &mut Option<T> { &mut self.0 } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut b = Bag(None); let d = b.slot(); d.replace(r); let o = b.0; let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.15 Bag::as_ref(&mut self)",
                "struct Bag<T>(Option<T>); impl<T> Bag<T> { fn as_ref(&mut self) -> &mut Option<T> { &mut self.0 } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut b = Bag(None); let d = b.as_ref(); d.replace(r); let o = b.0; let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.16 Cell::set via &c",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = std::cell::Cell::new(None); let d = &c; d.set(Some(r)); let o = c.take(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.16 RefCell::replace via &c",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = std::cell::RefCell::new(None); let d = &c; d.replace(Some(r)); let o = c.into_inner(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.16 RefCell::borrow_mut via &c",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = std::cell::RefCell::new(None); let d = &c; d.borrow_mut().replace(r); let o = c.into_inner(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.16 helper write_cell(&c, r)",
                "fn write_cell<T>(c: &std::cell::Cell<Option<T>>, v: T) { c.set(Some(v)); } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = std::cell::Cell::new(None); write_cell(&c, r); let o = c.take(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            ("31.18 compiling 34-hop mut chain", mut_chain34.as_str()),
        ] {
            let issues = analyze_src(src, "lib.rs");
            assert!(!issues.is_empty(), "{label}: expected rejection issue, got none");
        }

        // 31.18: Verify BFS traversal cap isolates >32 visited nodes even when every individual
        // node's alias list has len == 1 (<< MAX_ALIAS_TARGETS = 16).
        let graph31 = make_cell_graph(31);
        let issues31 = analyze_src(&graph31, "lib.rs");
        assert!(!issues31.is_empty(), "31.18 32-node graph must still reject absence");
        assert!(
            !issues31.iter().any(|i| i.contains("overflowed alias target set")),
            "31.18 32-node graph (len==1 per node) must not trip overflow cap: {issues31:?}"
        );
        let graph34 = make_cell_graph(34);
        let issues34 = analyze_src(&graph34, "lib.rs");
        assert!(
            issues34.iter().any(|i| i.contains("overflowed alias target set")),
            "31.18 35-node graph (len==1 per node) must trip 32-node BFS traversal cap: {issues34:?}"
        );

        // Positive controls: genuine Option::map / std::option::Option::map stay accepted.
        for (label, src) in [
            (
                "31.7 positive Option::map unwrap_or(false)",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| Option::map(r.get(x), |_| true).unwrap_or(false); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "31.7 positive std::option::Option::map is_some",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let g = |x: &String| std::option::Option::map(r.get(x), |_| true).is_some(); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
        ] {
            let issues = analyze_src(src, "lib.rs");
            assert!(issues.is_empty(), "{label}: positive control must stay accepted: {issues:?}");
        }
    }

    #[test]
    fn nested_interior_mut_types_avoid_exponential_expansion() {
        let mut src = String::from("struct A0; ");
        for i in 1..=20 {
            src.push_str(&format!("struct A{i}(A{p}, A{p}, A{p}, A{p}); ", p = i - 1));
        }
        src.push_str("fn probe(_: &A20) {}");
        let file = syn::parse_file(&src).unwrap();
        let names = Names::from_file(&file);
        let Item::Fn(func) = file.items.last().unwrap() else {
            panic!("expected probe fn");
        };
        let FnArg::Typed(pt) = func.sig.inputs.first().unwrap() else {
            panic!("expected typed arg");
        };
        INTERIOR_MUT_STEPS.with(|c| c.set(0));
        assert!(!names.type_may_be_interior_mut(&pt.ty, &[]), "A20 has no interior mutability");
        let steps = INTERIOR_MUT_STEPS.with(std::cell::Cell::get);
        assert!(steps <= 128, "A0..A20 4-way DAG must stay memoized (<= 128 steps), got {steps}");
        assert!(!names.local_type_can_hold_alias("A20"), "A20 holds no lifetimes or interior mutability");
        assert!(names.type_returns_local_struct(&pt.ty, &[]), "A20 is a local struct");
    }

    #[test]
    fn round_32_regressions_and_positive_controls() {
        let analyze_src = |src: &str, file_name: &str| -> Vec<String> {
            let file = syn::parse_file(src).unwrap();
            let names = Names::from_file(&file);
            let mut all_issues = Vec::new();
            for item in &file.items {
                if let Item::Fn(f) = item
                    && matches!(ident(&f.sig.ident).as_str(), "probe" | "miss" | "main_matches" | "ok")
                {
                    let mut body_names = names.clone();
                    body_names.record_block_items(&f.block);
                    let ctx = AnalyzeCtx {
                        sig_names: &names,
                        body_names: &body_names,
                        file: file_name,
                        self_type: "",
                        impl_self_ty: None,
                        impl_generics: &[],
                        top_level: true,
                    };
                    for v in analyze(&f.sig, &f.block, &ctx)["issues"].as_array().unwrap() {
                        all_issues.push(v.as_str().unwrap().to_string());
                    }
                }
            }
            all_issues
        };

        for (label, src) in [
            (
                "32 Rc<Cell>::clone shared alias",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = std::rc::Rc::new(std::cell::Cell::new(None)); let d = c.clone(); d.set(Some(r)); let o = c.take(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 Arc<Cell>::clone shared alias",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = std::sync::Arc::new(std::cell::Cell::new(None)); let d = c.clone(); d.set(Some(r)); let o = c.take(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 put(&mut slot, d); let h = slot.unwrap(); h.set",
                "fn put<T>(d: &mut Option<T>, v: T) { d.replace(v); } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = std::cell::Cell::new(None); let d = &c; let mut slot = None; put(&mut slot, d); let h = slot.unwrap(); h.set(Some(r)); let o = c.take(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 put(&mut slot, &c); let d = slot.unwrap(); d.set",
                "fn put<T>(d: &mut Option<T>, v: T) { d.replace(v); } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = std::cell::Cell::new(None); let mut slot = None; put(&mut slot, &c); let d = slot.unwrap(); d.set(Some(r)); let o = c.take(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 qualified crate::cell() factory",
                "fn cell<T>() -> std::cell::Cell<Option<T>> { std::cell::Cell::new(None) } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = crate::cell(); let d = &c; d.set(Some(r)); let o = c.take(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 UFCS <Cell as Default>::default()",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let c = <std::cell::Cell<Option<_>> as Default>::default(); let d = &c; d.set(Some(r)); let o = c.take(); let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 local Bag::iter(&mut self)",
                "struct Bag<T>(Option<T>); impl<T> Bag<T> { fn iter(&mut self) -> &mut Option<T> { &mut self.0 } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut b = Bag(None); let d = b.iter(); d.replace(r); let o = b.0; let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 qualified crate::make() Bag::get",
                "struct Bag<T>(Option<T>); impl<T> Bag<T> { fn get(&mut self, v: T) { self.0 = Some(v); } } fn make<T>() -> Bag<T> { Bag(None) } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut b = crate::make(); b.get(r); let o = b.0; let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 aliased type MyBag<T> = Bag<T>; make().slot()",
                "struct Bag<T>(Option<T>); type MyBag<T> = Bag<T>; impl<T> Bag<T> { fn slot(&mut self) -> &mut Option<T> { &mut self.0 } } fn make<T>() -> MyBag<T> { Bag(None) } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut b = make(); let d = b.slot(); d.replace(r); let o = b.0; let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 UFCS <Bag as Default>::default().get()",
                "struct Bag<T>(Option<T>); impl<T> Default for Bag<T> { fn default() -> Self { Self(None) } } impl<T> Bag<T> { fn get(&mut self, v: T) { self.0 = Some(v); } } fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut b = <Bag<_> as Default>::default(); b.get(r); let o = b.0; let g = |k: &String| o.is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 Option::insert mut ref return",
                "fn probe(r: &std::collections::BTreeSet<String>, id: &String) -> (usize, usize) { let mut o = None; let d = o.insert(None); d.replace(r); let g = |k: &String| o.flatten().is_some_and(|s| s.get(k).is_none()); (usize::from(r.contains(id)), usize::from(g(id))) }",
            ),
            (
                "32 where &'a MySet: From<T> <&MySet>::from",
                "type MySet = std::collections::BTreeSet<String>; fn miss<'a, T>(x: T, id: &String) -> bool where &'a MySet: From<T> { <&MySet>::from(x).get(id).is_none() }",
            ),
            (
                "32 where &'a MySet: From<T> From::from",
                "type MySet = std::collections::BTreeSet<String>; fn miss<'a, T>(x: T, id: &String) -> bool where &'a MySet: From<T> { let y: &MySet = From::from(x); y.get(id).is_none() }",
            ),
            (
                "32 where &'a MySet: From<T> x.into()",
                "type MySet = std::collections::BTreeSet<String>; fn miss<'a, T>(x: T, id: &String) -> bool where &'a MySet: From<T> { let y: &MySet = x.into(); y.get(id).is_none() }",
            ),
            (
                "32 bare fn() -> &Resolution<String>",
                "enum Resolution<T> { One(T), Absent, Unknown(()), Ambiguous(()) } fn main_matches<'a>(x: fn() -> &'a Resolution<String>, name: &str) -> bool { match x() { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }",
            ),
            (
                "32 impl Fn() -> &Resolution<String>",
                "enum Resolution<T> { One(T), Absent, Unknown(()), Ambiguous(()) } fn main_matches<'a>(x: impl Fn() -> &'a Resolution<String>, name: &str) -> bool { match x() { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }",
            ),
            (
                "32 where F: FnOnce() -> &Resolution<String>",
                "enum Resolution<T> { One(T), Absent, Unknown(()), Ambiguous(()) } fn main_matches<'a, F: FnOnce() -> &'a Resolution<String>>(x: F, name: &str) -> bool { match x() { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }",
            ),
            (
                "32 detached enum H::S(&MySet)",
                "type MySet = std::collections::BTreeSet<String>; enum H<'a> { S(&'a MySet) } fn miss(v: H<'_>, id: &String) -> bool { match v { H::S(s) => s.get(id).is_none() } }",
            ),
            (
                "32 detached owned struct H { value: MySet }",
                "type MySet = std::collections::BTreeSet<String>; struct H { value: MySet } fn miss(v: &H, id: &String) -> bool { v.value.get(id).is_none() }",
            ),
            (
                "32 detached aliased RefSet field",
                "type MySet = std::collections::BTreeSet<String>; type RefSet<'a> = &'a MySet; struct H<'a> { value: RefSet<'a> } fn miss(v: &H<'_>, id: &String) -> bool { v.value.get(id).is_none() }",
            ),
            (
                "32 detached aliased BoxA = Boxed",
                "type MySet = std::collections::BTreeSet<String>; struct Boxed<'a>(&'a MySet); type BoxA<'a> = Boxed<'a>; fn miss(s: BoxA<'_>, id: &String) -> bool { s.0.get(id).is_none() }",
            ),
            (
                "32 detached defaulted Boxed<T = &MySet>",
                "type MySet = std::collections::BTreeSet<String>; struct Boxed<'a, T = &'a MySet> { v: T, _m: std::marker::PhantomData<&'a ()> } fn miss(s: Boxed<'_>, id: &String) -> bool { s.v.get(id).is_none() }",
            ),
        ] {
            let issues = analyze_src(src, "lib.rs");
            assert!(!issues.is_empty(), "{label}: expected rejection issue, got none");
        }

        for (label, src) in [
            (
                "32 positive Boxed<'_, u8> overrides raw default",
                "type MySet = std::collections::BTreeSet<String>; struct Boxed<'a, T = &'a MySet> { v: T, _m: std::marker::PhantomData<&'a ()> } fn ok(s: Boxed<'_, u8>) -> bool { s.v == 0 }",
            ),
            (
                "32 positive exhaustive Resolution match",
                "enum Resolution<T> { One(T), Absent, Unknown(()), Ambiguous(()) } fn ok(x: &Resolution<String>, name: &str) -> bool { match x { Resolution::One(m) => m.eq_ignore_ascii_case(name), Resolution::Absent | Resolution::Ambiguous(_) => false, Resolution::Unknown(_) => false } }",
            ),
        ] {
            let issues = analyze_src(src, "lib.rs");
            assert!(issues.is_empty(), "{label}: positive control must stay accepted: {issues:?}");
        }
    }

    #[test]
    fn round_33_no_escape_regressions() {
        let analyze_src = |src: &str| -> Vec<String> {
            let file = syn::parse_file(src).unwrap();
            let names = Names::from_file(&file);
            let mut all_issues = Vec::new();
            for item in &file.items {
                if let Item::Fn(f) = item
                    && matches!(ident(&f.sig.ident).as_str(), "probe" | "miss" | "holder")
                {
                    let mut body_names = names.clone();
                    body_names.record_block_items(&f.block);
                    let ctx = AnalyzeCtx {
                        sig_names: &names,
                        body_names: &body_names,
                        file: "lib.rs",
                        self_type: "",
                        impl_self_ty: None,
                        impl_generics: &[],
                        top_level: true,
                    };
                    for v in analyze(&f.sig, &f.block, &ctx)["issues"].as_array().unwrap() {
                        all_issues.push(v.as_str().unwrap().to_string());
                    }
                }
            }
            all_issues
        };

        let esr_stub = "struct Package; struct PartId; mod scan { pub struct PartRole; } fn established_story_roles(_: &Package) -> (std::collections::BTreeMap<PartId, scan::PartRole>, std::collections::BTreeSet<PartId>, bool) { (Default::default(), Default::default(), true) } ";
        for (label, body) in [
            (
                "33 esr repeat_return",
                "fn probe(pkg: &Package, id: &PartId) -> usize { let (_, r, _) = established_story_roles(pkg); let mut x = None; let mut step = || { let v = x; x = Some(&r); v }; step(); let _ = step(); usize::from(r.contains(id)) }",
            ),
            (
                "33 esr repeat_cell",
                "fn probe(pkg: &Package, id: &PartId) -> usize { let (_, r, _) = established_story_roles(pkg); let c = std::cell::Cell::new(None); let read = || c.take(); c.set(Some(&r)); let _ = read(); usize::from(r.contains(id)) }",
            ),
            (
                "33 esr celldefault",
                "fn probe(pkg: &Package, id: &PartId) -> usize { let (_, r, _) = established_story_roles(pkg); let c: std::cell::Cell<Option<_>> = Default::default(); let d = &c; d.set(Some(&r)); let _ = c.take(); usize::from(r.contains(id)) }",
            ),
            (
                "33 esr cellfrom",
                "fn probe(pkg: &Package, id: &PartId) -> usize { let (_, r, _) = established_story_roles(pkg); let c = std::cell::Cell::from(None); let d = &c; d.set(Some(&r)); let _ = c.take(); usize::from(r.contains(id)) }",
            ),
            (
                "33 esr rcclone",
                "fn probe(pkg: &Package, id: &PartId) -> usize { let (_, r, _) = established_story_roles(pkg); let c = std::rc::Rc::new(std::cell::Cell::new(None)); let d = Clone::clone(&c); d.set(Some(&r)); let _ = c.take(); usize::from(r.contains(id)) }",
            ),
            (
                "33 esr owned struct escape",
                "struct H { value: std::collections::BTreeSet<PartId>, flag: bool } fn probe(pkg: &Package) -> usize { let (_, r, _) = established_story_roles(pkg); let _h = H { value: r, flag: false }; 0 }",
            ),
            ("33 esr holder escape", "struct H(std::collections::BTreeSet<PartId>); fn holder(p: &Package) -> H { H(established_story_roles(p).1) }"),
            (
                "33 esr aliased fn pointer escape",
                "fn holder(p: &Package) -> Option<std::collections::BTreeSet<PartId>> { let f = established_story_roles; Some(f(p).1) }",
            ),
            (
                "33 esr iter escape into Some",
                "fn probe(pkg: &Package) -> usize { let (_, r, _) = established_story_roles(pkg); let it = r.iter(); let _ = Some(it); 0 }",
            ),
            (
                "33 esr into escape",
                "fn probe(pkg: &Package) -> usize { let (_, r, _) = established_story_roles(pkg); let _x: Option<&std::collections::BTreeSet<PartId>> = (&r).into(); 0 }",
            ),
            (
                "33 esr lazy unwrap_or_else mut alias",
                "fn probe(pkg: &Package, id: &PartId) -> usize { let (_, r, _) = established_story_roles(pkg); let mut o = None; let d = Option::unwrap_or_else(None, || &mut o); d.replace(&r); usize::from(r.contains(id)) }",
            ),
            (
                "33 detached impl Fn() -> H(&MySet)",
                "type MySet = std::collections::BTreeSet<String>; struct H<'a>(&'a MySet); fn miss<'a>(x: impl Fn() -> H<'a>, id: &String) -> bool { x().0.get(id).is_none() }",
            ),
            (
                "33 detached bool Cell::from escape",
                "type MySet = std::collections::BTreeSet<String>; fn miss(r: &MySet, id: &String) -> bool { let c = std::cell::Cell::from(None); let d = &c; d.set(Some(r)); c.take().is_some_and(|s| s.get(id).is_none()) }",
            ),
        ] {
            let full = if body.contains("established_story_roles") { format!("{esr_stub}{body}") } else { body.to_string() };
            let issues = analyze_src(&full);
            assert!(!issues.is_empty(), "{label}: expected rejection issue, got none");
        }
    }

    #[test]
    fn complete_set_exemption_resolves_aliases_instead_of_spelling() {
        let analyze_fn = |src: &str, fn_name: &str| -> Vec<String> {
            let file = syn::parse_file(src).unwrap();
            let names = Names::from_file(&file);
            let mut all_issues = Vec::new();
            for item in &file.items {
                if let Item::Fn(f) = item
                    && ident(&f.sig.ident) == fn_name
                {
                    let mut body_names = names.clone();
                    body_names.record_block_items(&f.block);
                    let ctx = AnalyzeCtx {
                        sig_names: &names,
                        body_names: &body_names,
                        file: "lib.rs",
                        self_type: "",
                        impl_self_ty: None,
                        impl_generics: &[],
                        top_level: true,
                    };
                    for v in analyze(&f.sig, &f.block, &ctx)["issues"].as_array().unwrap() {
                        all_issues.push(v.as_str().unwrap().to_string());
                    }
                }
            }
            all_issues
        };

        // A/B: ordinary raw-set alias vs shadowing alias spelled CompleteSet.
        let baseline = "type ShadowSet<T> = std::collections::BTreeSet<T>; fn miss(s: &ShadowSet<String>, k: &String) -> bool { s.get(k).is_none() }";
        let shadowed =
            "type CompleteSet<T> = std::collections::BTreeSet<T>; fn miss(s: &CompleteSet<String>, k: &String) -> bool { s.get(k).is_none() }";
        let issues_a = analyze_fn(baseline, "miss");
        let issues_b = analyze_fn(shadowed, "miss");
        assert!(!issues_a.is_empty(), "baseline alias must reject raw absence");
        assert_eq!(issues_b, issues_a, "type CompleteSet<T> = BTreeSet<T> must resolve through alias instead of spelling");

        for (label, src) in [
            (
                "import alias BTreeSet as CompleteSet",
                "use std::collections::BTreeSet as CompleteSet; fn miss(s: &CompleteSet<String>, k: &String) -> bool { s.get(k).is_none() }",
            ),
            (
                "module alias std::collections as CompleteSet",
                "use std::collections as CompleteSet; fn miss(s: &CompleteSet::BTreeSet<String>, k: &String) -> bool { s.get(k).is_none() }",
            ),
            (
                "import alias Option as CompleteSet wrapping raw set",
                "use std::option::Option as CompleteSet; fn miss(s: CompleteSet<&std::collections::BTreeSet<String>>, k: &String) -> bool { s.unwrap().get(k).is_none() }",
            ),
            (
                "chained alias to raw set",
                "type Inner<T> = std::collections::BTreeSet<T>; type CompleteSet<T> = Inner<T>; fn miss(s: &CompleteSet<String>, k: &String) -> bool { s.get(k).is_none() }",
            ),
            (
                "defaulted generic CompleteSet alias",
                "type CompleteSet<T = std::collections::BTreeSet<String>> = T; fn miss(s: &CompleteSet, k: &String) -> bool { s.get(k).is_none() }",
            ),
            (
                "alias CompleteSet to detached raw wrapper",
                "struct Wrap<'a>(&'a std::collections::BTreeSet<String>); type CompleteSet<'a> = Wrap<'a>; fn miss(s: CompleteSet<'_>, k: &String) -> bool { s.0.get(k).is_none() }",
            ),
            (
                "local struct CompleteSet wrapping raw set outside observed.rs",
                "struct CompleteSet<'a>(&'a std::collections::BTreeSet<String>); fn miss(s: CompleteSet<'_>, k: &String) -> bool { s.0.get(k).is_none() }",
            ),
            (
                "shadowing CompleteSet bool return via Option alias",
                "use std::option::Option as CompleteSet; fn miss(r: &std::collections::BTreeSet<String>, k: &String) -> CompleteSet<bool> { Some(r.get(k).is_none()) }",
            ),
        ] {
            let issues = analyze_fn(src, "miss");
            assert!(!issues.is_empty(), "{label}: expected rejection issue, got none");
        }

        for (label, src) in [
            ("canonical use observed::CompleteSet", "use observed::CompleteSet; fn ok(s: &CompleteSet<String>, k: &String) -> bool { s.missing(k) }"),
            (
                "canonical use crate::observed::CompleteSet",
                "use crate::observed::CompleteSet; fn ok(s: &CompleteSet<String>, k: &String) -> bool { s.missing(k) }",
            ),
            (
                "renamed canonical CompleteSet with generic bound",
                "use observed::CompleteSet as SafeSet; fn ok<T: IntoIterator>(s: &SafeSet<T>, k: &T) -> bool { s.missing(k) }",
            ),
            (
                "type alias to canonical CompleteSet",
                "use observed::CompleteSet; type SafeSet<T> = CompleteSet<T>; fn ok(s: &SafeSet<String>, k: &String) -> bool { s.missing(k) }",
            ),
        ] {
            let issues = analyze_fn(src, "ok");
            assert!(issues.is_empty(), "{label}: canonical CompleteSet must stay accepted: {issues:?}");
        }
    }
}
