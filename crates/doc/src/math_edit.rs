//! Editing inside an equation: caret positions, typing, inserting structures, deleting,
//! moving the caret, and Word-style build-up (typing `a/b` then a space makes a fraction) and
//! Math AutoCorrect (`\alpha` then a space makes α).
//!
//! A caret position is an argument — a path of (node index, child argument) from the equation's
//! top-level argument — and an offset in *units*: each character of a run is one unit, every
//! other node is one unit. All operations take any position and clamp it; none panics.

use serde::{Deserialize, Serialize};

use crate::math::{Arg, LimLoc, MAX_DEPTH, MNode, MRun, MScr, MSty, ScriptKind, has_number_mark, merge_runs, to_linear};

/// A caret position inside an equation.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MathPos {
    /// (node index, child argument index) from the top level down to the argument.
    #[serde(default)]
    pub path: Vec<(usize, usize)>,
    /// Units into that argument.
    #[serde(default)]
    pub off: usize,
}

impl MathPos {
    pub fn new(path: Vec<(usize, usize)>, off: usize) -> MathPos {
        MathPos { path, off }
    }
}

/// How newly typed text is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TypeStyle {
    /// Normal (non-math) text.
    pub nor: bool,
    /// Bold turned on or off for what is typed next; `None` continues the run at the caret.
    pub bold: Option<bool>,
}

/// Whether a math run is set bold (`m:sty` `b` or `bi`).
pub fn is_bold(r: &MRun) -> bool {
    matches!(r.sty, Some(MSty::Bold | MSty::BoldItalic))
}

/// How the math default style sets character `c` of `r`: `Some(true)` a slanted letter,
/// `Some(false)` an upright one (a capital Greek letter, a script or literal letter, or any
/// letter where the context sets letters upright, as a function name does), `None` not a letter.
fn default_slant(r: &MRun, c: char, upright: bool) -> Option<bool> {
    c.is_alphabetic().then(|| !upright && !r.lit && r.scr == MScr::Roman && !('\u{391}'..='\u{3A9}').contains(&c))
}

/// Whether letters in the math default style are set upright in child argument `i` of `n`,
/// given whether they are around `n`: a function name sets them upright, its argument and a
/// limit's limit slanted again; every other argument keeps its context.
fn child_upright(n: &MNode, i: usize, upright: bool) -> bool {
    match (n, i) {
        (MNode::Func { .. }, 0) => true,
        (MNode::Func { .. }, 1) | (MNode::Lim { .. }, 1) => false,
        _ => upright,
    }
}

/// Set a math run bold or not, keeping its italic as it was. A run in the math default style
/// becomes bold italic (`m:sty` `bi`, as Word writes it) when its letters are slanted and bold
/// (`b`) when they are upright (a capital Greek letter), and goes back to the default. A run
/// that mixes the two is set as its first letter is; [`bolded`] splits it first. Normal text is
/// upright unless it says italic.
pub fn set_bold(r: &mut MRun, on: bool) {
    set_bold_in(r, on, false);
}

/// [`set_bold`] for a run in a context that sets default-style letters upright or not. Bold on
/// follows the context, so a default-style letter the context sets upright stays upright. Bold
/// off of an upright bold run ignores it: there the run may have been plain (`sin`) or default
/// style, both upright in that context, and it goes back to plain unless its letters are upright
/// anyway. Bold off of a slanted bold run follows it: where the context sets letters upright the
/// run was italic before Bold, so it goes back to italic rather than to the upright default.
fn set_bold_in(r: &mut MRun, on: bool, upright: bool) {
    let ctx = upright && (on || r.sty == Some(MSty::BoldItalic));
    let slants: Vec<bool> = r.text.chars().filter_map(|c| default_slant(r, c, ctx)).collect();
    let any_slanted = slants.contains(&true);
    let any_upright = slants.contains(&false);
    r.sty = match (r.sty, on) {
        (Some(MSty::Plain), true) => Some(MSty::Bold),
        (None, true) if r.nor => Some(MSty::Bold),
        (None, true) if slants.first() == Some(&false) => Some(MSty::Bold),
        (None | Some(MSty::Italic), true) => Some(MSty::BoldItalic),
        // Upright bold on letters the default sets upright: back to the default.
        (Some(MSty::Bold), false) if !r.nor && !any_slanted => None,
        (Some(MSty::Bold), false) => Some(MSty::Plain),
        (Some(MSty::BoldItalic), false) if !r.nor && !any_upright => None,
        (Some(MSty::BoldItalic), false) => Some(MSty::Italic),
        (sty, _) => sty,
    };
}

/// `r` set bold or not by [`set_bold`], split first where it is in the math default style and
/// mixes slanted and upright letters (`xΓ`), so each part keeps its own italic.
pub fn bolded(r: MRun, on: bool) -> Vec<MRun> {
    bolded_in(r, on, false)
}

/// [`bolded`] for a run in a context that sets default-style letters upright or not.
fn bolded_in(r: MRun, on: bool, upright: bool) -> Vec<MRun> {
    let mut parts: Vec<(MRun, Option<bool>)> = Vec::new();
    if on && r.sty.is_none() && !r.nor {
        // Each part takes the run's properties but not its whole text.
        let template = MRun { text: String::new(), brk: None, ..r.clone() };
        for c in r.text.chars() {
            let s = default_slant(&r, c, upright);
            match parts.last_mut() {
                Some((p, ps)) if s.is_none() || ps.is_none() || *ps == s => {
                    p.text.push(c);
                    if ps.is_none() {
                        *ps = s;
                    }
                }
                _ => {
                    let mut p = template.clone();
                    p.text.push(c);
                    if parts.is_empty() {
                        p.brk = r.brk;
                    }
                    parts.push((p, s));
                }
            }
        }
    }
    let mut out: Vec<MRun> = if parts.len() > 1 { parts.into_iter().map(|(p, _)| p).collect() } else { vec![r] };
    for p in &mut out {
        set_bold_in(p, on, upright);
    }
    out
}

/// Whether letters in the math default style are set upright in the argument at `path`.
fn upright_at(root: &Arg, path: &[(usize, usize)]) -> bool {
    let mut a = root;
    let mut upright = false;
    for &(n, c) in path.iter().take(MAX_DEPTH) {
        let Some(node) = a.get(n) else { break };
        upright = child_upright(node, c, upright);
        let Some(ch) = child(node, c) else { break };
        a = ch;
    }
    upright
}

/// Set every run in `root`, at any depth, bold or not (see [`bolded`]).
pub fn set_bold_all(root: &mut Arg, on: bool) {
    fn go(a: &mut Arg, on: bool, upright: bool, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let mut out = Vec::with_capacity(a.len());
        for mut n in std::mem::take(a) {
            if let MNode::Run(r) = n {
                out.extend(bolded_in(r, on, upright).into_iter().map(MNode::Run));
                continue;
            }
            for c in 0..child_count(&n) {
                let up = child_upright(&n, c, upright);
                if let Some(ch) = child_mut(&mut n, c) {
                    go(ch, on, up, depth + 1);
                }
            }
            out.push(n);
        }
        *a = out;
    }
    go(root, on, false, 0);
    *root = merge_runs(std::mem::take(root));
}

/// Whether text typed at `pos` in `style` goes into a bold run: the run [`insert_text`] adds it
/// to (with `style.bold` unset, the one it continues).
pub fn typing_bold(root: &Arg, pos: &MathPos, style: TypeStyle) -> bool {
    if let Some(b) = style.bold {
        return b;
    }
    let pos = clamp(root, pos);
    let Some(a) = arg_at(root, &pos.path) else { return false };
    let run = |i: usize| match a.get(i) {
        Some(MNode::Run(r)) if compatible(r, style) => Some(r),
        _ => None,
    };
    let r = match locate(a, pos.off) {
        Loc::Inside(i, _) => run(i),
        Loc::Before(i) => i.checked_sub(1).and_then(run).or_else(|| run(i)),
    };
    r.is_some_and(is_bold)
}

/// Units in an argument.
pub fn units(a: &[MNode]) -> usize {
    a.iter().map(node_units).sum()
}

fn node_units(n: &MNode) -> usize {
    match n {
        MNode::Run(r) => r.text.chars().count(),
        _ => 1,
    }
}

/// Number of child arguments of a node.
pub fn child_count(n: &MNode) -> usize {
    match n {
        MNode::Run(_) => 0,
        MNode::Frac { .. } | MNode::Func { .. } | MNode::Lim { .. } => 2,
        MNode::Rad { .. } => 2,
        MNode::Script { .. } | MNode::Nary { .. } => 3,
        MNode::Delim { elems, .. } => elems.len(),
        MNode::EqArr { rows } => rows.len(),
        MNode::Matrix { rows, .. } => rows.iter().map(|r| r.len()).sum(),
        MNode::Acc { .. } | MNode::Bar { .. } | MNode::BorderBox { .. } | MNode::Boxed { .. } | MNode::GroupChr { .. } | MNode::Phant { .. } => 1,
    }
}

/// Child argument `i` of a node (see [`child_count`] for the numbering: fraction num 0 / den 1;
/// script base 0 / sub 1 / sup 2; radical degree 0 / base 1; n-ary sub 0 / sup 1 / operand 2;
/// function name 0 / argument 1; limit base 0 / limit 1; matrices row by row).
pub fn child(n: &MNode, i: usize) -> Option<&Arg> {
    match (n, i) {
        (MNode::Frac { num, .. }, 0) => Some(num),
        (MNode::Frac { den, .. }, 1) => Some(den),
        (MNode::Script { base, .. }, 0) => Some(base),
        (MNode::Script { sub, .. }, 1) => Some(sub),
        (MNode::Script { sup, .. }, 2) => Some(sup),
        (MNode::Rad { deg, .. }, 0) => Some(deg),
        (MNode::Rad { e, .. }, 1) => Some(e),
        (MNode::Nary { sub, .. }, 0) => Some(sub),
        (MNode::Nary { sup, .. }, 1) => Some(sup),
        (MNode::Nary { e, .. }, 2) => Some(e),
        (MNode::Delim { elems, .. }, i) => elems.get(i),
        (MNode::Func { name, .. }, 0) => Some(name),
        (MNode::Func { e, .. }, 1) => Some(e),
        (MNode::Lim { e, .. }, 0) => Some(e),
        (MNode::Lim { lim, .. }, 1) => Some(lim),
        (
            MNode::Acc { e, .. }
            | MNode::Bar { e, .. }
            | MNode::BorderBox { e, .. }
            | MNode::Boxed { e }
            | MNode::GroupChr { e, .. }
            | MNode::Phant { e, .. },
            0,
        ) => Some(e),
        (MNode::EqArr { rows }, i) => rows.get(i),
        (MNode::Matrix { rows, .. }, i) => rows.iter().flatten().nth(i),
        _ => None,
    }
}

pub fn child_mut(n: &mut MNode, i: usize) -> Option<&mut Arg> {
    match (n, i) {
        (MNode::Frac { num, .. }, 0) => Some(num),
        (MNode::Frac { den, .. }, 1) => Some(den),
        (MNode::Script { base, .. }, 0) => Some(base),
        (MNode::Script { sub, .. }, 1) => Some(sub),
        (MNode::Script { sup, .. }, 2) => Some(sup),
        (MNode::Rad { deg, .. }, 0) => Some(deg),
        (MNode::Rad { e, .. }, 1) => Some(e),
        (MNode::Nary { sub, .. }, 0) => Some(sub),
        (MNode::Nary { sup, .. }, 1) => Some(sup),
        (MNode::Nary { e, .. }, 2) => Some(e),
        (MNode::Delim { elems, .. }, i) => elems.get_mut(i),
        (MNode::Func { name, .. }, 0) => Some(name),
        (MNode::Func { e, .. }, 1) => Some(e),
        (MNode::Lim { e, .. }, 0) => Some(e),
        (MNode::Lim { lim, .. }, 1) => Some(lim),
        (
            MNode::Acc { e, .. }
            | MNode::Bar { e, .. }
            | MNode::BorderBox { e, .. }
            | MNode::Boxed { e }
            | MNode::GroupChr { e, .. }
            | MNode::Phant { e, .. },
            0,
        ) => Some(e),
        (MNode::EqArr { rows }, i) => rows.get_mut(i),
        (MNode::Matrix { rows, .. }, i) => rows.iter_mut().flatten().nth(i),
        _ => None,
    }
}

