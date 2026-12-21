//! Property-based tests for LaTeX equation build-up and literal n-ary parsing (#2819).

use proptest::collection::vec;
use proptest::prelude::{BoxedStrategy, Just, ProptestConfig, Strategy, prop_assert, prop_assert_eq, prop_oneof};
use proptest::proptest;
use wordcraft_doc::math::{Arg, ColJc, FracKind, LimLoc, MAX_DEPTH, MNode, MRun, MScr, MSty, ScriptKind, is_nary_char, merge_runs};
use wordcraft_doc::math_edit::{
    MathPos, TypeStyle, autocorrect, build_up, child, child_count, clamp, delete_back, each_run_mut, insert_text, is_bold, move_left, move_right,
    move_vertical, units,
};
use wordcraft_doc::math_latex::{parse_latex, to_latex};
use wordcraft_doc::math_symbols::SYMBOLS;
use wordcraft_doc::props::Rgb;

/// Small atomic LaTeX expressions that never start with a postfix operator.
fn arb_atom_latex() -> BoxedStrategy<String> {
    prop_oneof![
        Just("x".to_string()),
        Just("y".to_string()),
        Just("z".to_string()),
        Just("a".to_string()),
        Just("b".to_string()),
        Just("n".to_string()),
        Just("10".to_string()),
        Just("256".to_string()),
        Just(r"\alpha".to_string()),
        Just(r"\pi".to_string()),
    ]
    .boxed()
}

/// Multi-character script arguments that previously broke when re-parsed from UnicodeMath.
fn arb_script_arg() -> BoxedStrategy<String> {
    prop_oneof![
        Just("10".to_string()),
        Just("256".to_string()),
        Just("-x".to_string()),
        Just("-2".to_string()),
        Just("+n-1".to_string()),
        Just("2x".to_string()),
        Just("i+1".to_string()),
        Just("n-1".to_string()),
        Just("dx".to_string()),
        Just(r"\alpha".to_string()),
        Just(r"\pi".to_string()),
        Just("a".to_string()),
    ]
    .boxed()
}

/// Recursive LaTeX expression generator (bounded depth) covering structures users type in LaTeX mode.
fn arb_latex_expr(depth: u32) -> BoxedStrategy<String> {
    let leaf = prop_oneof![
        arb_atom_latex(),
        (arb_atom_latex(), arb_script_arg()).prop_map(|(b, s)| format!("{b}^{{{s}}}")),
        (arb_atom_latex(), arb_script_arg()).prop_map(|(b, s)| format!("{b}_{{{s}}}")),
        (arb_atom_latex(), arb_script_arg(), arb_script_arg()).prop_map(|(b, sub, sup)| format!("{b}_{{{sub}}}^{{{sup}}}")),
        Just(r"\text{a b}".to_string()),
        Just(r"\mathrm{dx}".to_string()),
        Just(r"\mathbf{v}".to_string()),
        Just(r"\mathit{u}".to_string()),
        Just(r"\mathbb{R}".to_string()),
        Just(r"\mathcal{L}".to_string()),
        Just(r"a\_b".to_string()),
        Just(r"\{x\}".to_string()),
        Just("a + b".to_string()),
        Just("x = y".to_string()),
        Just(r"\int_{0}^{1} x".to_string()),
        Just(r"\sum_{i=1}^{n} i".to_string()),
        Just(r"\prod_{k=1}^{n} k".to_string()),
        Just(r"\iint x".to_string()),
        Just(r"\oint x".to_string()),
        Just("∫_{0}^{1} x".to_string()),
        Just("∑_{i=1}^{n} i".to_string()),
        Just("∏_{k=1}^{n} k".to_string()),
        Just("⨌ x".to_string()),
        Just(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}".to_string()),
        Just(r"\begin{cases} a & b \\ c & d \end{cases}".to_string()),
    ]
    .boxed();

    if depth == 0 {
        return leaf;
    }

    let inner = arb_latex_expr(depth - 1);
    let inner2 = arb_latex_expr(depth - 1);
    prop_oneof![
        3 => leaf,
        2 => (inner.clone(), inner2.clone()).prop_map(|(a, b)| format!(r"\frac{{{a}}}{{{b}}}")),
        1 => (inner.clone(), inner2.clone()).prop_map(|(a, b)| format!(r"\binom{{{a}}}{{{b}}}")),
        1 => (inner.clone(), inner2.clone()).prop_map(|(a, b)| format!(r"\genfrac{{}}{{}}{{0pt}}{{}}{{{a}}}{{{b}}}")),
        2 => inner.clone().prop_map(|e| format!(r"\sqrt{{{e}}}")),
        1 => inner.clone().prop_map(|e| format!(r"\sqrt[3]{{{e}}}")),
        2 => inner.clone().prop_map(|e| format!(r"\left({e}\right)")),
        1 => inner.clone().prop_map(|e| format!(r"\left[{e}\right]")),
        1 => inner.clone().prop_map(|e| format!(r"\left\{{{e}\right.")),
        1 => (inner.clone(), inner2.clone()).prop_map(|(a, b)| format!(r"\left({a}\middle|{b}\right)")),
        1 => inner.clone().prop_map(|e| format!(r"\sin{{{e}}}")),
        1 => inner.clone().prop_map(|e| format!(r"\cos{{{e}}}")),
        1 => inner.clone().prop_map(|e| format!(r"\lim_{{n\to\infty}}{{{e}}}")),
        1 => inner.clone().prop_map(|e| format!(r"\operatorname*{{argmin}}_{{x}}{{{e}}}")),
        1 => inner.clone().prop_map(|e| format!(r"\hat{{{e}}}")),
        1 => inner.clone().prop_map(|e| format!(r"\vec{{{e}}}")),
        1 => inner.clone().prop_map(|e| format!(r"\overline{{{e}}}")),
        1 => inner.clone().prop_map(|e| format!(r"\underline{{{e}}}")),
        1 => inner.clone().prop_map(|e| format!(r"\boxed{{{e}}}")),
        1 => (inner.clone(), arb_script_arg()).prop_map(|(e, k)| format!(r"\overbrace{{{e}}}^{{{k}}}")),
        1 => (inner.clone(), arb_script_arg()).prop_map(|(e, k)| format!(r"\underbrace{{{e}}}_{{{k}}}")),
        1 => (arb_script_arg(), inner.clone()).prop_map(|(a, b)| format!(r"\overset{{{a}}}{{{b}}}")),
        1 => (arb_script_arg(), inner.clone()).prop_map(|(a, b)| format!(r"\underset{{{a}}}{{{b}}}")),
        1 => (arb_atom_latex(), arb_atom_latex(), arb_atom_latex()).prop_map(|(a, b, c)| format!("{a}^{{{b}^{{{c}}}}}")),
    ]
    .boxed()
}

