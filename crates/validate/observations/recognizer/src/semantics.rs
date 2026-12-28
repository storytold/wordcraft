//! Bounded name resolution and absence polarity for the closed observation grammar.
//! Unsupported tainted operations fail closed; this is deliberately not a Rust type checker.
use crate::{ident, tokens};
use serde_json::{Value, json};
use std::collections::HashMap;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{
    visit::{self, Visit},
    *,
};

#[derive(Clone, Default)]
pub(crate) struct Names {
    aliases: HashMap<String, String>,
}
impl Names {
    pub(crate) fn from_file(file: &File) -> Self {
        fn imports(tree: &UseTree, prefix: String, out: &mut HashMap<String, String>) {
            match tree {
                UseTree::Path(p) => imports(&p.tree, format!("{prefix}{}::", ident(&p.ident)), out),
                UseTree::Name(n) => {
                    out.insert(ident(&n.ident), format!("{prefix}{}", ident(&n.ident)));
                }
                UseTree::Rename(n) => {
                    out.insert(ident(&n.rename), format!("{prefix}{}", ident(&n.ident)));
                }
                UseTree::Group(g) => {
                    for t in &g.items {
                        imports(t, prefix.clone(), out);
                    }
                }
                UseTree::Glob(_) => {} // The syntax recognizer rejects these.
            }
        }
        let mut result = Self::default();
        for item in &file.items {
            match item {
                Item::Use(u) => imports(&u.tree, String::new(), &mut result.aliases),
                Item::Type(t) => {
                    result.aliases.insert(ident(&t.ident), tokens(&t.ty));
                }
                _ => {}
            }
        }
        result
    }
    pub(crate) fn resolve(&self, text: &str) -> String {
        fn expand(names: &Names, text: &str, active: &mut Vec<String>) -> String {
            let mut result = String::new();
            let mut word = String::new();
            let flush = |word: &mut String, result: &mut String, active: &mut Vec<String>| {
                if !result.trim_end().ends_with(':')
                    && !active.contains(word)
                    && active.len() < 32
                    && let Some(target) = names.aliases.get(word)
                {
                    active.push(word.clone());
                    result.push_str(&expand(names, target, active));
                    active.pop();
                } else {
                    result.push_str(word);
                }
                word.clear();
            };
            for ch in text.chars() {
                if ch.is_alphanumeric() || ch == '_' || (!ch.is_ascii() && !ch.is_whitespace()) {
                    word.push(ch);
                } else {
                    flush(&mut word, &mut result, active);
                    result.push(ch);
                }
            }
            flush(&mut word, &mut result, active);
            result
        }
        expand(self, text, &mut vec![])
    }
}

fn last(text: &str) -> &str {
    text.split("::").last().unwrap_or(text).trim()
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
#[derive(Clone, Default)]
struct Origin {
    callable: Option<String>,
    predicate_callable: Option<String>,
    outcome: bool,
    raw: bool,
    limits: bool,
    prefix: bool,
    membership: bool,
    bool_membership: bool,
    filtered: bool,
    filtered_count: bool,
    closure_return: Option<Box<Origin>>,
    has_mutation: bool,
    has_conditional_mutation: bool,
    mutates_true: Vec<String>,
    /// When this value originates from `contains`/`contains_key` on a raw collection, the
    /// normalized receiver name so negated local aliases and boolean comparisons are audited
    /// independently of the enclosing function's return type.
    raw_contains_recv: Option<String>,
}

fn resolution_type(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == "Resolution")
}
fn bool_return(output: &ReturnType, names: &Names, self_type: &str) -> bool {
    let ReturnType::Type(_, ty) = output else {
        return false;
    };
    let resolved = names.resolve(&tokens(ty).replace("Self", self_type));
    let resolved = resolved.trim().trim_start_matches('(').trim_end_matches(')').trim();
    let head = resolved.split('<').next().unwrap_or_default();
    head.rsplit("::").next().unwrap_or_default().trim() == "bool"
}
fn absence_return(output: &ReturnType, names: &Names, self_type: &str) -> bool {
    let ReturnType::Type(_, ty) = output else {
        return false;
    };
    let resolved = names.resolve(&tokens(ty).replace("Self", self_type));
    let resolved = resolved.trim().trim_start_matches('(').trim_end_matches(')').trim();
    let head = resolved.split('<').next().unwrap_or_default();
    matches!(head.rsplit("::").next().unwrap_or_default().trim(), "bool" | "Option" | "Resolution")
}