/// Children in reading order, without hidden ones (hidden limits, a hidden radical degree,
/// script slots the script kind doesn't use).
pub fn nav_children(n: &MNode) -> Vec<usize> {
    match n {
        MNode::Script { kind, .. } => match kind {
            ScriptKind::Sup => vec![0, 2],
            ScriptKind::Sub => vec![0, 1],
            ScriptKind::SubSup => vec![0, 1, 2],
            ScriptKind::Pre => vec![1, 2, 0],
        },
        MNode::Rad { deg_hide, .. } => {
            if *deg_hide {
                vec![1]
            } else {
                vec![0, 1]
            }
        }
        MNode::Nary { sub_hide, sup_hide, lim_loc, .. } => {
            let mut v = Vec::new();
            // Under/over limits read top to bottom as Word does: upper first only for sub/sup.
            let _ = lim_loc;
            if !sub_hide {
                v.push(0);
            }
            if !sup_hide {
                v.push(1);
            }
            v.push(2);
            v
        }
        _ => (0..child_count(n)).collect(),
    }
}

/// The argument at `path`.
pub fn arg_at<'a>(root: &'a Arg, path: &[(usize, usize)]) -> Option<&'a Arg> {
    let mut a = root;
    for (n, c) in path {
        a = child(a.get(*n)?, *c)?;
    }
    Some(a)
}

pub fn arg_at_mut<'a>(root: &'a mut Arg, path: &[(usize, usize)]) -> Option<&'a mut Arg> {
    let mut a = root;
    for (n, c) in path {
        a = child_mut(a.get_mut(*n)?, *c)?;
    }
    Some(a)
}

/// A valid position: the longest valid path prefix, the offset clamped.
pub fn clamp(root: &Arg, pos: &MathPos) -> MathPos {
    let mut path = Vec::new();
    let mut a = root;
    for (n, c) in pos.path.iter().take(MAX_DEPTH) {
        match a.get(*n).and_then(|node| child(node, *c)) {
            Some(next) => {
                path.push((*n, *c));
                a = next;
            }
            None => {
                // The node is gone or has no such child: put the caret before it.
                let off = node_start(a, (*n).min(a.len()));
                return MathPos { path, off };
            }
        }
    }
    MathPos { off: pos.off.min(units(a)), path }
}

/// Units before node `i`.
pub fn node_start(a: &[MNode], i: usize) -> usize {
    a.iter().take(i).map(node_units).sum()
}

/// Where an offset falls: before node `i` (`i` may be the length), or inside run `i` at char `k`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loc {
    Before(usize),
    Inside(usize, usize),
}

fn locate(a: &[MNode], off: usize) -> Loc {
    let mut u = 0;
    for (i, n) in a.iter().enumerate() {
        if off == u {
            return Loc::Before(i);
        }
        let len = node_units(n);
        if off < u + len {
            return Loc::Inside(i, off - u);
        }
        u += len;
    }
    Loc::Before(a.len())
}

/// Byte index of char `k` in `s`.
fn byte_at(s: &str, k: usize) -> usize {
    s.char_indices().nth(k).map(|(b, _)| b).unwrap_or(s.len())
}

/// Split a run so that `off` falls between nodes; returns that node index.
fn split_at(a: &mut Arg, off: usize) -> usize {
    match locate(a, off) {
        Loc::Before(i) => i,
        Loc::Inside(i, k) => {
            let Some(MNode::Run(r)) = a.get_mut(i) else { return i };
            let b = byte_at(&r.text, k);
            let tail = r.text.split_off(b);
            let mut right = r.clone();
            right.text = tail;
            right.brk = None;
            a.insert(i + 1, MNode::Run(right));
            i + 1
        }
    }
}

fn compatible(r: &MRun, style: TypeStyle) -> bool {
    r.nor == style.nor && !r.lit && style.bold.is_none_or(|b| is_bold(r) == b)
}

/// Type `text` at `pos`. Returns the caret after it.
pub fn insert_text(root: &mut Arg, pos: &MathPos, text: &str, style: TypeStyle) -> MathPos {
    let pos = clamp(root, pos);
    let n = text.chars().count();
    if n == 0 {
        return pos;
    }
    let upright = upright_at(root, &pos.path);
    let Some(a) = arg_at_mut(root, &pos.path) else { return pos };
    match locate(a, pos.off) {
        Loc::Inside(i, k) => {
            if let Some(MNode::Run(r)) = a.get_mut(i)
                && compatible(r, style)
            {
                let b = byte_at(&r.text, k);
                r.text.insert_str(b, text);
            } else {
                let at = split_at(a, pos.off);
                a.insert(at, MNode::Run(new_run(text, style, upright)));
            }
        }
        Loc::Before(i) => {
            let prev_ok = i > 0 && matches!(a.get(i - 1), Some(MNode::Run(r)) if compatible(r, style));
            let next_ok = matches!(a.get(i), Some(MNode::Run(r)) if compatible(r, style));
            if prev_ok {
                if let Some(MNode::Run(r)) = a.get_mut(i - 1) {
                    r.text.push_str(text);
                }
            } else if next_ok {
                if let Some(MNode::Run(r)) = a.get_mut(i) {
                    r.text.insert_str(0, text);
                }
            } else {
                a.insert(i.min(a.len()), MNode::Run(new_run(text, style, upright)));
            }
        }
    }
    MathPos { path: pos.path, off: pos.off + n }
}

/// A run of `text` typed in `style`, in an argument that sets default-style letters upright
/// (a function name) or not.
fn new_run(text: &str, style: TypeStyle, upright: bool) -> MRun {
    let mut r = if style.nor { MRun { text: text.to_string(), nor: true, sty: Some(MSty::Plain), ..Default::default() } } else { MRun::new(text) };
    if style.bold == Some(true) {
        set_bold_in(&mut r, true, upright);
    }
    r
}

/// Insert structures at `pos`. The caret goes to the first empty argument inside them, or after
/// them.
pub fn insert_nodes(root: &mut Arg, pos: &MathPos, nodes: Arg) -> MathPos {
    let pos = clamp(root, pos);
    let count = nodes.len();
    let total = units(&nodes);
    let Some(a) = arg_at_mut(root, &pos.path) else { return pos };
    let at = split_at(a, pos.off).min(a.len());
    for (k, n) in nodes.into_iter().enumerate() {
        a.insert(at + k, n);
    }
    // First empty argument in the inserted nodes.
    for k in at..at + count {
        if let Some(n) = a.get(k)
            && let Some(mut inner) = first_empty(n, 0)
        {
            let mut path = pos.path.clone();
            path.push((k, inner.remove(0).1));
            path.extend(inner);
            return MathPos { path, off: 0 };
        }
    }
    let off = node_start(a, at) + total;
    tidy(root);
    clamp(root, &MathPos { path: pos.path, off })
}

/// Path (relative, starting with this node as index 0) to the first empty visible argument.
fn first_empty(n: &MNode, depth: usize) -> Option<Vec<(usize, usize)>> {
    if depth > MAX_DEPTH {
        return None;
    }
    for c in nav_children(n) {
        let a = child(n, c)?;
        if a.is_empty() {
            return Some(vec![(0, c)]);
        }
        for (k, inner) in a.iter().enumerate() {
            if let Some(mut p) = first_empty(inner, depth + 1) {
                let first = p.remove(0);
                let mut out = vec![(0, c), (k, first.1)];
                out.extend(p);
                return Some(out);
            }
        }
    }
    None
}

/// Merge runs and drop empty ones everywhere (structures stay, empty or not).
pub fn tidy(root: &mut Arg) {
    fn go(a: &mut Arg, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        a.retain(|n| !matches!(n, MNode::Run(r) if r.text.is_empty()));
        let taken = std::mem::take(a);
        *a = merge_shallow(taken);
        for n in a.iter_mut() {
            for c in 0..child_count(n) {
                if let Some(ch) = child_mut(n, c) {
                    go(ch, depth + 1);
                }
            }
        }
    }
    go(root, 0);
}

/// Call `f` on every run in the tree.
pub fn each_run_mut(root: &mut Arg, f: &mut dyn FnMut(&mut MRun)) {
    fn go(a: &mut Arg, f: &mut dyn FnMut(&mut MRun), depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for n in a.iter_mut() {
            if let MNode::Run(r) = n {
                f(r);
            }
            for c in 0..child_count(n) {
                if let Some(ch) = child_mut(n, c) {
                    go(ch, f, depth + 1);
                }
            }
        }
    }
    go(root, f, 0);
}

fn merge_shallow(a: Arg) -> Arg {
    let mut out: Arg = Vec::with_capacity(a.len());
    for n in a {
        if let MNode::Run(r) = &n
            && let Some(MNode::Run(prev)) = out.last_mut()
            && prev.sty == r.sty
            && prev.scr == r.scr
            && prev.nor == r.nor
            && prev.lit == r.lit
            && prev.size == r.size
            && prev.color == r.color
            && prev.font == r.font
            && r.brk.is_none()
        {
            prev.text.push_str(&r.text);
            continue;
        }
        out.push(n);
    }
    out
}

/// Every visible argument of the node is empty.
fn all_empty(n: &MNode) -> bool {
    nav_children(n).iter().all(|c| child(n, *c).is_none_or(|a| a.is_empty()))
}

/// The children's contents in reading order, one after another (dissolving a structure).
fn dissolve(n: MNode) -> Arg {
    let order = nav_children(&n);
    let mut n = n;
    let mut out = Vec::new();
    for c in order {
        if let Some(a) = child_mut(&mut n, c) {
            out.append(a);
        }
    }
    out
}

/// Backspace at `pos`.
pub fn delete_back(root: &mut Arg, pos: &MathPos) -> MathPos {
    let pos = clamp(root, pos);
    if pos.off > 0 {
        let Some(a) = arg_at_mut(root, &pos.path) else { return pos };
        let (i, k) = match locate(a, pos.off - 1) {
            Loc::Before(i) => (i, 0),
            Loc::Inside(i, k) => (i, k),
        };
        match a.get_mut(i) {
            Some(MNode::Run(r)) => {
                let b = byte_at(&r.text, k);
                let e = byte_at(&r.text, k + 1);
                r.text.replace_range(b..e, "");
                let out = MathPos { path: pos.path.clone(), off: pos.off - 1 };
                tidy(root);
                return clamp(root, &out);
            }
            Some(n) => {
                if all_empty(n) {
                    a.remove(i);
                    let out = MathPos { path: pos.path.clone(), off: pos.off - 1 };
                    tidy(root);
                    return clamp(root, &out);
                }
                // Into the structure's last argument, at its end.
                if let Some(c) = nav_children(n).last().copied() {
                    let len = child(n, c).map(|a| units(a)).unwrap_or(0);
                    let mut path = pos.path.clone();
                    path.push((i, c));
                    return MathPos { path, off: len };
                }
            }
            None => {}
        }
        return pos;
    }
    // At the start of an argument: remove an empty structure, or dissolve it from its first
    // argument, or move to the previous argument.
    let Some(((j, c), parent_path)) = pos.path.split_last() else { return pos };
    let parent_path = parent_path.to_vec();
    let (j, c) = (*j, *c);
    let Some(parent) = arg_at_mut(root, &parent_path) else { return pos };
    let start = node_start(parent, j);
    let Some(node) = parent.get(j) else { return pos };
    let order = nav_children(node);
    let first = order.first() == Some(&c);
    if all_empty(node) || first {
        let n = parent.remove(j);
        let contents = if all_empty(&n) { Vec::new() } else { dissolve(n) };
        for (k, x) in contents.into_iter().enumerate() {
            parent.insert(j + k, x);
        }
        tidy(root);
        return clamp(root, &MathPos { path: parent_path, off: start });
    }
    let prev = order.iter().position(|x| *x == c).and_then(|p| p.checked_sub(1)).and_then(|p| order.get(p)).copied();
    match prev {
        Some(pc) => {
            let len = child(node, pc).map(|a| units(a)).unwrap_or(0);
            let mut path = parent_path;
            path.push((j, pc));
            MathPos { path, off: len }
        }
        None => MathPos { path: parent_path, off: start },
    }
}