/// Directly constructed math runs, including styles that `to_linear` cannot encode.
fn arb_math_run() -> BoxedStrategy<MRun> {
    prop_oneof![
        Just(MRun::new("x")),
        Just(MRun::new("-x")),
        Just(MRun::new("10")),
        Just(MRun::plain("sin")),
        Just(MRun { text: "text".into(), nor: true, sty: Some(MSty::Plain), ..Default::default() }),
        Just(MRun { text: "_".into(), lit: true, ..Default::default() }),
        Just(MRun { text: "R".into(), scr: MScr::DoubleStruck, ..Default::default() }),
        Just(MRun { text: "v".into(), sty: Some(MSty::Bold), ..Default::default() }),
        Just(MRun { text: "c".into(), color: Some(Rgb(0xC0, 0x00, 0x00)), ..Default::default() }),
        Just(MRun { text: "s".into(), size: Some(14.0), ..Default::default() }),
    ]
    .boxed()
}

/// Directly constructed `MNode`s covering variants that neither `to_linear` nor `to_latex` round-trips losslessly.
fn arb_structure_node(depth: u32) -> BoxedStrategy<MNode> {
    let base_arg = || vec![MNode::Run(MRun::new("x"))];
    let leaf_node = prop_oneof![
        Just(MNode::Frac { kind: FracKind::Bar, num: vec![MNode::Run(MRun::new("a"))], den: vec![MNode::Run(MRun::new("b"))] }),
        Just(MNode::Frac { kind: FracKind::Skewed, num: vec![MNode::Run(MRun::new("a"))], den: vec![MNode::Run(MRun::new("b"))] }),
        Just(MNode::Frac { kind: FracKind::Linear, num: vec![MNode::Run(MRun::new("a"))], den: vec![MNode::Run(MRun::new("b"))] }),
        Just(MNode::Frac { kind: FracKind::NoBar, num: vec![MNode::Run(MRun::new("n"))], den: vec![MNode::Run(MRun::new("k"))] }),
        Just(MNode::Script {
            kind: ScriptKind::Sup,
            base: vec![MNode::Run(MRun::new("e"))],
            sub: Vec::new(),
            sup: vec![MNode::Run(MRun::new("-x"))]
        }),
        Just(MNode::Script {
            kind: ScriptKind::Sub,
            base: vec![MNode::Run(MRun::new("x"))],
            sub: vec![MNode::Run(MRun::new("10"))],
            sup: Vec::new()
        }),
        Just(MNode::Script {
            kind: ScriptKind::SubSup,
            base: vec![MNode::Run(MRun::new("x"))],
            sub: vec![MNode::Run(MRun::new("i"))],
            sup: vec![MNode::Run(MRun::new("10"))],
        }),
        Just(MNode::Script {
            kind: ScriptKind::Pre,
            base: vec![MNode::Run(MRun::new("X"))],
            sub: vec![MNode::Run(MRun::new("1"))],
            sup: vec![MNode::Run(MRun::new("2"))],
        }),
        Just(MNode::Rad { deg: vec![MNode::Run(MRun::new("3"))], deg_hide: false, e: base_arg() }),
        Just(MNode::Nary {
            chr: '∫',
            lim_loc: Some(LimLoc::SubSup),
            grow: true,
            sub_hide: false,
            sup_hide: false,
            sub: vec![MNode::Run(MRun::new("0"))],
            sup: vec![MNode::Run(MRun::new("1"))],
            e: Vec::new(),
        }),
        Just(MNode::Nary {
            chr: '∫',
            lim_loc: Some(LimLoc::SubSup),
            grow: true,
            sub_hide: false,
            sup_hide: false,
            sub: vec![MNode::Run(MRun::new("0"))],
            sup: vec![MNode::Run(MRun::new("1"))],
            e: vec![MNode::Run(MRun::new("t"))],
        }),
        Just(MNode::Nary { chr: '∑', lim_loc: None, grow: false, sub_hide: true, sup_hide: true, sub: Vec::new(), sup: Vec::new(), e: Vec::new() }),
        Just(MNode::Delim { beg: Some('('), end: Some(')'), sep: None, grow: false, shp_match: true, elems: vec![base_arg()] }),
        Just(MNode::Func { name: vec![MNode::Run(MRun::plain("sin"))], e: base_arg() }),
        Just(MNode::Lim { upper: false, e: vec![MNode::Run(MRun::plain("lim"))], lim: vec![MNode::Run(MRun::new("n"))] }),
        Just(MNode::Acc { chr: '\u{302}', e: base_arg() }),
        Just(MNode::Bar { top: true, e: base_arg() }),
        Just(MNode::BorderBox { hide: [true, false, true, false], strike: [false, true, false, false], e: base_arg() }),
        Just(MNode::Boxed { e: base_arg() }),
        Just(MNode::GroupChr { chr: '⏞', top: true, e: base_arg() }),
        Just(MNode::Phant { show: false, zero_wid: true, zero_asc: false, zero_desc: false, e: base_arg() }),
        Just(MNode::Matrix {
            rows: vec![vec![vec![MNode::Run(MRun::new("a"))], vec![MNode::Run(MRun::new("b"))]]],
            col_jc: vec![ColJc::Left, ColJc::Right],
        }),
        Just(MNode::EqArr { rows: vec![vec![MNode::Run(MRun::new("a=b"))], vec![MNode::Run(MRun::new("c=d"))]] }),
    ]
    .boxed();

    if depth == 0 {
        return leaf_node;
    }

    let child_arg = arb_structure_node(depth - 1).prop_map(|n| vec![n]);
    prop_oneof![
        4 => leaf_node,
        1 => (child_arg.clone(), child_arg.clone()).prop_map(|(num, den)| MNode::Frac { kind: FracKind::Bar, num, den }),
        1 => child_arg.clone().prop_map(|sup| MNode::Script { kind: ScriptKind::Sup, base: vec![MNode::Run(MRun::new("e"))], sub: Vec::new(), sup }),
        1 => child_arg.prop_map(|e| MNode::Delim { beg: Some('['), end: Some(']'), sep: None, grow: false, shp_match: false, elems: vec![e] }),
    ]
    .boxed()
}