pub(crate) fn analyze(sig: &Signature, block: &Block, names: &Names, file: &str, self_type: &str) -> Value {
    let mut audit = Flow {
        names: names.clone(),
        bindings: HashMap::new(),
        scopes: vec![],
        issues: vec![],
        calls: vec![],
        file: file.into(),
        returns_absence: absence_return(&sig.output, names, self_type),
        returns_bool: bool_return(&sig.output, names, self_type),
        function: ident(&sig.ident),
        self_type: self_type.into(),
        negative: false,
        accessors: vec![],
        scrub_paths: vec![],
        membership_calls: vec![],
        scalar_reads: vec![],
        callable_context: 0,
        state_depth: 0,
        state_predicates: vec![],
    };
    for input in &sig.inputs {
        match input {
            FnArg::Typed(p) => audit.bind(
                &p.pat,
                Origin {
                    raw: raw_type(&names.resolve(&tokens(&p.ty))),
                    outcome: resolution_type(&names.resolve(&tokens(&p.ty))),
                    limits: names.resolve(&tokens(&p.ty)).split_whitespace().last() == Some("Limits"),
                    ..Origin::default()
                },
            ),
            FnArg::Receiver(_) => {
                audit.bindings.insert(
                    "self".into(),
                    Origin { raw: raw_type(self_type), outcome: resolution_type(&names.resolve(self_type)), ..Origin::default() },
                );
            }
        }
    }
    audit.visit_block(block);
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
struct NonTrueReturnOrAssign {
    found_return: bool,
    found_non_true_assign: bool,
    found_conditional_non_true_assign: bool,
    assigned_true: Vec<String>,
    in_closure: usize,
    in_branch: usize,
}
impl NonTrueReturnOrAssign {
    fn record_non_true_assign(&mut self) {
        self.found_non_true_assign = true;
        if self.in_branch > 0 {
            self.found_conditional_non_true_assign = true;
        }
    }
}
impl<'ast> Visit<'ast> for NonTrueReturnOrAssign {
    fn visit_expr_closure(&mut self, cl: &'ast ExprClosure) {
        self.in_closure += 1;
        visit::visit_expr_closure(self, cl);
        self.in_closure -= 1;
    }
    fn visit_expr_if(&mut self, i: &'ast ExprIf) {
        self.visit_expr(&i.cond);
        self.in_branch += 1;
        self.visit_block(&i.then_branch);
        if let Some((_, e)) = &i.else_branch {
            self.visit_expr(e);
        }
        self.in_branch -= 1;
    }
    fn visit_expr_match(&mut self, m: &'ast syn::ExprMatch) {
        self.visit_expr(&m.expr);
        self.in_branch += 1;
        for arm in &m.arms {
            if let Some((_, g)) = &arm.guard {
                self.visit_expr(g);
            }
            self.visit_expr(&arm.body);
        }
        self.in_branch -= 1;
    }
    fn visit_item_fn(&mut self, _: &'ast ItemFn) {}
    fn visit_expr_return(&mut self, r: &'ast ExprReturn) {
        if self.in_closure == 0 && !r.expr.as_deref().is_some_and(is_literal_true) {
            self.found_return = true;
        }
        visit::visit_expr_return(self, r);
    }
    fn visit_expr_break(&mut self, b: &'ast syn::ExprBreak) {
        if self.in_closure == 0 && b.expr.as_deref().is_some_and(|e| !is_literal_true(e)) {
            self.found_return = true;
        }
        visit::visit_expr_break(self, b);
    }
    fn visit_expr_assign(&mut self, a: &'ast ExprAssign) {
        if is_literal_true(&a.right) {
            if let Expr::Path(p) = a.left.as_ref() {
                self.assigned_true.push(tokens(p));
            }
        } else {
            self.record_non_true_assign();
            if matches!(a.left.as_ref(), Expr::Path(_)) {
                self.found_conditional_non_true_assign = true;
            }
        }
        visit::visit_expr_assign(self, a);
    }
    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        let method = ident(&m.method);
        if matches!(
            method.as_str(),
            "clone_from"
                | "bitand_assign"
                | "bitor_assign"
                | "bitxor_assign"
                | "add_assign"
                | "sub_assign"
                | "mul_assign"
                | "div_assign"
                | "rem_assign"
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
                | "compare_exchange"
                | "compare_exchange_weak"
                | "borrow_mut"
                | "get_mut"
                | "write"
                | "lock"
                | "send"
        ) {
            self.record_non_true_assign();
        } else if matches!(method.as_str(), "push" | "pop" | "insert" | "remove" | "clear" | "truncate" | "drain" | "retain" | "extend" | "append") {
            self.found_non_true_assign = true;
        }
        visit::visit_expr_method_call(self, m);
    }
    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if let Expr::Path(p) = unwrap_receiver(&c.func) {
            let path = tokens(p);
            let name = last(&path);
            if matches!(
                name,
                "set" | "replace" | "swap" | "take" | "update" | "store" | "borrow_mut" | "write" | "write_volatile" | "write_unaligned"
            ) {
                self.record_non_true_assign();
            }
        }
        visit::visit_expr_call(self, c);
    }
    fn visit_expr_reference(&mut self, r: &'ast syn::ExprReference) {
        if r.mutability.is_some() {
            self.record_non_true_assign();
        }
        visit::visit_expr_reference(self, r);
    }
    fn visit_expr_binary(&mut self, b: &'ast ExprBinary) {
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
            self.found_non_true_assign = true;
            self.found_conditional_non_true_assign = true;
        }
        visit::visit_expr_binary(self, b);
    }
}
fn scan_branch_effects_block(block: &Block) -> NonTrueReturnOrAssign {
    let mut finder = NonTrueReturnOrAssign {
        found_return: false,
        found_non_true_assign: false,
        found_conditional_non_true_assign: false,
        assigned_true: vec![],
        in_closure: 0,
        in_branch: 0,
    };
    finder.visit_block(block);
    finder
}
fn scan_branch_effects_expr(expr: &Expr) -> NonTrueReturnOrAssign {
    let mut finder = NonTrueReturnOrAssign {
        found_return: false,
        found_non_true_assign: false,
        found_conditional_non_true_assign: false,
        assigned_true: vec![],
        in_closure: 0,
        in_branch: 0,
    };
    finder.visit_expr(expr);
    finder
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
fn collect_explicit_returns<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    struct ReturnCollector<'b, 'a> {
        out: &'b mut Vec<&'a Expr>,
    }
    impl<'a> Visit<'a> for ReturnCollector<'_, 'a> {
        fn visit_expr_closure(&mut self, _: &'a ExprClosure) {}
        fn visit_item_fn(&mut self, _: &'a ItemFn) {}
        fn visit_expr_return(&mut self, r: &'a ExprReturn) {
            if let Some(e) = &r.expr {
                self.out.push(e);
            }
            visit::visit_expr_return(self, r);
        }
        fn visit_expr_break(&mut self, b: &'a syn::ExprBreak) {
            if let Some(e) = &b.expr {
                self.out.push(e);
            }
            visit::visit_expr_break(self, b);
        }
    }
    let mut collector = ReturnCollector { out };
    collector.visit_expr(expr);
}
fn is_modeled_predicate_name(name: &str) -> bool {
    matches!(
        name,
        "contains"
            | "contains_key"
            | "get"
            | "get_key_value"
            | "get_mut"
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
            | "filter"
            | "filter_map"
            | "skip_while"
            | "take_while"
            | "count"
            | "len"
            | "is_empty"
            | "any"
            | "all"
            | "not"
            | "bitxor"
            | "bitand"
            | "bitor"
            | "eq"
            | "ne"
            | "lt"
            | "le"
            | "gt"
            | "ge"
            | "cmp"
            | "partial_cmp"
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
    )
}
fn is_some_pattern(pat: &Pat, names: &Names) -> bool {
    match pat {
        Pat::TupleStruct(p) => last(&names.resolve(&tokens(&p.path))) == "Some",
        Pat::Paren(p) => is_some_pattern(&p.pat, names),
        Pat::Reference(p) => is_some_pattern(&p.pat, names),
        Pat::Or(p) => !p.cases.is_empty() && p.cases.iter().all(|c| is_some_pattern(c, names)),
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
#[derive(Clone)]
struct Flow {
    names: Names,
    bindings: HashMap<String, Origin>,
    scopes: Vec<HashMap<String, Option<Origin>>>,
    issues: Vec<String>,
    calls: Vec<String>,
    file: String,
    function: String,
    returns_absence: bool,
    returns_bool: bool,
    self_type: String,
    negative: bool,
    accessors: Vec<String>,
    scrub_paths: Vec<String>,
    membership_calls: Vec<(String, bool)>,
    scalar_reads: Vec<String>,
    callable_context: usize,
    state_depth: usize,
    state_predicates: Vec<String>,
}
impl Flow {
    fn issue(&mut self, message: &str) {
        self.issues.push(message.into());
    }
    fn path(&self, p: &ExprPath) -> String {
        self.names.resolve(&tokens(p).replace("Self", &self.self_type))
    }
    fn merge_origins(&self, values: impl IntoIterator<Item = Origin>) -> Origin {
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
            result.prefix |= v.prefix;
            result.raw |= v.raw;
            result.outcome |= v.outcome;
            result.membership |= v.membership;
            result.bool_membership |= v.bool_membership;
            result.filtered |= v.filtered;
            result.filtered_count |= v.filtered_count;
            result.has_mutation |= v.has_mutation;
            result.has_conditional_mutation |= v.has_conditional_mutation;
            result.mutates_true.extend(v.mutates_true);
            if let Some(ret) = v.closure_return {
                result.closure_return = Some(Box::new(match result.closure_return.take() {
                    Some(prev) => self.merge_origins([*prev, *ret]),
                    None => *ret,
                }));
            }
        }
        result
    }
    fn cond_membership_origin(&self, expr: &Expr) -> Origin {
        match expr {
            Expr::Let(l) => membership_origin(self.origin(&l.expr)),
            Expr::Binary(b) if matches!(b.op, BinOp::And(_) | BinOp::Or(_)) => {
                self.merge_origins([self.cond_membership_origin(&b.left), self.cond_membership_origin(&b.right)])
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => self.cond_membership_origin(&u.expr),
            Expr::Paren(p) => self.cond_membership_origin(&p.expr),
            Expr::Group(g) => self.cond_membership_origin(&g.expr),
            other => membership_origin(self.origin(other)),
        }
    }
    fn check_if_let_raw_absence(&mut self, cond: &Expr, else_branch: Option<&Expr>) {
        match cond {
            Expr::Let(l) => {
                let lo = self.origin(&l.expr);
                if lo.raw && lo.membership {
                    if !is_some_pattern(&l.pat, &self.names) {
                        self.issue("raw absence through if-let pattern requires CompleteSet");
                    }
                    if else_branch.is_some_and(|e| !is_literal_false(e)) {
                        self.issue("raw absence through if-let else requires CompleteSet");
                    }
                }
            }
            Expr::Binary(b) if matches!(b.op, BinOp::And(_) | BinOp::Or(_)) => {
                self.check_if_let_raw_absence(&b.left, else_branch);
                self.check_if_let_raw_absence(&b.right, else_branch);
            }
            Expr::Paren(p) => self.check_if_let_raw_absence(&p.expr, else_branch),
            Expr::Group(g) => self.check_if_let_raw_absence(&g.expr, else_branch),
            _ => {}
        }
    }
    fn bind(&mut self, pat: &Pat, origin: Origin) {
        match pat {
            Pat::Ident(p) => {
                let name = ident(&p.ident);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.entry(name.clone()).or_insert_with(|| self.bindings.get(&name).cloned());
                }
                self.bindings.insert(name, origin);
            }
            Pat::Type(p) => self.bind(&p.pat, origin),
            Pat::Paren(p) => self.bind(&p.pat, origin),
            Pat::Reference(p) => self.bind(&p.pat, origin),
            Pat::Tuple(p) => {
                for p in &p.elems {
                    self.bind(p, origin.clone());
                }
            }
            Pat::Slice(p) => {
                for p in &p.elems {
                    self.bind(p, origin.clone());
                }
            }
            Pat::TupleStruct(p) => {
                let mut payload = origin;
                if matches!(last(&self.names.resolve(&tokens(&p.path))), "One" | "Some" | "Unknown" | "Ambiguous") {
                    // Extracting a proven payload removes the Option/Resolution query tag.
                    payload.outcome = false;
                    payload.membership = false;
                }
                for p in &p.elems {
                    self.bind(p, payload.clone());
                }
            }
            _ => {} // Unsupported named patterns are rejected by syntax recognition.
        }
    }
    fn predicate_call_name(&self, func: &Expr) -> Option<String> {
        let unwrapped = unwrap_receiver(func);
        if let Expr::Path(p) = unwrapped {
            if let Some(bound) = self.bindings.get(&tokens(p)) {
                return bound.predicate_callable.clone();
            }
            let path = self.path(p);
            let name = last(&path);
            return ((path.contains("::") || p.qself.is_some()) && is_modeled_predicate_name(name)).then(|| name.into());
        }
        self.origin(unwrapped).predicate_callable
    }
    fn origin(&self, expr: &Expr) -> Origin {
        match expr {
            Expr::Path(p) => {
                let path = self.path(p);
                if let Some(value) = self.bindings.get(&tokens(p)) {
                    return value.clone();
                }
                let name = last(&path);
                let qualified = path.contains("::") || p.qself.is_some();
                let predicate_callable = (qualified && is_modeled_predicate_name(name)).then(|| name.into());
                Origin {
                    callable: (lookup(name) || (accessor(name) && qualified) || name == "canonical").then(|| name.into()),
                    predicate_callable,
                    ..Origin::default()
                }
            }
            Expr::Closure(cl) => {
                let mut nested = self.clone();
                for input in &cl.inputs {
                    let origin = match input {
                        Pat::Type(p) => Origin {
                            raw: raw_type(&self.names.resolve(&tokens(&p.ty))),
                            outcome: resolution_type(&self.names.resolve(&tokens(&p.ty))),
                            limits: self.names.resolve(&tokens(&p.ty)).split_whitespace().last() == Some("Limits"),
                            ..Origin::default()
                        },
                        _ => Origin::default(),
                    };
                    nested.bind(input, origin);
                }
                let mut return_origins = vec![nested.origin(&cl.body)];
                nested.collect_return_origins(&cl.body, &mut return_origins);
                let body_origin = nested.merge_origins(return_origins);
                let effects = scan_branch_effects_expr(&cl.body);
                Origin {
                    closure_return: Some(Box::new(body_origin)),
                    has_mutation: effects.found_non_true_assign,
                    has_conditional_mutation: effects.found_conditional_non_true_assign,
                    mutates_true: effects.assigned_true,
                    ..Origin::default()
                }
            }
            Expr::Call(c) => {
                let func_origin = self.origin(&c.func);
                let name = func_origin.callable;
                match name.as_deref() {
                    Some("prefix") => Origin { prefix: true, ..Origin::default() },
                    Some(n) if lookup(n) => Origin { outcome: true, ..Origin::default() },
                    _ => {
                        let mut value = self.merge_origins(c.args.iter().map(|arg| self.origin(arg)));
                        if let Some(ret) = func_origin.closure_return {
                            value = self.merge_origins([value, *ret]);
                        }
                        if let Some(call_name) = self.predicate_call_name(&c.func) {
                            let name = call_name.as_str();
                            if matches!(
                                name,
                                "contains"
                                    | "contains_key"
                                    | "get"
                                    | "get_key_value"
                                    | "get_mut"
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
                                value.membership |= value.prefix || value.raw;
                            }
                            if matches!(name, "filter" | "filter_map" | "skip_while" | "take_while") {
                                value.filtered |= value.prefix || value.raw;
                            }
                            if matches!(name, "count" | "len") {
                                value.filtered_count |= value.filtered || value.membership;
                            }
                            if matches!(name, "contains" | "contains_key" | "any" | "all" | "fold" | "try_fold" | "rfold" | "try_rfold") {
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
                            if matches!(name, "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "cmp" | "partial_cmp" | "bitxor" | "bitand" | "bitor")
                                && (value.filtered_count || value.membership)
                            {
                                value.membership = true;
                                value.bool_membership = true;
                            }
                            if matches!(name, "contains" | "contains_key")
                                && let Some(recv_arg) = c.args.first()
                                && self.origin(recv_arg).raw
                            {
                                value.raw_contains_recv = Some(receiver_name(recv_arg));
                            }
                        }
                        value
                    }
                }
            }
            Expr::Tuple(t) => self.merge_origins(t.elems.iter().map(|e| self.origin(e))),
            Expr::Array(t) => self.merge_origins(t.elems.iter().map(|e| self.origin(e))),
            Expr::Index(i) => self.origin(&i.expr),
            Expr::Block(b) => self.block_origin(&b.block),
            Expr::If(i) => self.merge_origins([
                self.cond_membership_origin(&i.cond),
                self.block_origin(&i.then_branch),
                i.else_branch.as_ref().map(|(_, e)| self.origin(e)).unwrap_or_default(),
            ]),
            Expr::Match(m) => self.merge_origins(
                std::iter::once(membership_origin(self.origin(&m.expr)))
                    .chain(m.arms.iter().filter_map(|a| a.guard.as_ref().map(|(_, g)| self.cond_membership_origin(g))))
                    .chain(m.arms.iter().map(|a| self.origin(&a.body))),
            ),
            Expr::Binary(b)
                if matches!(
                    b.op,
                    BinOp::Eq(_) | BinOp::Ne(_) | BinOp::Lt(_) | BinOp::Le(_) | BinOp::Gt(_) | BinOp::Ge(_) | BinOp::And(_) | BinOp::Or(_)
                ) =>
            {
                let lo = self.origin(&b.left);
                let ro = self.origin(&b.right);
                let mut merged = self.merge_origins([membership_origin(lo.clone()), membership_origin(ro.clone())]);
                if (lo.filtered_count && (lo.raw || lo.prefix)) || (ro.filtered_count && (ro.raw || ro.prefix)) {
                    merged.raw |= lo.raw || ro.raw;
                    merged.prefix |= lo.prefix || ro.prefix;
                    merged.membership = true;
                    merged.bool_membership = true;
                }
                merged
            }
            Expr::Reference(r) => self.origin(&r.expr),
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => self.origin(&u.expr),
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => membership_origin(self.origin(&u.expr)),
            Expr::Macro(m) if last(&tokens(&m.mac.path)) == "matches" => syn::parse2::<MatchInput>(m.mac.tokens.clone())
                .map(|parsed| {
                    self.merge_origins([
                        membership_origin(self.origin(&parsed.expr)),
                        parsed.guard.as_ref().map(|g| self.cond_membership_origin(g)).unwrap_or_default(),
                    ])
                })
                .unwrap_or_default(),
            Expr::Cast(c) => self.origin(&c.expr),
            Expr::Try(t) => self.origin(&t.expr),
            Expr::Paren(p) => self.origin(&p.expr),
            Expr::Group(g) => self.origin(&g.expr),
            Expr::Field(f) => self.origin(&f.base),
            Expr::MethodCall(m) => {
                let origin = self.origin(&m.receiver);
                match ident(&m.method).as_str() {
                    "prefix" => Origin { prefix: true, ..Origin::default() },
                    "into_complete_set" | "is_complete" | "missing" => Origin::default(),
                    "contains" | "contains_key" => Origin {
                        membership: origin.prefix || origin.raw,
                        bool_membership: origin.prefix || origin.raw,
                        raw_contains_recv: origin.raw.then(|| receiver_name(&m.receiver)),
                        ..origin
                    },
                    "any" | "all" | "fold" | "try_fold" | "rfold" | "try_rfold" => {
                        Origin { membership: origin.prefix || origin.raw, bool_membership: origin.prefix || origin.raw, ..origin }
                    }
                    "is_none" | "is_none_or" | "is_some" | "is_some_and" | "is_err" | "is_err_and" | "is_ok" | "is_ok_and" | "is_empty"
                    | "map_or" | "map_or_else" | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default" | "not" => {
                        Origin { membership: origin.membership, bool_membership: origin.membership, ..origin }
                    }
                    "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "cmp" | "partial_cmp" | "bitxor" | "bitand" | "bitor" => {
                        let merged = self.merge_origins(std::iter::once(origin).chain(m.args.iter().map(|a| self.origin(a))));
                        if merged.filtered_count || merged.membership {
                            Origin { membership: merged.prefix || merged.raw, bool_membership: merged.prefix || merged.raw, ..merged }
                        } else {
                            merged
                        }
                    }
                    "get" | "get_key_value" | "get_mut" | "take" | "find" | "rfind" | "find_map" | "position" | "rposition" | "next"
                    | "next_back" | "last" | "nth" | "nth_back" | "peek" | "peek_mut" | "next_if" | "next_if_eq" | "reduce" | "try_reduce"
                    | "try_find" | "min" | "max" | "min_by" | "max_by" | "min_by_key" | "max_by_key" => {
                        Origin { membership: origin.prefix || origin.raw, bool_membership: false, ..origin }
                    }
                    "filter" | "filter_map" | "skip_while" | "take_while" => Origin { filtered: origin.prefix || origin.raw, ..origin },
                    "count" | "len" => Origin { filtered_count: origin.filtered || origin.membership, ..origin },
                    _ => origin,
                }
            }
            _ => Origin::default(),
        }
    }
    fn collect_return_origins(&self, expr: &Expr, out: &mut Vec<Origin>) {
        match expr {
            Expr::Closure(_) => {}
            Expr::Return(r) => {
                if let Some(e) = &r.expr {
                    out.push(self.origin(e));
                    self.collect_return_origins(e, out);
                }
            }
            Expr::Break(b) => {
                if let Some(e) = &b.expr {
                    out.push(self.origin(e));
                    self.collect_return_origins(e, out);
                }
            }
            Expr::Block(b) => {
                let mut nested = self.clone();
                for stmt in &b.block.stmts {
                    match stmt {
                        Stmt::Local(local) => {
                            if let Some(init) = &local.init {
                                nested.collect_return_origins(&init.expr, out);
                                nested.bind(&local.pat, nested.origin(&init.expr));
                            }
                        }
                        Stmt::Expr(e, _) => nested.collect_return_origins(e, out),
                        _ => {}
                    }
                }
            }
            Expr::If(i) => {
                self.collect_return_origins(&i.cond, out);
                let blk = Expr::Block(syn::ExprBlock { attrs: vec![], label: None, block: i.then_branch.clone() });
                self.collect_return_origins(&blk, out);
                if let Some((_, e)) = &i.else_branch {
                    self.collect_return_origins(e, out);
                }
            }
            Expr::Match(m) => {
                self.collect_return_origins(&m.expr, out);
                for arm in &m.arms {
                    if let Some((_, g)) = &arm.guard {
                        self.collect_return_origins(g, out);
                    }
                    self.collect_return_origins(&arm.body, out);
                }
            }
            Expr::Loop(l) => {
                let blk = Expr::Block(syn::ExprBlock { attrs: vec![], label: None, block: l.body.clone() });
                self.collect_return_origins(&blk, out);
            }
            Expr::While(w) => {
                self.collect_return_origins(&w.cond, out);
                let blk = Expr::Block(syn::ExprBlock { attrs: vec![], label: None, block: w.body.clone() });
                self.collect_return_origins(&blk, out);
            }
            Expr::ForLoop(f) => {
                self.collect_return_origins(&f.expr, out);
                let blk = Expr::Block(syn::ExprBlock { attrs: vec![], label: None, block: f.body.clone() });
                self.collect_return_origins(&blk, out);
            }
            Expr::Paren(p) => self.collect_return_origins(&p.expr, out),
            Expr::Group(g) => self.collect_return_origins(&g.expr, out),
            _ => {
                let mut rets = vec![];
                collect_explicit_returns(expr, &mut rets);
                for r in rets {
                    out.push(self.origin(r));
                }
            }
        }
    }
    fn block_origin(&self, block: &Block) -> Origin {
        let mut nested = self.clone();
        let mut results = vec![];
        for stmt in &block.stmts {
            match stmt {
                Stmt::Local(local) => {
                    if let Some(init) = &local.init {
                        nested.collect_return_origins(&init.expr, &mut results);
                        nested.bind(&local.pat, nested.origin(&init.expr));
                    }
                }
                Stmt::Expr(e, _) => nested.collect_return_origins(e, &mut results),
                _ => {}
            }
        }
        if let Some(Stmt::Expr(e, None)) = block.stmts.last() {
            results.push(nested.origin(e));
        }
        nested.merge_origins(results)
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
    fn negative_expr(&mut self, expr: &Expr, negative: bool) {
        let old = self.negative;
        self.negative = negative;
        self.visit_expr(expr);
        self.negative = old;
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
                        && (tokens(&m.pat) == "true"
                            || matches!(&m.pat, Pat::TupleStruct(p) if last(&self.names.resolve(&tokens(&p.path))) == "Some"));
                    let negative = !positive_pat && (expr_origin.membership || expr_origin.filtered_count);
                    if self.returns_absence
                        && (self.negative || negative)
                        && expr_origin.raw
                        && (expr_origin.membership || expr_origin.filtered_count)
                    {
                        self.issue("raw absence through matches! requires completeness-carrying evidence");
                    }
                    self.negative_expr(&m.expr, self.negative || negative);
                    if let Some(g) = m.guard {
                        let go = self.cond_membership_origin(&g);
                        if self.returns_absence && self.negative && go.raw && go.membership {
                            self.issue("raw absence through guarded matches! requires completeness-carrying evidence");
                        }
                        if self.returns_absence {
                            self.check_if_let_raw_absence(&g, None);
                        }
                        self.visit_expr(&g);
                    }
                }
            }
            "format" | "debug_assert" => {
                if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(mac.tokens.clone()) {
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
            _ => visit::visit_stmt(self, stmt),
        }
    }
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        let file = File { shebang: None, attrs: vec![], items: vec![Item::Use(item.clone())] };
        self.names.aliases.extend(Names::from_file(&file).aliases);
    }
    fn visit_item_type(&mut self, item: &'ast ItemType) {
        self.names.aliases.insert(ident(&item.ident), tokens(&item.ty));
    }

    fn visit_block(&mut self, block: &'ast Block) {
        let names = self.names.clone();
        self.scopes.push(HashMap::new());
        visit::visit_block(self, block);
        if let Some(declared) = self.scopes.pop() {
            for (name, previous) in declared {
                if let Some(origin) = previous {
                    self.bindings.insert(name, origin);
                } else {
                    self.bindings.remove(&name);
                }
            }
        }
        self.names = names;
    }
    fn visit_local(&mut self, local: &'ast Local) {
        if let Some(init) = &local.init {
            if matches!(&local.pat, Pat::Ident(p) if matches!(ident(&p.ident).as_str(), "entries_truncated" | "unknown_unreadable")) {
                self.state_predicates.push(format!("producer {} = {}", tokens(&local.pat), tokens(&init.expr)));
            }
            let callable = self.origin(&init.expr).callable.is_some();
            if callable {
                self.callable_context += 1;
            }
            self.visit_expr(&init.expr);
            if callable {
                self.callable_context -= 1;
            }
            self.bind(&local.pat, self.origin(&init.expr));
            if let Some((_, diverge)) = &init.diverge {
                let init_origin = self.origin(&init.expr);
                if init_origin.outcome {
                    self.pattern(&local.pat, false, true);
                }
                if init_origin.prefix && init_origin.membership {
                    self.issue("negative retained-prefix membership through let-else requires CompleteSet");
                }
                if self.returns_bool
                    && init_origin.raw
                    && init_origin.membership
                    && (!is_some_pattern(&local.pat, &self.names) || !is_return_literal_false(diverge))
                {
                    self.issue("raw absence through let-else requires CompleteSet");
                }
                self.visit_expr(diverge);
            }
        } else {
            self.bind(&local.pat, Origin::default());
        }
    }
    fn visit_expr(&mut self, expr: &'ast Expr) {
        let state_root = self.state_depth == 0
            && matches!(expr, Expr::Binary(_) | Expr::Unary(_) | Expr::Field(_) | Expr::Path(_) | Expr::Assign(_))
            && tokens(expr)
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|w| matches!(w, "entries_truncated" | "identity_incomplete" | "unknown_unreadable"));
        if state_root {
            self.state_predicates.push(tokens(expr));
            self.state_depth += 1;
        }
        let origin_here = self.origin(expr);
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
                if self.origin(&c.func).outcome || c.args.iter().any(|arg| self.origin(arg).outcome) {
                    self.issue(
                        "absence polarity: package Resolution must be matched or locally bound; unmodeled callable/argument flow is forbidden",
                    );
                }
                if self.negative && c.args.iter().any(|arg| self.origin(arg).prefix) {
                    self.issue("unmodeled negative retained-prefix call requires CompleteSet");
                }
                if let Some(name) = self.origin(&c.func).callable {
                    if lookup(&name) {
                        self.calls.push(name);
                    } else if accessor(&name) {
                        self.accessors.push(name);
                    } else if name == "canonical"
                        && !(self.file == "package.rs" && matches!(self.function.as_str(), "load" | "glossary_part" | "canonical_entry"))
                    {
                        self.issue("canonical is an internal presence-only helper; calls outside the contracted package lookup/assembly implementations are forbidden");
                    }
                }
                if let Expr::Path(p) = c.func.as_ref()
                    && last(&self.path(p)) == "discovered"
                {
                    if (self.file != "package.rs" || self.function != "load")
                        && matches!(c.args.iter().nth(1), Some(Expr::Lit(ExprLit {lit: Lit::Bool(b), ..})) if b.value)
                    {
                        self.issue("literal true is not package completeness evidence");
                    }
                    if self.file == "package.rs" && lookup(&self.function) {
                        let complete = c.args.iter().nth(1).map(tokens).unwrap_or_default();
                        if complete != "! pkg . entries_truncated && ! pkg . identity_incomplete" {
                            self.issue("lookup discovered completeness must consult both package entry-loss states");
                        }
                    }
                }
                self.callable_context += 1;
                self.visit_expr(&c.func);
                self.callable_context -= 1;
                let mut negating_call = false;
                let mut call_taint_after_visit: Vec<String> = vec![];
                let modeled_call_name = self.predicate_call_name(&c.func);
                if let Some(call_name) = &modeled_call_name
                    && let Some(recv_arg) = c.args.first()
                {
                    let name = call_name.as_str();
                    if name == "not" {
                        negating_call = true;
                    }
                    let origin = self.origin(recv_arg);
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
                            || (self.negative
                                && matches!(
                                    name,
                                    "map_or"
                                        | "map_or_else"
                                        | "unwrap_or"
                                        | "unwrap_or_else"
                                        | "unwrap_or_default"
                                        | "fold"
                                        | "try_fold"
                                        | "rfold"
                                        | "try_rfold"
                                ))
                            || (matches!(name, "map_or" | "unwrap_or" | "fold" | "try_fold" | "rfold" | "try_rfold")
                                && c.args.iter().nth(1).is_some_and(|a| !is_literal_false(a)))
                            || (matches!(name, "map_or_else" | "unwrap_or_else")
                                && c.args.iter().nth(1).is_some_and(|a| !is_false_returning_closure(a))));
                    let cmp_or_bit = matches!(name, "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "cmp" | "partial_cmp" | "bitxor" | "bitand" | "bitor");
                    let merged_cmp = if cmp_or_bit { self.merge_origins(c.args.iter().map(|a| self.origin(a))) } else { origin.clone() };
                    let raw_count_cmp_absence = cmp_or_bit && merged_cmp.raw && (merged_cmp.filtered_count || merged_cmp.membership);
                    if cmp_or_bit && merged_cmp.prefix && merged_cmp.membership {
                        self.issue("negative retained-prefix membership requires CompleteSet, regardless of contract or local binding");
                    }
                    if self.returns_absence
                        && (raw_count_cmp_absence
                            || (origin.raw
                                && ((self.negative
                                    && matches!(name, "any" | "contains" | "contains_key" | "is_some" | "is_some_and" | "is_ok" | "is_ok_and"))
                                    || matches!(name, "is_none" | "all")
                                    || (matches!(name, "is_none_or" | "is_err" | "is_err_and" | "not")
                                        && (origin.membership || origin.filtered_count))
                                    || (name == "is_empty" && (origin.membership || origin.filtered))
                                    || raw_option_fallback_absence)))
                        && !(self.file == "package.rs" && self.function == "canonical")
                    {
                        self.issue(
                            "raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness",
                        );
                    }
                    if self.returns_bool
                        && origin.raw
                        && (matches!(name, "try_for_each" | "try_fold" | "try_rfold" | "try_reduce")
                            || (matches!(name, "fold" | "rfold") && (self.negative || c.args.iter().nth(1).is_some_and(|a| !is_literal_false(a)))))
                    {
                        self.issue(
                            "raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness",
                        );
                    }
                    if self.returns_bool
                        && origin.raw
                        && (origin.membership || origin.filtered || is_direct_raw_iter(recv_arg))
                        && matches!(
                            name,
                            "for_each"
                                | "try_for_each"
                                | "inspect"
                                | "fold"
                                | "try_fold"
                                | "rfold"
                                | "try_rfold"
                                | "map"
                                | "and_then"
                                | "then"
                                | "map_or"
                                | "map_or_else"
                                | "is_some_and"
                                | "is_none_or"
                                | "is_ok_and"
                                | "is_err_and"
                                | "filter"
                                | "filter_map"
                                | "flat_map"
                                | "any"
                                | "all"
                                | "find"
                                | "find_map"
                                | "position"
                                | "rposition"
                                | "reduce"
                                | "try_reduce"
                        )
                    {
                        let filtered_or_lookup = origin.membership || origin.filtered;
                        for cb in c.args.iter().skip(1) {
                            let effects = scan_branch_effects_expr(cb);
                            let cb_origin = self.origin(cb);
                            if if filtered_or_lookup {
                                effects.found_non_true_assign || cb_origin.has_mutation
                            } else {
                                effects.found_conditional_non_true_assign || cb_origin.has_conditional_mutation
                            } {
                                self.issue("raw absence through conditional assignment requires CompleteSet");
                            }
                            if matches!(name, "for_each" | "inspect")
                                && !matches!(unwrap_receiver(cb), Expr::Closure(_))
                                && cb_origin.closure_return.is_none()
                                && !cb_origin.has_mutation
                                && cb_origin.mutates_true.is_empty()
                            {
                                self.issue("unmodeled callback effect on raw collection requires CompleteSet");
                            }
                            call_taint_after_visit.extend(effects.assigned_true);
                            call_taint_after_visit.extend(cb_origin.mutates_true);
                        }
                    }
                }
                if self.negative
                    && self.returns_absence
                    && self.origin(&c.func).closure_return.as_deref().is_some_and(|r| r.raw && (r.membership || r.filtered_count))
                {
                    self.issue(
                        "raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness",
                    );
                }
                for arg in &c.args {
                    let origin = self.origin(arg);
                    if origin.prefix && origin.membership {
                        self.issue("unmodeled retained-membership callable flow requires CompleteSet");
                    }
                    if self.returns_bool
                        && modeled_call_name.is_none()
                        && origin.raw
                        && (origin.membership || origin.filtered || origin.filtered_count)
                    {
                        self.issue("unmodeled raw-membership callable flow requires CompleteSet");
                    }
                    if negating_call {
                        self.negative_expr(arg, true);
                    } else {
                        self.visit_expr(arg);
                    }
                }
                for name in call_taint_after_visit {
                    if let Some(existing) = self.bindings.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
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
                        || (self.negative
                            && matches!(
                                method.as_str(),
                                "map_or"
                                    | "map_or_else"
                                    | "unwrap_or"
                                    | "unwrap_or_else"
                                    | "unwrap_or_default"
                                    | "fold"
                                    | "try_fold"
                                    | "rfold"
                                    | "try_rfold"
                            ))
                        || (matches!(method.as_str(), "map_or" | "unwrap_or" | "fold" | "try_fold" | "rfold" | "try_rfold")
                            && m.args.first().is_some_and(|a| !is_literal_false(a)))
                        || (matches!(method.as_str(), "map_or_else" | "unwrap_or_else")
                            && m.args.first().is_some_and(|a| !is_false_returning_closure(a))));
                let cmp_or_bit =
                    matches!(method.as_str(), "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "cmp" | "partial_cmp" | "bitxor" | "bitand" | "bitor");
                let merged_cmp = if cmp_or_bit {
                    self.merge_origins(std::iter::once(origin.clone()).chain(m.args.iter().map(|a| self.origin(a))))
                } else {
                    origin.clone()
                };
                if cmp_or_bit && merged_cmp.prefix && merged_cmp.membership {
                    self.issue("negative retained-prefix membership requires CompleteSet, regardless of contract or local binding");
                }
                let raw_count_cmp_absence = cmp_or_bit && merged_cmp.raw && (merged_cmp.filtered_count || merged_cmp.membership);
                let raw_fold_absence = self.returns_bool
                    && (matches!(method.as_str(), "try_for_each" | "try_fold" | "try_rfold" | "try_reduce")
                        || (matches!(method.as_str(), "fold" | "rfold") && (self.negative || m.args.first().is_some_and(|a| !is_literal_false(a)))));
                if self.returns_absence
                    && (raw_count_cmp_absence
                        || (origin.raw
                            && ((self.negative
                                && matches!(
                                    method.as_str(),
                                    "any" | "contains" | "contains_key" | "is_some" | "is_some_and" | "is_ok" | "is_ok_and"
                                ))
                                || matches!(method.as_str(), "is_none" | "all")
                                || (matches!(method.as_str(), "is_none_or" | "is_err" | "is_err_and" | "not")
                                    && (origin.membership || origin.filtered_count))
                                || (method == "is_empty" && (origin.membership || origin.filtered))
                                || raw_option_fallback_absence
                                || raw_fold_absence)))
                    && !(self.file == "package.rs" && self.function == "canonical")
                    && !(self.file == "lib.rs"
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
                let mut method_taint_after_visit: Vec<String> = vec![];
                if self.returns_bool
                    && origin.raw
                    && (origin.membership || origin.filtered || is_direct_raw_iter(&m.receiver))
                    && matches!(
                        method.as_str(),
                        "for_each"
                            | "try_for_each"
                            | "inspect"
                            | "fold"
                            | "try_fold"
                            | "rfold"
                            | "try_rfold"
                            | "map"
                            | "and_then"
                            | "then"
                            | "map_or"
                            | "map_or_else"
                            | "is_some_and"
                            | "is_none_or"
                            | "is_ok_and"
                            | "is_err_and"
                            | "filter"
                            | "filter_map"
                            | "flat_map"
                            | "any"
                            | "all"
                            | "find"
                            | "find_map"
                            | "position"
                            | "rposition"
                            | "reduce"
                            | "try_reduce"
                    )
                {
                    let filtered_or_lookup = origin.membership || origin.filtered;
                    for arg in &m.args {
                        let effects = scan_branch_effects_expr(arg);
                        let arg_origin = self.origin(arg);
                        if if filtered_or_lookup {
                            effects.found_non_true_assign || arg_origin.has_mutation
                        } else {
                            effects.found_conditional_non_true_assign || arg_origin.has_conditional_mutation
                        } {
                            self.issue("raw absence through conditional assignment requires CompleteSet");
                        }
                        if matches!(method.as_str(), "for_each" | "inspect")
                            && !matches!(unwrap_receiver(arg), Expr::Closure(_))
                            && arg_origin.closure_return.is_none()
                            && !arg_origin.has_mutation
                            && arg_origin.mutates_true.is_empty()
                        {
                            self.issue("unmodeled callback effect on raw collection requires CompleteSet");
                        }
                        method_taint_after_visit.extend(effects.assigned_true);
                        method_taint_after_visit.extend(arg_origin.mutates_true);
                    }
                }
                if method == "not" {
                    self.negative_expr(&m.receiver, true);
                    for arg in &m.args {
                        self.visit_expr(arg);
                    }
                } else {
                    visit::visit_expr(self, expr);
                }
                for name in method_taint_after_visit {
                    if let Some(existing) = self.bindings.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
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
                let m_origin = self.origin(&m.expr);
                if m_origin.prefix && m_origin.membership {
                    self.issue("boolean membership match on retained prefix requires CompleteSet");
                }
                let mut match_taint_after_visit: Vec<String> = vec![];
                if self.returns_absence {
                    let is_raw_lookup_match = m_origin.raw
                        && m_origin.membership
                        && !(self.file == "lib.rs"
                            && self.function == "check_commentex"
                            && tokens(&m.expr) == "roles . get (& e . name . to_ascii_lowercase ())");
                    if m_origin.raw && (m_origin.bool_membership || m_origin.filtered_count) {
                        self.issue("boolean membership match on raw collection requires CompleteSet");
                    } else if is_raw_lookup_match {
                        if self.negative || m.arms.iter().any(|a| !is_some_pattern(&a.pat, &self.names) && !is_literal_false(&a.body)) {
                            self.issue("absence match on raw collection lookup requires CompleteSet");
                        }
                        if self.returns_bool {
                            for arm in &m.arms {
                                for sub in std::iter::once(arm.body.as_ref()).chain(arm.guard.as_ref().map(|(_, g)| g.as_ref())) {
                                    let effects = scan_branch_effects_expr(sub);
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
                    for arm in &m.arms {
                        if let Some((_, g)) = &arm.guard {
                            self.check_if_let_raw_absence(g, None);
                        }
                    }
                    let has_raw_guard = m.arms.iter().any(|a| {
                        a.guard.as_ref().is_some_and(|(_, g)| {
                            let go = self.cond_membership_origin(g);
                            go.raw && go.membership
                        })
                    });
                    if has_raw_guard {
                        if self.negative || m.arms.iter().any(|a| a.guard.is_none() && !is_literal_false(&a.body)) {
                            self.issue("guarded membership match on raw collection requires CompleteSet");
                        }
                        if self.returns_bool {
                            for arm in &m.arms {
                                for sub in std::iter::once(arm.body.as_ref()).chain(arm.guard.as_ref().map(|(_, g)| g.as_ref())) {
                                    let effects = scan_branch_effects_expr(sub);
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
                visit::visit_expr(self, expr);
                for name in match_taint_after_visit {
                    if let Some(existing) = self.bindings.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                    }
                }
            }
            Expr::ForLoop(f) => {
                let iter_origin = self.origin(&f.expr);
                let mut taint_after_visit: Vec<String> = vec![];
                let filtered_or_lookup = iter_origin.membership || iter_origin.filtered;
                if self.returns_bool
                    && iter_origin.raw
                    && (filtered_or_lookup || is_direct_raw_iter(&f.expr))
                    && !(self.file == "package.rs"
                        && matches!(
                            self.function.as_str(),
                            "could_be" | "established" | "directory_matches_reader" | "competing_footers_unreachable"
                        ))
                {
                    let effects = scan_branch_effects_block(&f.body);
                    if effects.found_return {
                        self.issue("raw absence through early return requires CompleteSet");
                    }
                    if if filtered_or_lookup { effects.found_non_true_assign } else { effects.found_conditional_non_true_assign } {
                        self.issue("raw absence through conditional assignment requires CompleteSet");
                    }
                    taint_after_visit = effects.assigned_true;
                }
                visit::visit_expr(self, expr);
                for name in taint_after_visit {
                    if let Some(existing) = self.bindings.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                    }
                }
            }
            Expr::While(w) => {
                let cond_mem = self.cond_membership_origin(&w.cond);
                let mut taint_after_visit: Vec<String> = vec![];
                if self.returns_absence {
                    self.check_if_let_raw_absence(&w.cond, None);
                    if self.returns_bool && cond_mem.raw && cond_mem.membership {
                        let effects = scan_branch_effects_block(&w.body);
                        if effects.found_return {
                            self.issue("raw absence through early return requires CompleteSet");
                        }
                        if effects.found_non_true_assign {
                            self.issue("raw absence through conditional assignment requires CompleteSet");
                        }
                        taint_after_visit = effects.assigned_true;
                    }
                }
                visit::visit_expr(self, expr);
                for name in taint_after_visit {
                    if let Some(existing) = self.bindings.get_mut(&name) {
                        existing.raw = true;
                        existing.membership = true;
                        existing.bool_membership = true;
                    }
                }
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
                let mut taint_after_visit: Vec<String> = vec![];
                if self.returns_absence {
                    self.check_if_let_raw_absence(&i.cond, i.else_branch.as_ref().map(|(_, e)| e.as_ref()));
                    if self.returns_bool
                        && cond_mem.raw
                        && cond_mem.membership
                        && !(self.file == "package.rs" && matches!(self.function.as_str(), "could_be" | "established"))
                    {
                        let effects = scan_branch_effects_block(&i.then_branch);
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
                visit::visit_expr(self, expr);
                for name in taint_after_visit {
                    if let Some(existing) = self.bindings.get_mut(&name) {
                        existing.raw |= cond_mem.raw;
                        existing.membership |= cond_mem.membership;
                        existing.bool_membership |= cond_mem.bool_membership;
                    }
                }
            }
            Expr::Let(l) => {
                if self.origin(&l.expr).outcome {
                    self.pattern(&l.pat, false, true);
                }
                visit::visit_expr(self, expr);
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => self.negative_expr(&u.expr, true),
            Expr::Binary(b) => {
                let is_int = |e: &Expr, want: u64| match unwrap_receiver(e) {
                    Expr::Lit(ExprLit { lit: Lit::Int(i), .. }) => i.base10_parse::<u64>().ok() == Some(want),
                    _ => false,
                };
                if self.returns_absence {
                    let lo = self.origin(&b.left);
                    let ro = self.origin(&b.right);
                    let left_fc = lo.raw && lo.filtered_count;
                    let right_fc = ro.raw && ro.filtered_count;
                    if left_fc || right_fc {
                        let positive_presence_cmp = !self.negative
                            && ((left_fc
                                && ((matches!(b.op, BinOp::Gt(_) | BinOp::Ne(_)) && is_int(&b.right, 0))
                                    || (matches!(b.op, BinOp::Ge(_) | BinOp::Eq(_) | BinOp::Gt(_)) && is_int(&b.right, 1))))
                                || (right_fc
                                    && ((matches!(b.op, BinOp::Lt(_) | BinOp::Ne(_)) && is_int(&b.left, 0))
                                        || (matches!(b.op, BinOp::Le(_) | BinOp::Eq(_) | BinOp::Lt(_)) && is_int(&b.left, 1)))));
                        if !positive_presence_cmp {
                            self.issue("raw absence through filtered iterator count requires CompleteSet");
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
                if let Some(value) = value {
                    let negative = (matches!(b.op, BinOp::Eq(_)) && !value) || (matches!(b.op, BinOp::Ne(_)) && value);
                    if matches!(b.op, BinOp::Eq(_) | BinOp::Ne(_)) {
                        self.negative_expr(&b.left, self.negative || negative);
                        self.negative_expr(&b.right, self.negative || negative);
                    } else {
                        self.issue("unmodeled membership boolean transform requires CompleteSet");
                    }
                } else if (left_member || right_member) && !matches!(b.op, BinOp::And(_) | BinOp::Or(_)) {
                    self.issue("unmodeled membership boolean comparison requires CompleteSet");
                } else {
                    visit::visit_expr(self, expr);
                }
            }
            Expr::Closure(cl) => {
                let old_returns_absence = self.returns_absence;
                let old_returns_bool = self.returns_bool;
                let closure_absence = match &cl.output {
                    ReturnType::Type(_, _) => absence_return(&cl.output, &self.names, &self.self_type),
                    ReturnType::Default => true,
                };
                let closure_bool = match &cl.output {
                    ReturnType::Type(_, _) => bool_return(&cl.output, &self.names, &self.self_type),
                    ReturnType::Default => true,
                };
                self.returns_absence = old_returns_absence || closure_absence;
                self.returns_bool = old_returns_bool || closure_bool;
                self.scopes.push(HashMap::new());
                for input in &cl.inputs {
                    let origin = match input {
                        Pat::Type(p) => Origin {
                            raw: raw_type(&self.names.resolve(&tokens(&p.ty))),
                            outcome: resolution_type(&self.names.resolve(&tokens(&p.ty))),
                            limits: self.names.resolve(&tokens(&p.ty)).split_whitespace().last() == Some("Limits"),
                            ..Origin::default()
                        },
                        _ => Origin::default(),
                    };
                    self.bind(input, origin);
                }
                self.visit_expr(&cl.body);
                if let Some(declared) = self.scopes.pop() {
                    for (name, previous) in declared {
                        if let Some(origin) = previous {
                            self.bindings.insert(name, origin);
                        } else {
                            self.bindings.remove(&name);
                        }
                    }
                }
                self.returns_absence = old_returns_absence;
                self.returns_bool = old_returns_bool;
            }
            Expr::Macro(m) => self.visit_macro_tokens(&m.mac),
            Expr::Assign(a) => {
                if let Expr::Path(p) = a.left.as_ref() {
                    let old = self.origin(&a.left);
                    if old.prefix || old.outcome || old.callable.is_some() {
                        self.issue("reassignment of tracked observation/callable provenance is unsupported");
                    }
                    let next = self.origin(&a.right);
                    self.bindings.insert(
                        tokens(p),
                        Origin {
                            raw: old.raw || next.raw,
                            membership: old.membership || next.membership,
                            bool_membership: old.bool_membership || next.bool_membership,
                            filtered: old.filtered || next.filtered,
                            filtered_count: old.filtered_count || next.filtered_count,
                            closure_return: next.closure_return.or(old.closure_return),
                            has_mutation: old.has_mutation || next.has_mutation,
                            has_conditional_mutation: old.has_conditional_mutation || next.has_conditional_mutation,
                            mutates_true: old.mutates_true.into_iter().chain(next.mutates_true).collect(),
                            predicate_callable: next.predicate_callable.or(old.predicate_callable),
                            ..next
                        },
                    );
                }
                visit::visit_expr(self, expr);
            }
            _ => visit::visit_expr(self, expr),
        }
        if state_root {
            self.state_depth -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze_fn(code: &str) -> Vec<String> {
        let item: ItemFn = syn::parse_str(code).unwrap();
        let names = Names::default();
        let value = analyze(&item.sig, &item.block, &names, "package.rs", "");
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
            let value = analyze(&item.sig, &item.block, &names, "lib.rs", "");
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
        ] {
            let (_, issues) = analyze_lib(code);
            assert!(
                issues.iter().any(|i| i.contains("raw absence") || i.contains("raw-membership") || i.contains("raw collection")),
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
        ] {
            let (_, issues) = analyze_lib(code);
            assert!(issues.is_empty(), "{label}: positive presence closure must stay accepted: {issues:?}");
        }
    }
}