/// Delete (forward) at `pos`.
pub fn delete_forward(root: &mut Arg, pos: &MathPos) -> MathPos {
    let pos = clamp(root, pos);
    let len = arg_at(root, &pos.path).map(|a| units(a)).unwrap_or(0);
    if pos.off < len {
        let Some(a) = arg_at_mut(root, &pos.path) else { return pos };
        let (i, k) = match locate(a, pos.off) {
            Loc::Before(i) => (i, 0),
            Loc::Inside(i, k) => (i, k),
        };
        match a.get_mut(i) {
            Some(MNode::Run(r)) => {
                let b = byte_at(&r.text, k);
                let e = byte_at(&r.text, k + 1);
                r.text.replace_range(b..e, "");
            }
            Some(n) => {
                if all_empty(n) {
                    a.remove(i);
                } else if let Some(c) = nav_children(n).first().copied() {
                    let mut path = pos.path.clone();
                    path.push((i, c));
                    return MathPos { path, off: 0 };
                }
            }
            None => {}
        }
        tidy(root);
        return clamp(root, &pos);
    }
    // At the end of an argument: remove an empty structure, else move on.
    let Some(((j, c), parent_path)) = pos.path.split_last() else { return pos };
    let parent_path = parent_path.to_vec();
    let (j, c) = (*j, *c);
    let Some(parent) = arg_at_mut(root, &parent_path) else { return pos };
    let start = node_start(parent, j);
    let Some(node) = parent.get(j) else { return pos };
    if all_empty(node) {
        parent.remove(j);
        tidy(root);
        return clamp(root, &MathPos { path: parent_path, off: start });
    }
    let order = nav_children(node);
    let next = order.iter().position(|x| *x == c).and_then(|p| order.get(p + 1)).copied();
    match next {
        Some(nc) => {
            let mut path = parent_path;
            path.push((j, nc));
            MathPos { path, off: 0 }
        }
        None => MathPos { path: parent_path, off: start + 1 },
    }
}

/// One step right; `None` at the very end (the caret leaves the equation).
pub fn move_right(root: &Arg, pos: &MathPos) -> Option<MathPos> {
    let pos = clamp(root, pos);
    let a = arg_at(root, &pos.path)?;
    if pos.off < units(a) {
        match locate(a, pos.off) {
            Loc::Inside(..) => return Some(MathPos { path: pos.path, off: pos.off + 1 }),
            Loc::Before(i) => {
                let n = a.get(i)?;
                if let MNode::Run(_) = n {
                    return Some(MathPos { path: pos.path, off: pos.off + 1 });
                }
                if let Some(c) = nav_children(n).first().copied() {
                    let mut path = pos.path;
                    path.push((i, c));
                    return Some(MathPos { path, off: 0 });
                }
                return Some(MathPos { path: pos.path, off: pos.off + 1 });
            }
        }
    }
    let ((j, c), parent_path) = pos.path.split_last()?;
    let parent = arg_at(root, parent_path)?;
    let node = parent.get(*j)?;
    let order = nav_children(node);
    let next = order.iter().position(|x| x == c).and_then(|p| order.get(p + 1)).copied();
    let mut path = parent_path.to_vec();
    Some(match next {
        Some(nc) => {
            path.push((*j, nc));
            MathPos { path, off: 0 }
        }
        None => MathPos { off: node_start(parent, *j) + 1, path },
    })
}

/// One step left; `None` at the very start.
pub fn move_left(root: &Arg, pos: &MathPos) -> Option<MathPos> {
    let pos = clamp(root, pos);
    let a = arg_at(root, &pos.path)?;
    if pos.off > 0 {
        let (i, inside) = match locate(a, pos.off - 1) {
            Loc::Before(i) => (i, false),
            Loc::Inside(i, _) => (i, true),
        };
        let n = a.get(i)?;
        if inside || matches!(n, MNode::Run(_)) {
            return Some(MathPos { path: pos.path, off: pos.off - 1 });
        }
        if let Some(c) = nav_children(n).last().copied() {
            let len = child(n, c).map(|x| units(x)).unwrap_or(0);
            let mut path = pos.path;
            path.push((i, c));
            return Some(MathPos { path, off: len });
        }
        return Some(MathPos { path: pos.path, off: pos.off - 1 });
    }
    let ((j, c), parent_path) = pos.path.split_last()?;
    let parent = arg_at(root, parent_path)?;
    let node = parent.get(*j)?;
    let order = nav_children(node);
    let prev = order.iter().position(|x| x == c).and_then(|p| p.checked_sub(1)).and_then(|p| order.get(p)).copied();
    let mut path = parent_path.to_vec();
    Some(match prev {
        Some(pc) => {
            let len = child(node, pc).map(|x| units(x)).unwrap_or(0);
            path.push((*j, pc));
            MathPos { path, off: len }
        }
        None => MathPos { off: node_start(parent, *j), path },
    })
}

/// The child to move to from child `c` of `n` going up (`up`) or down.
fn vertical_target(n: &MNode, c: usize, up: bool) -> Option<usize> {
    match n {
        MNode::Frac { .. } => match (c, up) {
            (1, true) => Some(0),
            (0, false) => Some(1),
            _ => None,
        },
        MNode::Script { kind, .. } => {
            let has_sub = matches!(kind, ScriptKind::Sub | ScriptKind::SubSup | ScriptKind::Pre);
            let has_sup = matches!(kind, ScriptKind::Sup | ScriptKind::SubSup | ScriptKind::Pre);
            match (c, up) {
                (1, true) if has_sup => Some(2),
                (2, false) if has_sub => Some(1),
                (0, true) if has_sup => Some(2),
                (0, false) if has_sub => Some(1),
                _ => None,
            }
        }
        MNode::Nary { sub_hide, sup_hide, .. } => match (c, up) {
            (0, true) if !sup_hide => Some(1),
            (1, false) if !sub_hide => Some(0),
            _ => None,
        },
        MNode::Lim { upper, .. } => match (c, up, upper) {
            (0, true, true) | (0, false, false) => Some(1),
            (1, false, true) | (1, true, false) => Some(0),
            _ => None,
        },
        MNode::EqArr { rows } => {
            if up {
                c.checked_sub(1)
            } else {
                (c + 1 < rows.len()).then_some(c + 1)
            }
        }
        MNode::Matrix { rows, .. } => {
            // Row and column of flat index `c`.
            let mut k = 0;
            let mut rc = None;
            for (r, row) in rows.iter().enumerate() {
                if c < k + row.len() {
                    rc = Some((r, c - k));
                    break;
                }
                k += row.len();
            }
            let (r, col) = rc?;
            let tr = if up { r.checked_sub(1)? } else { r + 1 };
            let row = rows.get(tr)?;
            if row.is_empty() {
                return None;
            }
            let start: usize = rows.iter().take(tr).map(|x| x.len()).sum();
            Some(start + col.min(row.len() - 1))
        }
        _ => None,
    }
}

/// Up or down into the nearest stacked argument (denominator, superscript, matrix row…).
pub fn move_vertical(root: &Arg, pos: &MathPos, up: bool) -> Option<MathPos> {
    let pos = clamp(root, pos);
    for level in (0..pos.path.len()).rev() {
        let (j, c) = *pos.path.get(level)?;
        let parent = arg_at(root, pos.path.get(..level)?)?;
        let node = parent.get(j)?;
        if let Some(t) = vertical_target(node, c, up) {
            let target = child(node, t)?;
            let mut path = pos.path.get(..level)?.to_vec();
            path.push((j, t));
            let off = if level + 1 == pos.path.len() { pos.off.min(units(target)) } else { units(target) };
            return Some(MathPos { path, off });
        }
    }
    None
}

/// Start (`end` false) or end of the current argument; from there, of the whole equation.
pub fn home_end(root: &Arg, pos: &MathPos, end: bool) -> MathPos {
    let pos = clamp(root, pos);
    let len = arg_at(root, &pos.path).map(|a| units(a)).unwrap_or(0);
    let target = if end { len } else { 0 };
    if pos.off != target || pos.path.is_empty() {
        return MathPos { path: pos.path, off: target };
    }
    MathPos { path: Vec::new(), off: if end { units(root) } else { 0 } }
}

/// All argument paths in reading order (for Tab between placeholders).
fn arg_paths(a: &[MNode], prefix: &mut Vec<(usize, usize)>, out: &mut Vec<Vec<(usize, usize)>>, depth: usize) {
    if depth > MAX_DEPTH || out.len() > 10_000 {
        return;
    }
    out.push(prefix.clone());
    for (i, n) in a.iter().enumerate() {
        for c in nav_children(n) {
            if let Some(ch) = child(n, c) {
                prefix.push((i, c));
                arg_paths(ch, prefix, out, depth + 1);
                prefix.pop();
            }
        }
    }
}

/// The next (or previous) empty argument after `pos`, wrapping around; `None` when there is none.
pub fn next_placeholder(root: &Arg, pos: &MathPos, back: bool) -> Option<MathPos> {
    let mut paths = Vec::new();
    arg_paths(root, &mut Vec::new(), &mut paths, 0);
    let empties: Vec<&Vec<(usize, usize)>> = paths.iter().filter(|p| !p.is_empty() && arg_at(root, p).is_some_and(|a| a.is_empty())).collect();
    if empties.is_empty() {
        return None;
    }
    let cur = paths.iter().position(|p| *p == pos.path).unwrap_or(0);
    let idx = |p: &Vec<(usize, usize)>| paths.iter().position(|q| q == p).unwrap_or(0);
    let pick = if back {
        empties.iter().rev().find(|p| idx(p) < cur).or_else(|| empties.last())
    } else {
        empties.iter().find(|p| idx(p) > cur).or_else(|| empties.first())
    };
    pick.map(|p| MathPos { path: (*p).clone(), off: 0 })
}

/// Math AutoCorrect: replace `\name` just before the caret with its character. Returns the new
/// caret when something changed.
pub fn autocorrect(root: &mut Arg, pos: &MathPos) -> Option<MathPos> {
    let pos = clamp(root, pos);
    let a = arg_at_mut(root, &pos.path)?;
    let (i, k) = match locate(a, pos.off) {
        Loc::Inside(i, k) => (i, k),
        Loc::Before(i) => {
            let i = i.checked_sub(1)?;
            (i, node_units(a.get(i)?))
        }
    };
    let MNode::Run(r) = a.get_mut(i)? else { return None };
    if r.nor || r.lit {
        return None;
    }
    let before: Vec<char> = r.text.chars().take(k).collect();
    let slash = before.iter().rposition(|c| *c == '\\')?;
    let name: String = before.get(slash + 1..)?.iter().collect();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let c = crate::math_symbols::symbol(&name)?;
    let b0 = byte_at(&r.text, slash);
    let b1 = byte_at(&r.text, k);
    r.text.replace_range(b0..b1, &c.to_string());
    Some(MathPos { path: pos.path, off: pos.off - name.chars().count() })
}