/// Non-empty prefix ending in a non-run structure or an incompatible (`nor`/`lit`) run,
/// so `insert_text` never merges newly typed plain characters into the prefix's last node.
fn arb_protected_prefix() -> BoxedStrategy<Arg> {
    let tail = prop_oneof![
        3 => arb_structure_node(1),
        1 => Just(MNode::Run(MRun { text: "note".into(), nor: true, sty: Some(MSty::Plain), ..Default::default() })),
        1 => Just(MNode::Run(MRun { text: "_".into(), lit: true, ..Default::default() })),
    ];
    let head = prop_oneof![arb_structure_node(0), arb_math_run().prop_map(MNode::Run)];
    (vec(head, 0..=2), tail)
        .prop_map(|(mut h, t)| {
            h.push(t);
            merge_runs(h)
        })
        .boxed()
}

/// Categories of postfix LaTeX suffixes typed immediately after an existing node.
#[derive(Clone, Copy, Debug)]
enum PostfixKind {
    Sup,
    StackedSup,
    Sub,
    SubSup,
    SupSub,
    Limits,
    Nolimits,
}

fn arb_postfix_latex() -> BoxedStrategy<(PostfixKind, String)> {
    prop_oneof![
        (arb_script_arg(), proptest::bool::ANY)
            .prop_map(|(s, tail)| (PostfixKind::Sup, if tail { format!("^{{{s}}} + y") } else { format!("^{{{s}}}") })),
        (arb_script_arg(), proptest::bool::ANY)
            .prop_map(|(s, tail)| (PostfixKind::Sub, if tail { format!("_{{{s}}} + y") } else { format!("_{{{s}}}") })),
        (arb_script_arg(), arb_script_arg(), proptest::bool::ANY).prop_map(|(a, b, op_tail)| {
            (PostfixKind::SubSup, if op_tail { format!("_{{{a}}}^{{{b}}} x + y") } else { format!("_{{{a}}}^{{{b}}}") })
        }),
        (arb_script_arg(), arb_script_arg()).prop_map(|(a, b)| (PostfixKind::SupSub, format!("^{{{a}}}_{{{b}}}"))),
        (arb_script_arg(), arb_script_arg()).prop_map(|(a, b)| (PostfixKind::StackedSup, format!("^{{{a}}}^{{{b}}}"))),
        (arb_script_arg(), arb_script_arg()).prop_map(|(a, b)| (PostfixKind::Limits, format!(r"\limits_{{{a}}}^{{{b}}}"))),
        arb_script_arg().prop_map(|a| (PostfixKind::Nolimits, format!(r"\nolimits_{{{a}}}"))),
    ]
    .boxed()
}