/// The character just before the caret is an n-ary operator (∫, ∑…) in plain math text, as
/// AutoCorrect leaves `\int` or `\sum`.
pub fn nary_before(root: &Arg, pos: &MathPos) -> bool {
    let pos = clamp(root, pos);
    let Some(a) = arg_at(root, &pos.path) else { return false };
    let (i, k) = match locate(a, pos.off) {
        Loc::Inside(i, k) => (i, k),
        Loc::Before(i) => match i.checked_sub(1).and_then(|i| a.get(i).map(|n| (i, node_units(n)))) {
            Some(at) => at,
            None => return false,
        },
    };
    let Some(MNode::Run(r)) = a.get(i) else { return false };
    !r.nor && !r.lit && k.checked_sub(1).and_then(|k| r.text.chars().nth(k)).is_some_and(crate::math::is_nary_char)
}

/// The node just before the caret is a built n-ary operator.
pub fn nary_node_before(root: &Arg, pos: &MathPos) -> bool {
    let pos = clamp(root, pos);
    let Some(a) = arg_at(root, &pos.path) else { return false };
    let Loc::Before(i) = locate(a, pos.off) else { return false };
    i.checked_sub(1).and_then(|i| a.get(i)).is_some_and(|n| matches!(n, MNode::Nary { .. }))
}

/// Characters that make typed linear text build up into structures.
fn builds(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '/' | '⁄'
                | '∕'
                | '¦'
                | '^'
                | '_'
                | '√'
                | '∛'
                | '∜'
                | '▒'
                | '┬'
                | '┴'
                | '█'
                | '■'
                | '▭'
                | '□'
                | '¯'
                | '▁'
                | '⟡'
                | '⏞'
                | '⏟'
                | '('
                | '['
                | '{'
                | '|'
                | '‖'
                | '⟨'
                | '⌈'
                | '⌊'
                | '〖'
                | '├'
                | '\u{2061}'
        ) || crate::math_linear::is_combining(c)
            || crate::math::is_nary_char(c)
    }) || crate::math_linear::FUNCTION_NAMES.iter().any(|f| s.contains(f))
}

/// A run is plain math text that build-up may rewrite.
fn plain(n: &MNode) -> bool {
    match n {
        MNode::Run(r) => !r.nor && !r.lit && r.scr == MScr::Roman && r.color.is_none() && r.size.is_none() && r.font.is_none(),
        // Arrays and matrices are finished pieces; typing after them builds up on its own.
        MNode::EqArr { .. } | MNode::Matrix { .. } => false,
        _ => true,
    }
}

/// Each character of the runs in `a`, in reading order, with whether it is bold.
fn bold_chars(a: &[MNode], out: &mut Vec<(char, bool)>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for n in a {
        if let MNode::Run(r) = n {
            out.extend(r.text.chars().map(|c| (c, is_bold(r))));
        }
        for c in nav_children(n) {
            if let Some(ch) = child(n, c) {
                bold_chars(ch, out, depth + 1);
            }
        }
    }
}

/// Set the runs of `a`, built up from the characters `src` (from `*i` on), bold as the
/// characters they came from were, splitting a run built from bold and plain text. Each
/// character of `src` is taken once (`used`), in order from `*i` on, else from before it. False
/// when a character is not found in `src`. `upright`: whether `a` sets default-style letters upright.
fn restyle_bold(a: &mut Arg, src: &[(char, bool)], used: &mut [bool], i: &mut usize, upright: bool, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let mut out = Vec::with_capacity(a.len());
    for mut n in std::mem::take(a) {
        let MNode::Run(r) = &n else {
            for c in nav_children(&n) {
                let up = child_upright(&n, c, upright);
                if !child_mut(&mut n, c).is_some_and(|ch| restyle_bold(ch, src, used, i, up, depth + 1)) {
                    return false;
                }
            }
            out.push(n);
            continue;
        };
        if r.text.is_empty() {
            out.push(n);
            continue;
        }
        let push_part =
            |out: &mut Arg, p: MRun, b: bool| out.extend(if b { bolded_in(p, true, upright) } else { vec![p] }.into_iter().map(MNode::Run));
        let mut part: Option<(MRun, bool)> = None;
        for c in r.text.chars() {
            // The next unused character from the cursor on; else an unused one before it, as
            // `x^2_i` is read base, subscript, superscript but was typed x, 2, i.
            let found = (*i..src.len()).chain(0..*i).find(|&k| src.get(k).is_some_and(|&(sc, _)| sc == c) && !used.get(k).copied().unwrap_or(true));
            let Some(k) = found else { return false };
            let b = src.get(k).is_some_and(|&(_, b)| b);
            if let Some(u) = used.get_mut(k) {
                *u = true;
            }
            if k >= *i {
                *i = k + 1;
            }
            match part.as_mut() {
                Some((p, pb)) if *pb == b => p.text.push(c),
                _ => {
                    if let Some((p, pb)) = part.take() {
                        push_part(&mut out, p, pb);
                    }
                    part = Some((MRun { text: c.to_string(), ..r.clone() }, b));
                }
            }
        }
        if let Some((p, pb)) = part {
            push_part(&mut out, p, pb);
        }
    }
    *a = out;
    true
}

/// Unclosed brackets (still being typed) or LaTeX braces.
fn unbalanced(nodes: &[MNode], depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    nodes.iter().any(|n| match n {
        MNode::Delim { beg: Some(_), end: None, .. } => true,
        MNode::Run(r) => r.text.contains('\\'),
        other => (0..child_count(other)).any(|c| child(other, c).is_some_and(|a| unbalanced(a, depth + 1))),
    })
}

/// Whether the text typed in `a` closes a bracket it doesn't open (`+c)` on a line whose bracket
/// opened on the line before). Structures, delimiters among them, are complete groups.
fn closes_unopened(a: &[MNode]) -> bool {
    let mut depth = 0usize;
    for c in a.iter().filter_map(|n| if let MNode::Run(r) = n { Some(r.text.chars()) } else { None }).flatten() {
        if c == '├' || crate::math_linear::closer(c).is_some() {
            depth += 1;
        } else if crate::math_linear::is_closer(c) {
            let Some(d) = depth.checked_sub(1) else {
                return true;
            };
            depth = d;
        }
    }
    false
}

/// Build up the linear text before the caret in its argument (`latex`: read it as LaTeX).
/// After a manual line break it starts no earlier than the run carrying the break, and the run built first takes
/// that break (a line that would start with a structure is left as typed).
/// Returns the new caret when the structure changed.
pub fn build_up(root: &mut Arg, pos: &MathPos, latex: bool) -> Option<MathPos> {
    let pos = clamp(root, pos);
    let upright = upright_at(root, &pos.path);
    let a = arg_at_mut(root, &pos.path)?;
    let at = split_at(a, pos.off);
    // Rewrite from after the last formatted run (its formatting would be lost) to the caret. LaTeX
    // reads the region's linear text, so there a structure it would not build back the same (a
    // fraction, read as `a/b`) ends the rewrite as well, and one it would (`x_1`) can take a script.
    // Bold is left out of that: the linear text doesn't carry it, and it is put back below.
    let lost = |n: &MNode, latex: bool| {
        if matches!(n, MNode::Run(_)) {
            return false;
        }
        let lin = to_linear(std::slice::from_ref(n));
        let mut back = if latex { crate::math_latex::parse_latex(&lin) } else { crate::math_linear::parse(&lin) };
        let mut was = vec![n.clone()];
        set_bold_all(&mut back, false);
        set_bold_all(&mut was, false);
        back != was
    };
    let start = a.get(..at)?.iter().rposition(|n| !plain(n) || (latex && lost(n, true))).map(|k| k + 1).unwrap_or(0);
    // A manual break stays on the run that starts its line: rewrite from the last such run on,
    // and give its break to the run built first there (#11090).
    let broken = a.get(..at)?.iter().rposition(|n| matches!(n, MNode::Run(r) if r.brk.is_some())).filter(|&k| k >= start);
    let start = broken.unwrap_or(start);
    let brk = broken.and_then(|k| match a.get(k) {
        Some(MNode::Run(r)) => r.brk,
        _ => None,
    });
    let region: Arg = a.get(start..at)?.to_vec();
    if region.is_empty() {
        tidy(root);
        return None;
    }
    let text = to_linear(&region);
    // Text the parser would not read all of is left as typed rather than cut short, and so is a
    // line after a break that closes a bracket opened before the break or holds a structure its
    // linear text wouldn't build back the same.
    if (!latex && !builds(&text))
        || text.chars().nth(crate::math_linear::MAX_PARSE_CHARS).is_some()
        || (!latex && broken.is_some() && (closes_unopened(&region) || region.iter().any(|n| lost(n, false))))
    {
        tidy(root);
        return None;
    }
    let mut built = if latex { crate::math_latex::parse_latex(&text) } else { crate::math_linear::parse(&text) };
    // `#` numbering wraps the whole equation, not a piece of it.
    if let [MNode::EqArr { rows }] = built.as_slice()
        && rows.len() == 1
        && rows.first().is_some_and(|r| has_number_mark(r))
    {
        built = rows.first().cloned().unwrap_or_default();
    }
    // Bold is kept: what is built takes the bold of the characters it was typed as. Bold and
    // plain text that can't be matched up that way is left as typed rather than lose its bold.
    let mut src = Vec::new();
    bold_chars(&region, &mut src, 0);
    if !src.is_empty() && src.iter().all(|&(_, b)| b) {
        set_bold_all(&mut built, true);
    } else if src.iter().any(|&(_, b)| b) && !restyle_bold(&mut built, &src, &mut vec![false; src.len()], &mut 0, upright, 0) {
        tidy(root);
        return None;
    }
    let mut built = merge_runs(built);
    if let Some(brk) = brk {
        // Only a run carries a break: a line that would now start with a structure is left as typed.
        let Some(MNode::Run(first)) = built.first_mut() else {
            tidy(root);
            return None;
        };
        first.brk = Some(brk);
    }
    let unchanged = merge_runs(region.clone()) == built;
    if unchanged || (!latex && unbalanced(&built, 0)) || (latex && text.matches('{').count() != text.matches('}').count()) {
        tidy(root);
        return None;
    }
    let new_units = units(&built);
    let before = node_start(a, start);
    a.splice(start..at, built);
    let out = MathPos { path: pos.path, off: before + new_units };
    tidy(root);
    Some(clamp(root, &out))
}

/// Typing that just built an n-ary operator without its operand (`∫_0^1` then Space) goes on in
/// the empty operand, as after inserting one from the gallery, so what is typed next is
/// integrated or summed (#4917). An operator whose operand ends with another (`∫∫`) leads to the
/// innermost one. Other carets, and moves or Enter that build up, stay put.
pub fn into_empty_operand(root: &Arg, pos: &MathPos) -> MathPos {
    let mut path = pos.path.clone();
    let mut off = pos.off;
    while path.len() < MAX_DEPTH
        && let Some(a) = arg_at(root, &path)
        && let Loc::Before(i) = locate(a, off)
        && let Some(k) = i.checked_sub(1)
        && let Some(MNode::Nary { e, .. }) = a.get(k)
    {
        path.push((k, 2));
        if e.is_empty() {
            return MathPos { path, off: 0 };
        }
        off = units(e);
    }
    pos.clone()
}

/// A top-level `#` numbers the equation: wrap it as a one-row equation array.
pub fn number_equation(root: &mut Arg) -> bool {
    if has_number_mark(root) && !matches!(root.as_slice(), [MNode::EqArr { .. }]) {
        let row = std::mem::take(root);
        *root = vec![MNode::EqArr { rows: vec![row] }];
        return true;
    }
    false
}

/// Word's right-click actions for the structures around the caret: (level, action id, label),
/// innermost first. `level` indexes `pos.path` (the structure is the node at that step).
pub fn structure_actions(root: &Arg, pos: &MathPos) -> Vec<(usize, &'static str, &'static str)> {
    let pos = clamp(root, pos);
    let mut out = Vec::new();
    for level in (0..pos.path.len()).rev() {
        let Some(&(j, _)) = pos.path.get(level) else { continue };
        let Some(node) = pos.path.get(..level).and_then(|p| arg_at(root, p)).and_then(|a| a.get(j)) else { continue };
        let mut add = |a: &'static str, l: &'static str| out.push((level, a, l));
        match node {
            MNode::Frac { kind, .. } => {
                use crate::math::FracKind::*;
                for (k, a, l) in [
                    (Bar, "frac.bar", "Change to Stacked Fraction"),
                    (Skewed, "frac.skewed", "Change to Skewed Fraction"),
                    (Linear, "frac.linear", "Change to Linear Fraction"),
                    (NoBar, "frac.noBar", "Remove Fraction Bar"),
                ] {
                    if *kind != k {
                        add(a, l);
                    }
                }
            }
            MNode::Rad { deg_hide, .. } => add("rad.toggleDegree", if *deg_hide { "Show Degree" } else { "Hide Degree" }),
            MNode::Nary { lim_loc, sub_hide, sup_hide, grow, chr, .. } => {
                let under = lim_loc.unwrap_or(if crate::math::is_integral(*chr) { LimLoc::SubSup } else { LimLoc::UndOvr }) == LimLoc::UndOvr;
                add(
                    if under { "nary.limitsSide" } else { "nary.limitsUnder" },
                    if under { "Change Limit Location to Subscript-Superscript" } else { "Change Limit Location to Under-Over" },
                );
                add("nary.toggleLower", if *sub_hide { "Show Lower Limit" } else { "Hide Lower Limit" });
                add("nary.toggleUpper", if *sup_hide { "Show Upper Limit" } else { "Hide Upper Limit" });
                add("nary.toggleGrow", if *grow { "Don't Grow with Argument" } else { "Grow with Argument" });
            }
            MNode::Delim { grow, elems, .. } => {
                add("delim.addSeparator", "Insert Argument After");
                if elems.len() > 1 {
                    add("delim.deleteArgument", "Delete Argument");
                }
                add("delim.toggleGrow", if *grow { "Don't Stretch Brackets" } else { "Stretch Brackets" });
            }
            MNode::Script { kind: ScriptKind::SubSup, .. } => {
                add("script.removeSub", "Remove Subscript");
                add("script.removeSup", "Remove Superscript");
            }
            MNode::Script { kind: ScriptKind::Sub, .. } => add("script.addSup", "Add Superscript"),
            MNode::Script { kind: ScriptKind::Sup, .. } => add("script.addSub", "Add Subscript"),
            MNode::Matrix { .. } => {
                add("matrix.rowAbove", "Insert Row Above");
                add("matrix.rowBelow", "Insert Row Below");
                add("matrix.colBefore", "Insert Column Before");
                add("matrix.colAfter", "Insert Column After");
                add("matrix.deleteRow", "Delete Row");
                add("matrix.deleteCol", "Delete Column");
            }
            MNode::EqArr { .. } => {
                add("eqarr.rowAbove", "Insert Equation Before");
                add("eqarr.rowBelow", "Insert Equation After");
                add("eqarr.deleteRow", "Delete Equation");
            }
            MNode::GroupChr { top, .. } => add("group.flip", if *top { "Move Character Below" } else { "Move Character Above" }),
            MNode::Bar { top, .. } => add("bar.flip", if *top { "Change to Underbar" } else { "Change to Overbar" }),
            _ => {}
        }
        add(
            "remove",
            match node {
                MNode::Delim { .. } => "Remove Brackets",
                MNode::Rad { .. } => "Remove Radical",
                MNode::Frac { .. } => "Remove Fraction",
                MNode::Script { .. } => "Remove Scripts",
                MNode::Nary { .. } => "Remove Operator",
                MNode::Acc { .. } => "Remove Accent",
                MNode::Matrix { .. } => "Remove Matrix",
                _ => "Remove Structure",
            },
        );
    }
    out
}

/// Apply a structure action (from [`structure_actions`]) at `level`. Returns the new caret.
pub fn apply_structure(root: &mut Arg, pos: &MathPos, level: usize, action: &str) -> Option<MathPos> {
    let pos = clamp(root, pos);
    let &(j, c) = pos.path.get(level)?;
    let parent_path = pos.path.get(..level)?.to_vec();
    let inner = MathPos { path: pos.path.clone(), off: pos.off };
    let parent = arg_at_mut(root, &parent_path)?;
    let start = node_start(parent, j);
    let node = parent.get_mut(j)?;
    let here = |child: usize| {
        let mut p = parent_path.clone();
        p.push((j, child));
        MathPos { path: p, off: 0 }
    };
    let out = match (node, action) {
        (_, "remove") => {
            let n = parent.remove(j);
            for (k, x) in dissolve(n).into_iter().enumerate() {
                parent.insert(j + k, x);
            }
            MathPos { path: parent_path.clone(), off: start }
        }
        (MNode::Frac { kind, .. }, a) if a.starts_with("frac.") => {
            use crate::math::FracKind::*;
            *kind = match a {
                "frac.skewed" => Skewed,
                "frac.linear" => Linear,
                "frac.noBar" => NoBar,
                _ => Bar,
            };
            inner
        }
        (MNode::Rad { deg_hide, deg, .. }, "rad.toggleDegree") => {
            *deg_hide = !*deg_hide;
            if *deg_hide {
                deg.clear();
                here(1)
            } else {
                here(0)
            }
        }
        (MNode::Nary { lim_loc, .. }, "nary.limitsSide") => {
            *lim_loc = Some(LimLoc::SubSup);
            inner
        }
        (MNode::Nary { lim_loc, .. }, "nary.limitsUnder") => {
            *lim_loc = Some(LimLoc::UndOvr);
            inner
        }
        (MNode::Nary { sub_hide, sub, .. }, "nary.toggleLower") => {
            *sub_hide = !*sub_hide;
            if *sub_hide {
                sub.clear();
                here(2)
            } else {
                here(0)
            }
        }
        (MNode::Nary { sup_hide, sup, .. }, "nary.toggleUpper") => {
            *sup_hide = !*sup_hide;
            if *sup_hide {
                sup.clear();
                here(2)
            } else {
                here(1)
            }
        }
        (MNode::Nary { grow, .. }, "nary.toggleGrow") | (MNode::Delim { grow, .. }, "delim.toggleGrow") => {
            *grow = !*grow;
            inner
        }
        (MNode::Delim { elems, sep, .. }, "delim.addSeparator") => {
            let at = (c + 1).min(elems.len());
            elems.insert(at, Vec::new());
            if sep.is_none() {
                *sep = Some('|');
            }
            here(at)
        }
        (MNode::Delim { elems, .. }, "delim.deleteArgument") if elems.len() > 1 => {
            let k = c.min(elems.len() - 1);
            elems.remove(k);
            here(k.min(elems.len() - 1))
        }
        (MNode::Script { kind, sub, .. }, "script.removeSub") => {
            *kind = ScriptKind::Sup;
            sub.clear();
            here(2)
        }
        (MNode::Script { kind, sup, .. }, "script.removeSup") => {
            *kind = ScriptKind::Sub;
            sup.clear();
            here(1)
        }
        (MNode::Script { kind, .. }, "script.addSup") | (MNode::Script { kind, .. }, "script.addSub") => {
            *kind = ScriptKind::SubSup;
            here(if action == "script.addSup" { 2 } else { 1 })
        }
        (MNode::Matrix { rows, .. }, a) if a.starts_with("matrix.") => apply_matrix_action(rows, c, a, &here),
        (MNode::EqArr { rows }, a) if a.starts_with("eqarr.") => apply_equation_array_action(rows, c, a, &here, inner),
        (MNode::GroupChr { top, chr, .. }, "group.flip") => {
            *top = !*top;
            *chr = match *chr {
                '⏞' => '⏟',
                '⏟' => '⏞',
                '⏜' => '⏝',
                '⏝' => '⏜',
                '⎴' => '⎵',
                '⎵' => '⎴',
                other => other,
            };
            inner
        }
        (MNode::Bar { top, .. }, "bar.flip") => {
            *top = !*top;
            inner
        }
        _ => return None,
    };
    tidy(root);
    Some(clamp(root, &out))
}

fn apply_matrix_action(rows: &mut Vec<Vec<Arg>>, caret: usize, action: &str, here: &impl Fn(usize) -> MathPos) -> MathPos {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let (mut row_index, mut column) = (0, 0);
    let mut offset = 0;
    for (index, row) in rows.iter().enumerate() {
        if caret < offset + row.len() {
            row_index = index;
            column = caret - offset;
            break;
        }
        offset += row.len();
    }
    let (mut target_row, mut target_column) = (row_index, column);
    match action {
        "matrix.rowAbove" | "matrix.rowBelow" if rows.len() < 1000 => {
            let at = if action == "matrix.rowAbove" { row_index } else { row_index + 1 };
            rows.insert(at.min(rows.len()), vec![Vec::new(); columns]);
            target_row = at;
        }
        "matrix.colBefore" | "matrix.colAfter" if columns < 64 => {
            let at = if action == "matrix.colBefore" { column } else { column + 1 };
            for row in rows.iter_mut() {
                row.insert(at.min(row.len()), Vec::new());
            }
            target_column = at;
        }
        "matrix.deleteRow" if rows.len() > 1 => {
            rows.remove(row_index.min(rows.len() - 1));
            target_row = row_index.min(rows.len() - 1);
        }
        "matrix.deleteCol" if columns > 1 => {
            for row in rows.iter_mut() {
                if column < row.len() {
                    row.remove(column);
                }
            }
            target_column = column.min(columns - 2);
        }
        _ => {}
    }
    let flat = rows.iter().take(target_row).map(Vec::len).sum::<usize>() + target_column;
    here(flat)
}

fn apply_equation_array_action(rows: &mut Vec<Arg>, caret: usize, action: &str, here: &impl Fn(usize) -> MathPos, inner: MathPos) -> MathPos {
    match action {
        "eqarr.rowAbove" | "eqarr.rowBelow" if rows.len() < 1000 => {
            let at = (if action == "eqarr.rowAbove" { caret } else { caret + 1 }).min(rows.len());
            rows.insert(at, Vec::new());
            here(at)
        }
        "eqarr.deleteRow" if rows.len() > 1 => {
            let index = caret.min(rows.len() - 1);
            rows.remove(index);
            here(index.min(rows.len() - 1))
        }
        _ => inner,
    }
}

/// Set the limit placement of n-ary operators (`None`: Word's default by operator).
pub fn set_limits(nodes: &mut Arg, loc: Option<LimLoc>) {
    for n in nodes.iter_mut() {
        if let MNode::Nary { lim_loc, .. } = n {
            *lim_loc = loc;
        }
    }
}

/// A selection inside an equation: units `start..end` of the argument at `path`.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MathSpan {
    pub path: Vec<(usize, usize)>,
    pub start: usize,
    pub end: usize,
}