/// Incomplete LaTeX inputs with unbalanced unescaped braces.
fn arb_incomplete_latex() -> BoxedStrategy<String> {
    prop_oneof![
        arb_script_arg().prop_map(|s| format!("x^{{{s}")),
        arb_script_arg().prop_map(|s| format!(r"\frac{{{s}}}{{c")),
        Just(r"\text{for all".to_string()),
        Just("}{".to_string()),
        Just("x^}".to_string()),
        Just("a{b{c}".to_string()),
    ]
    .boxed()
}

/// Hostile LaTeX token soups for fuzzing stability and caret invariants.
fn arb_hostile_latex() -> BoxedStrategy<String> {
    const PIECES: &[&str] = &[
        "\\",
        "{",
        "}",
        "^",
        "_",
        "(",
        ")",
        "/",
        "∫",
        "∑",
        "∏",
        "⨌",
        "#",
        "&",
        "~",
        "a",
        "x",
        "1",
        "0",
        " ",
        r"\frac",
        r"\sqrt",
        r"\left",
        r"\right",
        r"\limits",
        r"\nolimits",
        r"\_",
        r"\{",
        r"\}",
    ];
    vec(proptest::sample::select(PIECES), 0..=16).prop_map(|parts| parts.concat()).boxed()
}

fn tree_depth(a: &[MNode]) -> usize {
    let mut best = 0;
    let mut stack: Vec<(&MNode, usize)> = a.iter().map(|n| (n, 1)).collect();
    while let Some((n, d)) = stack.pop() {
        best = best.max(d);
        for c in 0..child_count(n) {
            if let Some(ch) = child(n, c) {
                stack.extend(ch.iter().map(|x| (x, d + 1)));
            }
        }
    }
    best
}

fn collect_runs_bold(a: &[MNode]) -> Vec<(String, Option<MSty>, bool)> {
    let mut cloned = a.to_vec();
    let mut out = Vec::new();
    each_run_mut(&mut cloned, &mut |r| out.push((r.text.clone(), r.sty, is_bold(r))));
    out
}

fn assert_runs_bold(a: &[MNode], want_bold: bool, label: &str) -> Result<(), proptest::test_runner::TestCaseError> {
    let runs = collect_runs_bold(a);
    for (text, _, b) in &runs {
        if !text.trim().is_empty() {
            prop_assert_eq!(*b, want_bold, "{}: run {:?} had bold={}, expected {} ({:?})", label, text, b, want_bold, runs);
        }
    }
    Ok(())
}