impl MathSpan {
    pub fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

/// What a selection from `anchor` to `focus` covers. As in Word, it lies in the innermost
/// argument holding both ends, and an end inside a structure there takes the whole structure:
/// from inside a numerator to the denominator selects the fraction.
pub fn span(root: &Arg, anchor: &MathPos, focus: &MathPos) -> MathSpan {
    let (a, f) = (clamp(root, anchor), clamp(root, focus));
    let k = a.path.iter().zip(&f.path).take_while(|(x, y)| x == y).count();
    let path = a.path.get(..k).map(<[_]>::to_vec).unwrap_or_default();
    let Some(arg) = arg_at(root, &path) else { return MathSpan { path, start: 0, end: 0 } };
    let ends = |p: &MathPos| match p.path.get(k) {
        None => (p.off, p.off),
        Some((n, _)) => {
            let s = node_start(arg, *n);
            (s, s + 1)
        }
    };
    let ((a0, a1), (f0, f1)) = (ends(&a), ends(&f));
    MathSpan { path, start: a0.min(f0), end: a1.max(f1) }
}

/// Delete what `span` covers; the caret goes where it began.
pub fn delete_span(root: &mut Arg, span: &MathSpan) -> MathPos {
    let pos = MathPos { path: span.path.clone(), off: span.start };
    if let Some(a) = arg_at_mut(root, &span.path) {
        let total = units(a);
        let (start, end) = (span.start.min(total), span.end.min(total));
        if start < end {
            let prefix_break = match locate(a, start) {
                Loc::Before(i) if node_start(a, i) == start && end < start + node_units(&a[i]) => match &a[i] {
                    MNode::Run(r) => r.brk,
                    _ => None,
                },
                _ => None,
            };
            // Splitting at the start first leaves the end's unit offset where it was.
            let i = split_at(a, start);
            let j = split_at(a, end).min(a.len());
            if i < j {
                a.drain(i..j);
                if let Some(brk) = prefix_break
                    && let Some(MNode::Run(r)) = a.get_mut(i)
                {
                    r.brk = Some(brk);
                }
            }
        }
        // Tidy only the addressed argument so compatible adjacent runs earlier in an ancestor
        // don't merge and shift `pos.path` indices.
        a.retain(|n| !matches!(n, MNode::Run(r) if r.text.is_empty()));
        let taken = std::mem::take(a);
        *a = merge_shallow(taken);
    }
    clamp(root, &pos)
}

/// A copy of what `span` covers.
pub fn span_nodes(root: &Arg, span: &MathSpan) -> Arg {
    let Some(a) = arg_at(root, &span.path) else { return Vec::new() };
    let mut a = a.clone();
    let total = units(&a);
    let (start, end) = (span.start.min(total), span.end.min(total));
    if start >= end {
        return Vec::new();
    }
    let i = split_at(&mut a, start);
    let j = split_at(&mut a, end).min(a.len());
    a.get(i..j).map(<[_]>::to_vec).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::parse_linear;

    fn lin(a: &Arg) -> String {
        to_linear(a)
    }

    #[test]
    fn typing_and_structures() {
        let mut eq: Arg = Vec::new();
        let mut p = MathPos::default();
        p = insert_text(&mut eq, &p, "x=", TypeStyle::default());
        p = insert_nodes(&mut eq, &p, parse_linear("⬚/⬚"));
        assert_eq!(p.path, vec![(1, 0)], "caret in the numerator");
        p = insert_text(&mut eq, &p, "a", TypeStyle::default());
        p = move_right(&eq, &p).unwrap();
        assert_eq!(p.path, vec![(1, 1)], "then the denominator");
        p = insert_text(&mut eq, &p, "b", TypeStyle::default());
        p = move_right(&eq, &p).unwrap();
        assert_eq!(p, MathPos::new(vec![], 3), "then after the fraction");
        assert_eq!(move_right(&eq, &p), None);
        assert_eq!(lin(&eq), "x=a/b");
        // Up from the denominator reaches the numerator.
        let den = MathPos::new(vec![(1, 1)], 1);
        assert_eq!(move_vertical(&eq, &den, true).unwrap().path, vec![(1, 0)]);
    }

    /// A selection lies in the argument holding both ends; an end inside a structure takes the
    /// whole structure, as in Word.
    #[test]
    fn a_selection_takes_whole_structures_in_the_shared_argument() {
        // x=(a+b)/c+1: x = (fraction) + 1, units 0..5 at the top level; numerator a+b.
        let eq = parse_linear("x=(a+b)/c+1");
        let at = |path: Vec<(usize, usize)>, off| MathPos::new(path, off);
        // Inside one run: the characters between the ends, either way round.
        let s = span(&eq, &at(vec![], 0), &at(vec![], 2));
        assert_eq!((s.path.clone(), s.start, s.end), (vec![], 0, 2));
        assert_eq!(lin(&span_nodes(&eq, &s)), "x=");
        assert_eq!(span(&eq, &at(vec![], 2), &at(vec![], 0)), s);
        // Inside the numerator: part of it.
        let s = span(&eq, &at(vec![(1, 0)], 0), &at(vec![(1, 0)], 2));
        assert_eq!(lin(&span_nodes(&eq, &s)), "a+");
        // From the numerator to the denominator: the whole fraction.
        let s = span(&eq, &at(vec![(1, 0)], 1), &at(vec![(1, 1)], 1));
        assert_eq!((s.path.clone(), s.start, s.end), (vec![], 2, 3));
        assert_eq!(lin(&span_nodes(&eq, &s)), "(a+b)/c");
        // From outside to inside a structure: from the outside end through the whole structure.
        let s = span(&eq, &at(vec![], 1), &at(vec![(1, 0)], 2));
        assert_eq!((s.path.clone(), s.start, s.end), (vec![], 1, 3));
        assert_eq!(lin(&span_nodes(&eq, &s)), "=(a+b)/c");
        // Hostile paths and bounds never panic.
        assert!(span(&eq, &at(vec![(99, 99)], 5), &at(vec![], 999)).is_empty() || !span(&eq, &at(vec![(99, 99)], 5), &at(vec![], 999)).is_empty());
        assert!(span_nodes(&eq, &MathSpan { path: vec![(99, 99)], start: 0, end: 5 }).is_empty());
    }

    #[test]
    fn deleting_a_selection_removes_it_and_keeps_the_rest() {
        let mut eq = parse_linear("x=(a+b)/c+1");
        let p = delete_span(&mut eq, &MathSpan { path: vec![], start: 1, end: 4 });
        assert_eq!(lin(&eq), "x1");
        assert_eq!(p, MathPos::new(vec![], 1));
        let mut eq = parse_linear("x=(a+b)/c+1");
        let p = delete_span(&mut eq, &MathSpan { path: vec![(1, 0)], start: 0, end: 2 });
        assert_eq!(lin(&eq), "x=b/c+1");
        assert_eq!(p, MathPos::new(vec![(1, 0)], 0));
        // Compatible adjacent runs before a nested structure must not shift the returned path.
        let mut eq = vec![
            MNode::Run(MRun { text: "x".into(), ..Default::default() }),
            MNode::Run(MRun { text: "=".into(), ..Default::default() }),
            MNode::Frac {
                num: vec![MNode::Run(MRun { text: "abc".into(), ..Default::default() })],
                den: vec![MNode::Run(MRun { text: "d".into(), ..Default::default() })],
                kind: crate::math::FracKind::Bar,
            },
        ];
        let p = delete_span(&mut eq, &MathSpan { path: vec![(2, 0)], start: 1, end: 2 });
        assert_eq!(lin(&eq), "x=ac/d");
        assert_eq!(p, MathPos::new(vec![(2, 0)], 1));
        // Hostile span never panics.
        let _ = delete_span(&mut eq, &MathSpan { path: vec![(99, 99)], start: 2, end: 99 });
    }

    #[test]
    fn deleting_a_selection_preserves_manual_breaks() {
        // Removing a structure between matching runs keeps the second run's manual break.
        let mut eq = vec![
            MNode::Run(MRun::new("a")),
            MNode::Frac { num: vec![MNode::Run(MRun::new("x"))], den: vec![MNode::Run(MRun::new("y"))], kind: crate::math::FracKind::Bar },
            MNode::Run(MRun { brk: Some(0), ..MRun::new("b") }),
        ];
        let p = delete_span(&mut eq, &MathSpan { path: vec![], start: 1, end: 2 });
        assert_eq!(p, MathPos::new(vec![], 1));
        assert_eq!(eq, vec![MNode::Run(MRun::new("a")), MNode::Run(MRun { brk: Some(0), ..MRun::new("b") })]);

        // Deleting inside a break-bearing run must not duplicate its break onto the tail.
        let mut eq = vec![MNode::Run(MRun { brk: Some(0), ..MRun::new("abc") })];
        let p = delete_span(&mut eq, &MathSpan { path: vec![], start: 1, end: 2 });
        assert_eq!(p, MathPos::new(vec![], 1));
        assert_eq!(eq, vec![MNode::Run(MRun { brk: Some(0), ..MRun::new("ac") })]);

        // Deleting a prefix keeps the break on the remaining part of that run.
        let mut eq = vec![MNode::Run(MRun { brk: Some(2), ..MRun::new("abc") })];
        delete_span(&mut eq, &MathSpan { path: vec![], start: 0, end: 1 });
        assert_eq!(eq, vec![MNode::Run(MRun { brk: Some(2), ..MRun::new("bc") })]);

        // Deleting the whole run removes its break without changing the next run's break.
        let mut eq = vec![MNode::Run(MRun { brk: Some(2), ..MRun::new("abc") }), MNode::Run(MRun { brk: Some(4), ..MRun::new("de") })];
        delete_span(&mut eq, &MathSpan { path: vec![], start: 0, end: 3 });
        assert_eq!(eq, vec![MNode::Run(MRun { brk: Some(4), ..MRun::new("de") })]);

        // Copying a slice from the middle of a break-bearing run drops the leading break.
        let eq = vec![MNode::Run(MRun { brk: Some(0), ..MRun::new("abc") })];
        assert_eq!(span_nodes(&eq, &MathSpan { path: vec![], start: 1, end: 3 }), vec![MNode::Run(MRun::new("bc"))]);
    }

    #[test]
    fn build_up_and_autocorrect() {
        let mut eq: Arg = Vec::new();
        let p = insert_text(&mut eq, &MathPos::default(), "x^2+\\alpha", TypeStyle::default());
        let p = autocorrect(&mut eq, &p).unwrap();
        assert_eq!(lin(&eq), "x^2+α");
        let p = build_up(&mut eq, &p, false).unwrap();
        assert!(matches!(eq[0], MNode::Script { kind: ScriptKind::Sup, .. }), "{eq:#?}");
        assert_eq!(p.off, units(&eq));
        // An unclosed bracket waits.
        let mut eq: Arg = Vec::new();
        let p = insert_text(&mut eq, &MathPos::default(), "(a+b", TypeStyle::default());
        assert!(build_up(&mut eq, &p, false).is_none());
        // LaTeX input.
        let mut eq: Arg = Vec::new();
        let p = insert_text(&mut eq, &MathPos::default(), "\\frac{a}{b}", TypeStyle::default());
        assert!(build_up(&mut eq, &p, true).is_some());
        assert!(matches!(eq[0], MNode::Frac { .. }));
    }

    #[test]
    fn build_up_leaves_a_break_bearing_region_unchanged() {
        let mut eq = vec![MNode::Run(MRun { brk: Some(2), ..MRun::new("a/b+c") })];
        let original = eq.clone();
        assert_eq!(build_up(&mut eq, &MathPos::new(vec![], 3), false), None);
        assert_eq!(eq, original);
    }

    /// #11090: typing after a manual break still builds up, and the break stays where it was: on
    /// the run that starts the line, with the text before it untouched. Also past a structure that
    /// follows the break, and only the last of two breaks is rewritten.
    #[test]
    fn build_up_after_a_manual_break_builds_and_keeps_the_break() {
        let breaks = |a: &Arg| -> Vec<(String, u8)> {
            a.iter().filter_map(|n| if let MNode::Run(r) = n { r.brk.map(|b| (r.text.clone(), b)) } else { None }).collect()
        };
        // Typed into the run that carries the break.
        let mut eq = vec![MNode::Run(MRun::new("a+b")), MNode::Run(MRun { brk: Some(1), ..MRun::new("=c") })];
        let end = MathPos::new(vec![], units(&eq));
        let p = insert_text(&mut eq, &end, "+x/y", TypeStyle::default());
        let p = build_up(&mut eq, &p, false).expect("builds after the break");
        assert!(matches!(eq.last(), Some(MNode::Frac { .. })), "{eq:#?}");
        assert_eq!(eq.first(), Some(&MNode::Run(MRun::new("a+b"))), "before the break untouched");
        assert_eq!(breaks(&eq), [("=c+".to_string(), 1)], "{eq:#?}");
        assert_eq!(lin(&eq), "a+b=c+x/y");
        assert_eq!(p.off, units(&eq));
        // Past a structure after the break, with an earlier break left alone.
        let mut eq = vec![MNode::Run(MRun { brk: Some(0), ..MRun::new("=a") }), MNode::Run(MRun { brk: Some(2), ..MRun::new("+b+") })];
        eq.extend(parse_linear("c/d"));
        let end = MathPos::new(vec![], units(&eq));
        let p = insert_text(&mut eq, &end, "+x/y", TypeStyle::default());
        build_up(&mut eq, &p, false).expect("builds after the break");
        assert!(matches!(eq.last(), Some(MNode::Frac { .. })), "{eq:#?}");
        assert_eq!(breaks(&eq), [("=a".to_string(), 0), ("+b+".to_string(), 2)], "{eq:#?}");
        assert_eq!(lin(&eq), "=a+b+c/d+x/y");
        // A formatted run after the break still ends what is rewritten: it keeps its colour, and
        // the break before it is left as it is.
        let red = MRun { color: Some(crate::props::Rgb(200, 0, 0)), ..MRun::new("q") };
        let mut eq = vec![MNode::Run(MRun { brk: Some(1), ..MRun::new("=a") }), MNode::Run(red.clone()), MNode::Run(MRun::new("+x/y"))];
        let end = MathPos::new(vec![], units(&eq));
        build_up(&mut eq, &end, false).expect("builds after the formatted run");
        assert_eq!(eq.get(..2), Some(&[MNode::Run(MRun { brk: Some(1), ..MRun::new("=a") }), MNode::Run(red)][..]), "{eq:#?}");
        assert!(matches!(eq.last(), Some(MNode::Frac { .. })), "{eq:#?}");
    }

    /// A bracket opened before a manual break and closed after it is left as typed: what follows
    /// the break alone has no opening bracket for it.
    #[test]
    fn build_up_after_a_break_leaves_a_bracket_opened_before_it() {
        let mut eq = vec![MNode::Run(MRun::new("(a+b")), MNode::Run(MRun { brk: Some(1), ..MRun::new("+c") })];
        let end = MathPos::new(vec![], units(&eq));
        let p = insert_text(&mut eq, &end, ")/d", TypeStyle::default());
        let typed = eq.clone();
        assert_eq!(build_up(&mut eq, &p, false), None);
        assert_eq!(eq, typed, "{}", lin(&eq));
        // Brackets opened and closed after the break still build.
        let mut eq = vec![MNode::Run(MRun::new("(a+b")), MNode::Run(MRun { brk: Some(1), ..MRun::new("+(c+e)/d") })];
        let end = MathPos::new(vec![], units(&eq));
        build_up(&mut eq, &end, false).expect("builds after the break");
        assert!(matches!(eq.last(), Some(MNode::Frac { .. })), "{eq:#?}");
        // So do typed brackets after a delimiter built there (`├|a|┤` in linear text).
        let mut eq = vec![MNode::Run(MRun { brk: Some(1), ..MRun::new("=") })];
        eq.extend(parse_linear("├|a|┤"));
        assert!(matches!(eq.last(), Some(MNode::Delim { .. })), "{eq:#?}");
        let end = MathPos::new(vec![], units(&eq));
        let p = insert_text(&mut eq, &end, "+x/y", TypeStyle::default());
        build_up(&mut eq, &p, false).expect("builds after the delimiter");
        assert!(matches!(eq.last(), Some(MNode::Frac { .. })), "{eq:#?}");
        assert!(eq.iter().any(|n| matches!(n, MNode::Delim { .. })), "{eq:#?}");
        // And after a delimiter with only a closing bracket (`rcases`).
        let mut eq = vec![MNode::Run(MRun { brk: Some(1), ..MRun::new("=") })];
        eq.extend(crate::math_latex::parse_latex("\\begin{rcases}a\\end{rcases}"));
        assert!(matches!(eq.last(), Some(MNode::Delim { .. })), "{eq:#?}");
        let end = MathPos::new(vec![], units(&eq));
        let p = insert_text(&mut eq, &end, "+x/y", TypeStyle::default());
        build_up(&mut eq, &p, false).expect("builds after the right-only delimiter");
        assert!(matches!(eq.last(), Some(MNode::Frac { .. })), "{eq:#?}");
        assert!(eq.iter().any(|n| matches!(n, MNode::Delim { .. })), "{eq:#?}");
        // A structure after the break that its linear text wouldn't build back (a numerator `a)`)
        // is not rewritten.
        let frac =
            MNode::Frac { kind: crate::math::FracKind::default(), num: vec![MNode::Run(MRun::new("a)"))], den: vec![MNode::Run(MRun::new("b"))] };
        let mut eq = vec![MNode::Run(MRun { brk: Some(1), ..MRun::new("=") }), frac.clone()];
        let end = MathPos::new(vec![], units(&eq));
        let p = insert_text(&mut eq, &end, "+x/y", TypeStyle::default());
        build_up(&mut eq, &p, false);
        assert!(eq.contains(&frac), "{eq:#?}");
    }

    /// Text longer than the parsers read is not built up over: none of it is lost, after a manual
    /// break or not, in linear format or LaTeX.
    #[test]
    fn build_up_keeps_text_longer_than_the_parser_reads() {
        let long = "a".repeat(20_000);
        for (brk, latex, tail) in [(Some(1), false, "+x/y"), (None, false, "+x/y"), (Some(1), true, "+\\frac{x}{y}")] {
            let mut eq = vec![MNode::Run(MRun { brk, ..MRun::new("=") }), MNode::Run(MRun::new(format!("{long}{tail}")))];
            let typed = lin(&eq);
            let end = MathPos::new(vec![], units(&eq));
            build_up(&mut eq, &end, latex);
            assert_eq!(lin(&eq), typed, "brk {brk:?}, latex {latex}");
        }
    }

    /// LaTeX build-up keeps the structures before the caret: a fraction already built stays a
    /// fraction, after a manual break or not, and what is typed after it still builds. A script
    /// typed after a script still joins it.
    #[test]
    fn latex_build_up_keeps_the_structures_before_it() {
        for (brk, bold) in [(None, false), (Some(1), false), (None, true), (Some(1), true)] {
            let mut eq = vec![MNode::Run(MRun { brk, ..MRun::new("=") })];
            let mut script = crate::math_latex::parse_latex("x_1");
            set_bold_all(&mut script, bold);
            eq.extend(script);
            let end = MathPos::new(vec![], units(&eq));
            let p = insert_text(&mut eq, &end, "^2", TypeStyle::default());
            build_up(&mut eq, &p, true).expect("joins the scripts");
            assert!(matches!(eq.as_slice(), [_, MNode::Script { kind: ScriptKind::SubSup, .. }]), "brk {brk:?}, bold {bold}: {eq:#?}");
            assert_eq!(eq.first(), Some(&MNode::Run(MRun { brk, ..MRun::new("=") })), "brk {brk:?}, bold {bold}: {eq:#?}");
            let mut src = Vec::new();
            bold_chars(&eq, &mut src, 0);
            assert_eq!(src.iter().filter(|&&(_, b)| b).count(), if bold { 2 } else { 0 }, "x and 1 keep their bold: {eq:#?}");
        }
        let fracs = |a: &Arg| a.iter().filter(|n| matches!(n, MNode::Frac { .. })).count();
        for brk in [None, Some(1)] {
            let mut eq = vec![MNode::Run(MRun { brk, ..MRun::new("=") })];
            eq.extend(parse_linear("a/b"));
            eq.push(MNode::Run(MRun::new("+z")));
            let end = MathPos::new(vec![], units(&eq));
            build_up(&mut eq, &end, true);
            assert_eq!((fracs(&eq), lin(&eq)), (1, "=a/b+z".to_string()), "brk {brk:?}: {eq:#?}");
            let end = MathPos::new(vec![], units(&eq));
            let p = insert_text(&mut eq, &end, "+\\frac{x}{y}", TypeStyle::default());
            build_up(&mut eq, &p, true).expect("builds after the fraction");
            assert_eq!(fracs(&eq), 2, "brk {brk:?}: {eq:#?}");
            assert_eq!(eq.first(), Some(&MNode::Run(MRun { brk, ..MRun::new("=") })), "brk {brk:?}: {eq:#?}");
        }
    }

    #[test]
    fn build_up_keeps_a_multi_letter_subscript() {
        // #1609: `dd` typed in a subscript box split into V_d and d on the next space.
        let mut eq: Arg = Vec::new();
        let p = insert_nodes(&mut eq, &MathPos::default(), parse_linear("⬚_⬚"));
        let p = insert_text(&mut eq, &p, "V", TypeStyle::default());
        let p = move_right(&eq, &p).unwrap();
        let p = insert_text(&mut eq, &p, "dd", TypeStyle::default());
        let p = move_right(&eq, &p).unwrap();
        assert_eq!(p, MathPos::new(vec![], 1));
        let built = eq.clone();
        assert_eq!(build_up(&mut eq, &p, false), None);
        assert_eq!(eq, built, "{}", lin(&eq));
    }

    #[test]
    fn backspace_dissolves_and_removes() {
        let mut eq = parse_linear("√x");
        // At the start of the radicand: the radical goes, x stays.
        let p = delete_back(&mut eq, &MathPos::new(vec![(0, 1)], 0));
        assert_eq!(lin(&eq), "x");
        assert_eq!(p, MathPos::new(vec![], 0));
        // An empty structure is removed by backspace after it.
        let mut eq = parse_linear("a+⬚/⬚");
        let p = delete_back(&mut eq, &MathPos::new(vec![], 3));
        assert_eq!(lin(&eq), "a+");
        assert_eq!(p.off, 2);
    }

    #[test]
    fn placeholders_and_numbering() {
        let eq = parse_linear("∑_⬚^⬚▒⬚");
        let p = next_placeholder(&eq, &MathPos::default(), false).unwrap();
        assert_eq!(p.path, vec![(0, 0)]);
        let p = next_placeholder(&eq, &p, false).unwrap();
        assert_eq!(p.path, vec![(0, 1)]);
        let mut eq = parse_linear("E=mc^2");
        let end = MathPos::new(vec![], units(&eq));
        let p = insert_text(&mut eq, &end, "#(1)", TypeStyle::default());
        let _ = build_up(&mut eq, &p, false);
        assert!(number_equation(&mut eq));
        assert_eq!(lin(&eq), "E=mc^2#(1)");
    }

    #[test]
    fn structure_actions_work() {
        let mut eq = parse_linear("■(a&b@c&d)");
        let p = MathPos::new(vec![(0, 3)], 0);
        let acts = structure_actions(&eq, &p);
        assert!(acts.iter().any(|a| a.1 == "matrix.rowBelow"));
        let p = apply_structure(&mut eq, &p, 0, "matrix.rowBelow").unwrap();
        let p = apply_structure(&mut eq, &p, 0, "matrix.colAfter").unwrap();
        assert_eq!(lin(&eq), "■(a&b&@c&d&@&&)");
        let _ = apply_structure(&mut eq, &p, 0, "matrix.deleteRow").unwrap();
        let mut eq = parse_linear("√x");
        let p = apply_structure(&mut eq, &MathPos::new(vec![(0, 1)], 1), 0, "rad.toggleDegree").unwrap();
        assert_eq!(p.path, vec![(0, 0)], "caret into the degree");
        let mut eq = parse_linear("a+(b)");
        apply_structure(&mut eq, &MathPos::new(vec![(1, 0)], 0), 0, "remove").unwrap();
        assert_eq!(lin(&eq), "a+b");
        // Every action on every structure, at hostile positions, never panics.
        let all = parse_linear("x=(-b±√(3&b^2-4ac))/2a+∑_(i=1)^n▒i+■(a&b@c&d)+█(x@y)+⏞(a)+¯(b)+x_1^2+(a│b)");
        let mut paths = Vec::new();
        arg_paths(&all, &mut Vec::new(), &mut paths, 0);
        for path in paths {
            let p = MathPos::new(path, 0);
            for (level, act, _) in structure_actions(&all, &p) {
                let mut e = all.clone();
                let _ = apply_structure(&mut e, &p, level, act);
                let _ = apply_structure(&mut e, &p, level + 5, act);
            }
        }
    }

    #[test]
    fn hostile_positions_never_panic() {
        let mut eq = parse_linear("x=(-b±√(b^2-4ac))/2a+■(a&b@c&d)");
        let bad = [MathPos::new(vec![(99, 99)], 5), MathPos::new(vec![(1, 9)], 999), MathPos::new(vec![(0, 0); 300], 0), MathPos::default()];
        for p in &bad {
            let _ = move_left(&eq, p);
            let _ = move_right(&eq, p);
            let _ = move_vertical(&eq, p, true);
            let _ = home_end(&eq, p, true);
            let _ = next_placeholder(&eq, p, false);
            let _ = insert_text(&mut eq.clone(), p, "é", TypeStyle { nor: true, ..Default::default() });
            let _ = insert_nodes(&mut eq.clone(), p, parse_linear("⬚/⬚"));
            let _ = delete_back(&mut eq.clone(), p);
            let _ = delete_forward(&mut eq.clone(), p);
            let _ = build_up(&mut eq, p, false);
            let _ = autocorrect(&mut eq, p);
        }
        // Walk the whole equation both ways: always terminates.
        let mut p = MathPos::default();
        for _ in 0..500 {
            match move_right(&eq, &p) {
                Some(n) => p = n,
                None => break,
            }
        }
        assert_eq!(p, MathPos::new(vec![], units(&eq)));
        for _ in 0..500 {
            match move_left(&eq, &p) {
                Some(n) => p = n,
                None => break,
            }
        }
        assert_eq!(p, MathPos::default());
    }

    /// Each run with whether it is bold, in reading order.
    fn bold_runs(eq: &Arg) -> Vec<(String, bool)> {
        let mut eq = eq.clone();
        let mut out = Vec::new();
        each_run_mut(&mut eq, &mut |r| out.push((r.text.clone(), is_bold(r))));
        out
    }

    #[test]
    fn bold_off_keeps_an_explicit_italic() {
        // #10462: an italic capital Greek letter (upright by default) stays italic.
        let mut r = MRun { sty: Some(MSty::Italic), ..MRun::new("Γ") };
        set_bold(&mut r, true);
        set_bold(&mut r, false);
        assert_eq!(r.sty, Some(MSty::Italic));
        let mut r = MRun::new("x");
        set_bold(&mut r, true);
        set_bold(&mut r, false);
        assert_eq!(r.sty, None, "the math default comes back");
    }

    #[test]
    fn bold_round_trip_keeps_each_letters_default_italic() {
        // #10462: Γ is upright by default; Bold must not slant it, and Bold off must give each
        // letter of `x`, `Γ` and `xΓ` back its own style.
        fn chars(eq: &Arg) -> Vec<(char, Option<MSty>)> {
            let mut eq = eq.clone();
            let mut out = Vec::new();
            each_run_mut(&mut eq, &mut |r| out.extend(r.text.chars().map(|c| (c, r.sty))));
            out
        }
        for text in ["x", "Γ", "xΓ"] {
            let mut eq: Arg = vec![MNode::Run(MRun::new(text))];
            let before = chars(&eq);
            set_bold_all(&mut eq, true);
            for (c, sty) in chars(&eq) {
                assert!(matches!(sty, Some(MSty::Bold | MSty::BoldItalic)), "{text}: {c} is bold");
                assert_eq!(sty == Some(MSty::BoldItalic), c == 'x', "{text}: {c} keeps its slant");
            }
            set_bold_all(&mut eq, false);
            assert_eq!(chars(&eq), before, "{text}");
        }
    }

    #[test]
    fn bold_keeps_letters_upright_in_a_function_name() {
        // `sin^x a`: the `x` sits in the function name's superscript, which sets it upright.
        // Bold must not slant it, while the argument `a` stays slanted; Bold off keeps `x`
        // upright and gives `sin` and `a` back their own styles.
        fn chars(eq: &Arg) -> Vec<(char, Option<MSty>)> {
            let mut eq = eq.clone();
            let mut out = Vec::new();
            each_run_mut(&mut eq, &mut |r| out.extend(r.text.chars().map(|c| (c, r.sty))));
            out
        }
        let mut eq = crate::math_linear::parse("sin^x a");
        assert!(matches!(eq.as_slice(), [MNode::Func { .. }]), "{eq:#?}");
        let before = chars(&eq);
        set_bold_all(&mut eq, true);
        let after = chars(&eq);
        let sty_of = |c: char| after.iter().find(|(d, _)| *d == c).map(|(_, s)| *s);
        assert_eq!(sty_of('x'), Some(Some(MSty::Bold)), "x is bold and upright: {after:?}");
        assert_eq!(sty_of('a'), Some(Some(MSty::BoldItalic)), "a is bold and slanted: {after:?}");
        set_bold_all(&mut eq, false);
        for ((c, sty), (_, was)) in chars(&eq).into_iter().zip(before) {
            if c == 'x' {
                // Plain or the default: both set upright in a function name.
                assert!(matches!(sty, None | Some(MSty::Plain)), "x stays upright: {sty:?}");
            } else {
                assert_eq!(sty, was, "{c}");
            }
        }
    }

    /// The style of the run holding `c`, if any.
    fn sty_of(eq: &Arg, c: char) -> Option<Option<MSty>> {
        let mut eq = eq.clone();
        let mut out = None;
        each_run_mut(&mut eq, &mut |r| {
            if out.is_none() && r.text.contains(c) {
                out = Some(r.sty);
            }
        });
        out
    }

    #[test]
    fn bold_typing_keeps_letters_upright_in_a_function_name() {
        // `sin^⬚ a`: Bold typed in the empty superscript of the function name stays upright,
        // as the same letter typed without Bold is; in ordinary math it is slanted.
        let mut eq = crate::math_linear::parse("sin^x a");
        let Some(MNode::Func { name, .. }) = eq.first_mut() else { panic!("{eq:#?}") };
        let Some(MNode::Script { sup, .. }) = name.first_mut() else { panic!("{name:#?}") };
        sup.clear();
        let pos = MathPos { path: vec![(0, 0), (0, 2)], off: 0 };
        assert_eq!(arg_at(&eq, &pos.path).map(|a| a.len()), Some(0), "{eq:#?}");
        let bold = TypeStyle { bold: Some(true), ..Default::default() };
        insert_text(&mut eq, &pos, "x", bold);
        assert_eq!(sty_of(&eq, 'x'), Some(Some(MSty::Bold)), "x is bold and upright: {eq:#?}");
        let mut plain: Arg = Vec::new();
        insert_text(&mut plain, &MathPos::default(), "x", bold);
        assert_eq!(sty_of(&plain, 'x'), Some(Some(MSty::BoldItalic)), "ordinary x is slanted");
    }

    #[test]
    fn build_up_keeps_bold_letters_upright_in_a_function_name() {
        // Plain `sin^`, bold `x`, plain `⁡a`: built up, `x` is in the function name and stays
        // upright, as it does when everything is bold; the argument `a` stays slanted.
        let mut eq: Arg = Vec::new();
        let p = insert_text(&mut eq, &MathPos::default(), "sin^", TypeStyle::default());
        let p = insert_text(&mut eq, &p, "x", TypeStyle { bold: Some(true), ..Default::default() });
        let p = insert_text(&mut eq, &p, "\u{2061}a", TypeStyle { bold: Some(false), ..Default::default() });
        build_up(&mut eq, &p, false).unwrap();
        assert!(matches!(eq.as_slice(), [MNode::Func { .. }]), "{eq:#?}");
        assert_eq!(sty_of(&eq, 'x'), Some(Some(MSty::Bold)), "x is bold and upright: {eq:#?}");
        assert_eq!(sty_of(&eq, 'a'), Some(None), "a keeps the default slant: {eq:#?}");
    }

    #[test]
    fn bold_off_keeps_an_italic_function_name_slanted() {
        // An explicitly italic function name (`\mathit{\sin a}`) is slanted although a function
        // name sets default-style letters upright; Bold on then off must keep it italic.
        let mut eq = crate::math_linear::parse("sin a");
        let Some(MNode::Func { name, .. }) = eq.first_mut() else { panic!("{eq:#?}") };
        for n in name.iter_mut() {
            if let MNode::Run(r) = n {
                r.sty = Some(MSty::Italic);
            }
        }
        set_bold_all(&mut eq, true);
        set_bold_all(&mut eq, false);
        let Some(MNode::Func { name, .. }) = eq.first() else { panic!("{eq:#?}") };
        assert!(!name.is_empty());
        for n in name {
            if let MNode::Run(r) = n {
                assert_eq!(r.sty, Some(MSty::Italic), "{} stays italic", r.text);
            }
        }
    }

    #[test]
    fn build_up_keeps_bold_and_plain_operands_together() {
        // #10462: `a`, then Bold, then `/b`: one fraction a/b, its denominator bold.
        let mut eq: Arg = Vec::new();
        let p = insert_text(&mut eq, &MathPos::default(), "a", TypeStyle::default());
        let p = insert_text(&mut eq, &p, "/b", TypeStyle { bold: Some(true), ..Default::default() });
        build_up(&mut eq, &p, false).unwrap();
        assert!(matches!(eq.as_slice(), [MNode::Frac { .. }]), "{eq:#?}");
        assert_eq!(bold_runs(&eq), vec![("a".to_string(), false), ("b".to_string(), true)]);
        // A fraction with bold in it keeps it when typing after it builds up.
        let p = insert_text(&mut eq, &MathPos::new(vec![], 1), "+c/d", TypeStyle::default());
        build_up(&mut eq, &p, false).unwrap();
        assert!(eq.iter().filter(|n| matches!(n, MNode::Frac { .. })).count() == 2, "{eq:#?}");
        assert!(bold_runs(&eq).iter().any(|r| r == &("b".to_string(), true)), "{:?}", bold_runs(&eq));
        assert!(bold_runs(&eq).iter().any(|r| r.0.contains('d') && !r.1));
    }

    #[test]
    fn build_up_with_bold_reads_a_superscript_typed_before_its_subscript() {
        // Bold `x`, then plain `^2_i `: the script is read base, subscript, superscript, but
        // was typed x, 2, i; it still builds up, with only `x` bold.
        let mut eq: Arg = Vec::new();
        let p = insert_text(&mut eq, &MathPos::default(), "x", TypeStyle { bold: Some(true), ..Default::default() });
        let p = insert_text(&mut eq, &p, "^2_i", TypeStyle { bold: Some(false), ..Default::default() });
        build_up(&mut eq, &p, false).unwrap();
        assert!(matches!(eq.as_slice(), [MNode::Script { kind: ScriptKind::SubSup, .. }]), "{eq:#?}");
        let runs = bold_runs(&eq);
        assert!(runs.contains(&("x".to_string(), true)), "{runs:?}");
        assert!(runs.iter().filter(|r| r.1).count() == 1, "{runs:?}");
    }

    #[test]
    fn typing_bold_follows_the_run_typing_joins() {
        // #10462: before a bold run at the start, typing joins it.
        let mut eq: Arg = Vec::new();
        let p = insert_text(&mut eq, &MathPos::default(), "x", TypeStyle { bold: Some(true), ..Default::default() });
        let home = MathPos::default();
        assert!(typing_bold(&eq, &home, TypeStyle::default()));
        let p2 = insert_text(&mut eq, &home, "y", TypeStyle::default());
        assert!(bold_runs(&eq).iter().all(|r| r.1), "{:?}", bold_runs(&eq));
        assert!(typing_bold(&eq, &p2, TypeStyle::default()) && typing_bold(&eq, &p, TypeStyle::default()));
        assert!(!typing_bold(&eq, &home, TypeStyle { bold: Some(false), ..Default::default() }));
    }
}