fn arb_optional_bold() -> BoxedStrategy<Option<bool>> {
    prop_oneof![Just(None), Just(Some(false)), Just(Some(true))].boxed()
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn latex_build_up_is_idempotent_at_every_caret_position(expr in arb_latex_expr(2)) {
        let original = parse_latex(&expr);
        let mut positions = Vec::new();
        let mut p = MathPos::default();
        positions.push(p.clone());
        for _ in 0..500 {
            let Some(next) = move_right(&original, &p) else { break };
            p = next;
            positions.push(p.clone());
        }
        let mut back = p;
        for _ in 0..500 {
            let Some(prev) = move_left(&original, &back) else { break };
            back = prev;
            positions.push(back.clone());
        }
        for pos in positions {
            let mut eq = original.clone();
            let got = build_up(&mut eq, &pos, true);
            prop_assert_eq!(got, None, "expr={:?} pos={:?}", expr, pos);
            prop_assert_eq!(&eq, &original, "expr={:?} pos={:?}", expr, pos);
        }
    }

    #[test]
    fn latex_build_up_never_mutates_existing_structures_when_typing_after_them(
        prefix in arb_protected_prefix(),
        suffix in arb_latex_expr(2),
        bold in arb_optional_bold(),
    ) {
        let mut eq = prefix.clone();
        let end = MathPos::new(Vec::new(), units(&eq));
        let style = TypeStyle { nor: false, bold };
        let caret = insert_text(&mut eq, &end, &suffix, style);
        let res = build_up(&mut eq, &caret, true);
        let expects_build = suffix.chars().any(|c| matches!(c, '\\' | '^' | '_') || is_nary_char(c));
        if expects_build {
            prop_assert!(res.is_some(), "expected build-up for suffix={:?} after prefix={:?}", suffix, prefix);
        }
        let merged_tail = match (prefix.last(), eq.get(prefix.len().saturating_sub(1))) {
            (Some(MNode::Run(p)), Some(MNode::Run(e))) => {
                e.sty == p.sty
                    && e.scr == p.scr
                    && e.nor == p.nor
                    && e.lit == p.lit
                    && e.size == p.size
                    && e.color == p.color
                    && e.font == p.font
                    && e.brk == p.brk
                    && e.text.starts_with(&p.text)
                    && e.text.len() > p.text.len()
            }
            _ => false,
        };
        if merged_tail {
            prop_assert_eq!(&eq[..prefix.len() - 1], &prefix[..prefix.len() - 1], "prefix before tail mutated for suffix={:?}", suffix);
        } else {
            prop_assert!(eq.len() >= prefix.len(), "prefix vanished: suffix={:?} eq={:?}", suffix, eq);
            prop_assert_eq!(&eq[..prefix.len()], prefix.as_slice(), "prefix mutated for suffix={:?}", suffix);
        }
        if let Some(p) = res {
            prop_assert_eq!(&clamp(&eq, &p), &p);
            prop_assert!(p.path.is_empty());
            prop_assert_eq!(p.off, units(&eq));
        }
    }

    #[test]
    fn latex_postfix_scripts_attach_to_preceding_node_without_altering_it(
        prev in arb_structure_node(1),
        (kind, postfix) in arb_postfix_latex(),
        bold in arb_optional_bold(),
    ) {
        let mut eq = vec![prev.clone()];
        let style = TypeStyle { nor: false, bold };
        let want_bold = bold.unwrap_or(false);
        let caret = insert_text(&mut eq, &MathPos::new(Vec::new(), 1), &postfix, style);
        let res = build_up(&mut eq, &caret, true);

        let effective_kind = match (&prev, kind) {
            (MNode::Nary { e, .. }, _) if e.is_empty() => kind,
            (_, PostfixKind::Limits) => PostfixKind::SubSup,
            (_, PostfixKind::Nolimits) => PostfixKind::Sub,
            _ => kind,
        };

        match (&prev, effective_kind) {
            (MNode::Nary { chr, grow, sub: prev_sub, sup: prev_sup, e, .. }, _) if e.is_empty() => {
                prop_assert!(res.is_some(), "expected n-ary postfix build-up for {:?}", postfix);
                let Some(MNode::Nary { chr: c2, grow: g2, lim_loc, sub_hide, sup_hide, sub, sup, e: nary_e }) = eq.first() else {
                    prop_assert!(false, "expected Nary, got {:?}", eq);
                    return Ok(());
                };
                prop_assert_eq!(c2, chr);
                prop_assert_eq!(g2, grow);
                if matches!(kind, PostfixKind::Limits) {
                    prop_assert_eq!(*lim_loc, Some(LimLoc::UndOvr));
                }
                if matches!(kind, PostfixKind::Nolimits) {
                    prop_assert_eq!(*lim_loc, Some(LimLoc::SubSup));
                }
                let sub_replaced =
                    matches!(kind, PostfixKind::Sub | PostfixKind::SubSup | PostfixKind::SupSub | PostfixKind::Limits | PostfixKind::Nolimits);
                let sup_replaced =
                    matches!(kind, PostfixKind::Sup | PostfixKind::StackedSup | PostfixKind::SubSup | PostfixKind::SupSub | PostfixKind::Limits);
                if sub_replaced {
                    prop_assert!(!sub_hide, "expected visible sub for {:?}", postfix);
                    assert_runs_bold(sub, want_bold, "nary sub")?;
                } else {
                    prop_assert_eq!(sub, prev_sub);
                }
                if sup_replaced {
                    prop_assert!(!sup_hide, "expected visible sup for {:?}", postfix);
                    assert_runs_bold(sup, want_bold, "nary sup")?;
                } else {
                    prop_assert_eq!(sup, prev_sup);
                }
                if postfix.ends_with(" x + y") {
                    prop_assert!(
                        matches!(nary_e.as_slice(), [MNode::Run(r)] if r.text == "x"),
                        "expected only x in nary operand for {:?}, got {:?}",
                        postfix,
                        nary_e
                    );
                    assert_runs_bold(nary_e, want_bold, "nary operand")?;
                    prop_assert!(
                        matches!(eq.get(1), Some(MNode::Run(r)) if r.text.starts_with('+')),
                        "expected +y outside nary operand for {:?}, got {:?}",
                        postfix,
                        eq
                    );
                    assert_runs_bold(&eq[1..], want_bold, "after nary operand")?;
                } else if postfix.ends_with(" + y") {
                    prop_assert!(nary_e.is_empty(), "expected empty nary operand for {:?}, got {:?}", postfix, nary_e);
                    prop_assert!(
                        matches!(eq.get(1), Some(MNode::Run(r)) if r.text == "+y"),
                        "expected +y after nary for {:?}, got {:?}",
                        postfix,
                        eq
                    );
                    assert_runs_bold(&eq[1..], want_bold, "after nary")?;
                }
            }
            (MNode::Script { kind: ScriptKind::Sub, base, sub, .. }, PostfixKind::Sup | PostfixKind::StackedSup | PostfixKind::SupSub) => {
                prop_assert!(res.is_some(), "expected SubSup merge for {:?}", postfix);
                if matches!(effective_kind, PostfixKind::StackedSup | PostfixKind::SupSub) {
                    // `prev^{a}^{b}` / `prev^{a}_{b}` merges `a` into `SubSup(base, sub, a)` then wraps it.
                    let Some(MNode::Script { base: outer_base, sub: outer_sub, sup: outer_sup, .. }) = eq.first() else {
                        prop_assert!(false, "expected outer Script, got {:?}", eq);
                        return Ok(());
                    };
                    let Some(MNode::Script { kind: ScriptKind::SubSup, base: b2, sub: s2, sup: inner_sup, .. }) = outer_base.first() else {
                        prop_assert!(false, "expected inner SubSup, got {:?}", outer_base);
                        return Ok(());
                    };
                    prop_assert_eq!(b2, base);
                    prop_assert_eq!(s2, sub);
                    assert_runs_bold(inner_sup, want_bold, "merged inner sup")?;
                    assert_runs_bold(outer_sub, want_bold, "outer sub")?;
                    assert_runs_bold(outer_sup, want_bold, "outer sup")?;
                } else {
                    let Some(MNode::Script { kind: ScriptKind::SubSup, base: b2, sub: s2, sup, .. }) = eq.first() else {
                        prop_assert!(false, "expected SubSup, got {:?}", eq);
                        return Ok(());
                    };
                    prop_assert_eq!(b2, base);
                    prop_assert_eq!(s2, sub);
                    assert_runs_bold(sup, want_bold, "merged sup")?;
                }
            }
            (MNode::Script { kind: ScriptKind::Sup, base, sup, .. }, PostfixKind::Sub | PostfixKind::SubSup) => {
                prop_assert!(res.is_some(), "expected SubSup merge for {:?}", postfix);
                if matches!(effective_kind, PostfixKind::SubSup) {
                    // `prev_{a}^{b}` merges `a` into `SubSup(base, a, sup)` then wraps it in `Sup(_, b)`.
                    let Some(MNode::Script { kind: ScriptKind::Sup, base: outer_base, sup: outer_sup, .. }) = eq.first() else {
                        prop_assert!(false, "expected outer Sup, got {:?}", eq);
                        return Ok(());
                    };
                    let Some(MNode::Script { kind: ScriptKind::SubSup, base: b2, sub: inner_sub, sup: sp2, .. }) = outer_base.first() else {
                        prop_assert!(false, "expected inner SubSup, got {:?}", outer_base);
                        return Ok(());
                    };
                    prop_assert_eq!(b2, base);
                    prop_assert_eq!(sp2, sup);
                    assert_runs_bold(inner_sub, want_bold, "merged inner sub")?;
                    assert_runs_bold(outer_sup, want_bold, "outer sup")?;
                } else {
                    let Some(MNode::Script { kind: ScriptKind::SubSup, base: b2, sub, sup: sp2, .. }) = eq.first() else {
                        prop_assert!(false, "expected SubSup, got {:?}", eq);
                        return Ok(());
                    };
                    prop_assert_eq!(b2, base);
                    prop_assert_eq!(sp2, sup);
                    assert_runs_bold(sub, want_bold, "merged sub")?;
                }
            }
            (_, PostfixKind::StackedSup) => {
                prop_assert!(res.is_some(), "expected stacked script build-up for {:?} after {:?}", postfix, prev);
                let Some(MNode::Script { kind: ScriptKind::Sup, base: outer_base, sup: outer_sup, .. }) = eq.first() else {
                    prop_assert!(false, "expected outer Sup wrapping inner Sup, got {:?}", eq);
                    return Ok(());
                };
                let Some(MNode::Script { base, sub, sup, .. }) = outer_base.first() else {
                    prop_assert!(false, "expected inner Script wrapping prev, got {:?}", outer_base);
                    return Ok(());
                };
                prop_assert_eq!(base.as_slice(), std::slice::from_ref(&prev));
                assert_runs_bold(sub, want_bold, "stacked inner sub")?;
                assert_runs_bold(sup, want_bold, "stacked inner sup")?;
                assert_runs_bold(outer_sup, want_bold, "stacked outer sup")?;
            }
            _ => {
                prop_assert!(res.is_some(), "expected script build-up for {:?} after {:?}", postfix, prev);
                let Some(MNode::Script { base, sub, sup, .. }) = eq.first() else {
                    prop_assert!(false, "expected Script wrapping prev, got {:?}", eq);
                    return Ok(());
                };
                prop_assert_eq!(base.as_slice(), std::slice::from_ref(&prev));
                assert_runs_bold(sub, want_bold, "wrapped sub")?;
                assert_runs_bold(sup, want_bold, "wrapped sup")?;
            }
        }

        // Explicit empty base `{}^{2}` must never absorb the preceding node.
        let mut separate = vec![prev.clone()];
        let caret = insert_text(&mut separate, &MathPos::new(Vec::new(), 1), "{}^{2}", TypeStyle::default());
        prop_assert!(build_up(&mut separate, &caret, true).is_some());
        prop_assert_eq!(separate.first(), Some(&prev));
        prop_assert!(
            matches!(separate.get(1), Some(MNode::Script { kind: ScriptKind::Sup, base, .. }) if base.is_empty()),
            "expected standalone empty-base Script, got {:?}",
            separate
        );
    }

    #[test]
    fn literal_nary_characters_parse_identically_to_latex_commands(
        sub in proptest::option::of(arb_script_arg()),
        sup in proptest::option::of(arb_script_arg()),
        operand in arb_atom_latex(),
    ) {
        let mut suffix = String::new();
        if let Some(lo) = &sub {
            suffix.push_str(&format!("_{{{lo}}}"));
        }
        if let Some(hi) = &sup {
            suffix.push_str(&format!("^{{{hi}}}"));
        }
        suffix.push(' ');
        suffix.push_str(&operand);

        for &(name, ch) in SYMBOLS {
            if !is_nary_char(ch) {
                continue;
            }
            let literal = parse_latex(&format!("{ch}{suffix}"));
            let command = parse_latex(&format!("\\{name} {suffix}"));
            prop_assert_eq!(&literal, &command, "mismatch for \\{} ({})", name, ch);
            prop_assert!(matches!(literal.first(), Some(MNode::Nary { chr, .. }) if *chr == ch), "expected Nary for {}: {:?}", ch, literal);
        }

        for ch in ['∱', '∲', '∳', '⨌'] {
            let literal = parse_latex(&format!("{ch}{suffix}"));
            prop_assert!(matches!(literal.first(), Some(MNode::Nary { chr, .. }) if *chr == ch), "expected Nary for unnamed {}: {:?}", ch, literal);
            let exported = to_latex(&literal);
            let back = parse_latex(&exported);
            prop_assert!(matches!(back.first(), Some(MNode::Nary { chr, .. }) if *chr == ch), "round-trip lost Nary for {} ({:?}): {:?}", ch, exported, back);
        }
    }

    #[test]
    fn latex_build_up_waits_for_unbalanced_braces_and_allows_escaped_braces(
        incomplete in arb_incomplete_latex(),
        expr in arb_latex_expr(1),
    ) {
        let mut eq: Arg = Vec::new();
        let p = insert_text(&mut eq, &MathPos::default(), &incomplete, TypeStyle::default());
        let before = eq.clone();
        prop_assert_eq!(build_up(&mut eq, &p, true), None, "incomplete={:?}", incomplete);
        prop_assert_eq!(eq, before);

        let mut eq_delim: Arg = Vec::new();
        let p = insert_text(&mut eq_delim, &MathPos::default(), &format!(r"\left\{{ {expr} \right."), TypeStyle::default());
        prop_assert!(build_up(&mut eq_delim, &p, true).is_some(), "expr={:?}", expr);
        prop_assert!(
            matches!(eq_delim.first(), Some(MNode::Delim { beg: Some('{'), end: None, .. })),
            "expected left brace delim for {:?}, got {:?}",
            expr,
            eq_delim
        );

        let escaped = format!(r"\{{{expr}\}}");
        let mut eq_escaped: Arg = Vec::new();
        let p = insert_text(&mut eq_escaped, &MathPos::default(), &escaped, TypeStyle::default());
        let Some(p2) = build_up(&mut eq_escaped, &p, true) else {
            prop_assert!(false, "escaped brace build-up returned None for {:?}", escaped);
            return Ok(());
        };
        prop_assert_eq!(&eq_escaped, &parse_latex(&escaped), "escaped brace mismatch for {:?}", escaped);
        let after_build = eq_escaped.clone();
        prop_assert_eq!(build_up(&mut eq_escaped, &p2, true), None, "escaped brace not idempotent for {:?}", escaped);
        prop_assert_eq!(&eq_escaped, &after_build);

        // An unmatched escaped `\{` must stay literal and must not block later build-up.
        let mut eq_open: Arg = Vec::new();
        let p = insert_text(&mut eq_open, &MathPos::default(), r"\{", TypeStyle::default());
        let Some(p) = build_up(&mut eq_open, &p, true) else {
            prop_assert!(false, "unmatched escaped brace returned None");
            return Ok(());
        };
        let p = insert_text(&mut eq_open, &p, &format!(" {expr}"), TypeStyle::default());
        let after_res = build_up(&mut eq_open, &p, true);
        if expr.chars().any(|c| matches!(c, '\\' | '^' | '_') || is_nary_char(c)) {
            prop_assert!(after_res.is_some(), "unmatched escaped brace blocked build-up for {:?}", expr);
        }
        prop_assert!(
            matches!(eq_open.first(), Some(MNode::Run(r)) if r.text.starts_with('{') && r.lit),
            "unmatched escaped brace lost lit flag for {:?}: {:?}",
            expr,
            eq_open
        );
    }

    #[test]
    fn latex_build_up_never_panics_and_preserves_valid_caret_on_hostile_input(
        seed in vec(arb_structure_node(0), 0..=3),
        ops in vec((0u8..8, arb_hostile_latex(), 0usize..12, 0usize..4), 0..=20),
    ) {
        let mut eq = seed;
        let mut pos = MathPos::default();
        for (kind, text, off, node_idx) in ops {
            match kind {
                0 => pos = insert_text(&mut eq, &pos, &text, TypeStyle::default()),
                1 => pos = move_left(&eq, &pos).unwrap_or_default(),
                2 => pos = move_right(&eq, &pos).unwrap_or_else(|| MathPos::new(Vec::new(), units(&eq))),
                3 => pos = move_vertical(&eq, &pos, off % 2 == 0).unwrap_or(pos),
                4 => pos = delete_back(&mut eq, &pos),
                5 => {
                    let bad = MathPos::new(vec![(node_idx, off)], off);
                    if let Some(p) = build_up(&mut eq, &bad, true) {
                        prop_assert_eq!(&clamp(&eq, &p), &p);
                    }
                }
                6 => {
                    if let Some(p) = autocorrect(&mut eq, &pos) {
                        prop_assert_eq!(&clamp(&eq, &p), &p);
                        pos = p;
                    }
                }
                _ => {
                    if let Some(p) = build_up(&mut eq, &pos, true) {
                        prop_assert_eq!(&clamp(&eq, &p), &p);
                        pos = p;
                    }
                }
            }
            prop_assert!(tree_depth(&eq) <= MAX_DEPTH + 4, "depth exceeded: {}", tree_depth(&eq));
        }
    }
}
