//! Property-based tests for LaTeX equation build-up and literal n-ary parsing (#2819).

use proptest::collection::vec;
use proptest::prelude::{BoxedStrategy, Just, ProptestConfig, Strategy, prop_assert, prop_assert_eq, prop_oneof};
use proptest::proptest;
use proptest::sample::select;
use wordcraft_doc::math::{Arg, ColJc, FracKind, LimLoc, MAX_DEPTH, MNode, MRun, MScr, MSty, NARY_CHARS, ScriptKind, is_nary_char, merge_runs};
use wordcraft_doc::math_edit::{
    MathPos, TypeStyle, autocorrect, build_up, child, child_count, clamp, delete_back, each_run_mut, insert_text, is_bold, move_left, move_right,
    move_vertical, units,
};
use wordcraft_doc::math_latex::{parse_latex, to_latex};
use wordcraft_doc::math_symbols::{SYMBOLS, name_of};
use wordcraft_doc::props::Rgb;

const NARY_STOP_OPS: &[char] = &['+', '-', '=', '<', '>', ',', ';', '&'];

fn has_latex_trigger(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '\\' | '^' | '_' | ' ' | '\t' | '\n' | '\r') || is_nary_char(c))
}

fn arb_nary_char() -> BoxedStrategy<char> {
    select(NARY_CHARS).boxed()
}

fn arb_named_symbol_latex() -> BoxedStrategy<String> {
    let names: Vec<&'static str> =
        SYMBOLS.iter().filter(|(_, c)| !c.is_ascii() && c.is_alphabetic() && !is_nary_char(*c)).map(|(name, _)| *name).collect();
    select(names).prop_map(|name| format!("\\{name}")).boxed()
}

fn arb_nary_latex_head() -> BoxedStrategy<String> {
    (arb_nary_char(), proptest::bool::ANY)
        .prop_map(|(ch, use_cmd)| match (use_cmd, name_of(ch)) {
            (true, Some(name)) => format!("\\{name}"),
            _ => ch.to_string(),
        })
        .boxed()
}

fn arb_nary_latex_expr() -> BoxedStrategy<String> {
    (arb_nary_latex_head(), proptest::option::of(arb_script_arg()), proptest::option::of(arb_script_arg()), arb_atom_latex())
        .prop_map(|(head, sub, sup, operand)| {
            let mut s = head;
            if let Some(lo) = sub {
                s.push_str(&format!("_{{{lo}}}"));
            }
            if let Some(hi) = sup {
                s.push_str(&format!("^{{{hi}}}"));
            }
            s.push(' ');
            s.push_str(&operand);
            s
        })
        .boxed()
}

/// Small atomic LaTeX expressions that never start with a postfix operator.
fn arb_atom_latex() -> BoxedStrategy<String> {
    prop_oneof!["[a-zA-Z]", "[0-9]{1,4}", arb_named_symbol_latex()].boxed()
}

/// Multi-character script arguments that previously broke when re-parsed from UnicodeMath.
fn arb_script_arg() -> BoxedStrategy<String> {
    prop_oneof!["[0-9]{1,4}", "[a-zA-Z]{1,4}", "[+-][a-zA-Z0-9]{1,3}", "[a-zA-Z0-9]{1,2}[+-][a-zA-Z0-9]{1,2}", arb_named_symbol_latex()].boxed()
}

/// Recursive LaTeX expression generator (bounded depth) covering structures users type in LaTeX mode.
fn arb_latex_expr(depth: u32) -> BoxedStrategy<String> {
    arb_latex_expr_opts(depth, true)
}

fn arb_latex_expr_opts(depth: u32, include_mathit: bool) -> BoxedStrategy<String> {
    let mut leaves: Vec<BoxedStrategy<String>> = vec![
        arb_atom_latex(),
        (arb_atom_latex(), arb_script_arg()).prop_map(|(b, s)| format!("{b}^{{{s}}}")).boxed(),
        (arb_atom_latex(), arb_script_arg()).prop_map(|(b, s)| format!("{b}_{{{s}}}")).boxed(),
        (arb_atom_latex(), arb_script_arg(), arb_script_arg()).prop_map(|(b, sub, sup)| format!("{b}_{{{sub}}}^{{{sup}}}")).boxed(),
        Just(r"\text{a b}".to_string()).boxed(),
        Just(r"\mathrm{dx}".to_string()).boxed(),
        Just(r"\mathbf{v}".to_string()).boxed(),
        Just(r"\mathbb{R}".to_string()).boxed(),
        Just(r"\mathcal{L}".to_string()).boxed(),
        Just(r"a\_b".to_string()).boxed(),
        Just(r"\{x\}".to_string()).boxed(),
        Just("a + b".to_string()).boxed(),
        Just("x = y".to_string()).boxed(),
        arb_nary_latex_expr(),
        Just(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}".to_string()).boxed(),
        Just(r"\begin{cases} a & b \\ c & d \end{cases}".to_string()).boxed(),
    ];
    if include_mathit {
        leaves.push(Just(r"\mathit{u}".to_string()).boxed());
    }
    let leaf = proptest::strategy::Union::new(leaves).boxed();

    if depth == 0 {
        return leaf;
    }

    let inner = arb_latex_expr_opts(depth - 1, include_mathit);
    let inner2 = arb_latex_expr_opts(depth - 1, include_mathit);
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
    let arb_frac = (select(&[FracKind::Bar, FracKind::Skewed, FracKind::Linear, FracKind::NoBar][..]), "[a-z0-9]{1,2}", "[a-z0-9]{1,2}")
        .prop_map(|(kind, num, den)| MNode::Frac { kind, num: vec![MNode::Run(MRun::new(num))], den: vec![MNode::Run(MRun::new(den))] });
    let arb_script =
        (select(&[ScriptKind::Sup, ScriptKind::Sub, ScriptKind::SubSup, ScriptKind::Pre][..]), "[a-zA-Z]", "[a-z0-9+-]{1,3}", "[a-z0-9+-]{1,3}")
            .prop_map(|(kind, base, sub, sup)| MNode::Script {
                kind,
                base: vec![MNode::Run(MRun::new(base))],
                sub: if matches!(kind, ScriptKind::Sup) { Vec::new() } else { vec![MNode::Run(MRun::new(sub))] },
                sup: if matches!(kind, ScriptKind::Sub) { Vec::new() } else { vec![MNode::Run(MRun::new(sup))] },
            });
    let arb_nary = (
        arb_nary_char(),
        select(&[None, Some(LimLoc::SubSup), Some(LimLoc::UndOvr)][..]),
        proptest::bool::ANY,
        proptest::bool::ANY,
        proptest::bool::ANY,
        proptest::bool::ANY,
        "[a-z0-9]{1,2}",
        "[a-z0-9]{1,2}",
        "[a-z]",
    )
        .prop_map(|(chr, lim_loc, grow, sub_hide, sup_hide, has_e, sub_txt, sup_txt, e_txt)| MNode::Nary {
            chr,
            lim_loc,
            grow,
            sub_hide,
            sup_hide,
            sub: if sub_hide { Vec::new() } else { vec![MNode::Run(MRun::new(sub_txt))] },
            sup: if sup_hide { Vec::new() } else { vec![MNode::Run(MRun::new(sup_txt))] },
            e: if has_e { vec![MNode::Run(MRun::new(e_txt))] } else { Vec::new() },
        });
    let arb_bar = proptest::bool::ANY.prop_map(move |top| MNode::Bar { top, e: vec![MNode::Run(MRun::new("x"))] });
    let arb_border = (proptest::array::uniform4(proptest::bool::ANY), proptest::array::uniform4(proptest::bool::ANY))
        .prop_map(|(hide, strike)| MNode::BorderBox { hide, strike, e: vec![MNode::Run(MRun::new("x"))] });
    let arb_phant = (proptest::bool::ANY, proptest::bool::ANY, proptest::bool::ANY, proptest::bool::ANY)
        .prop_map(|(show, zero_wid, zero_asc, zero_desc)| MNode::Phant { show, zero_wid, zero_asc, zero_desc, e: vec![MNode::Run(MRun::new("x"))] });

    let leaf_node = prop_oneof![
        2 => arb_frac,
        2 => arb_script,
        2 => arb_nary,
        1 => Just(MNode::Rad { deg: vec![MNode::Run(MRun::new("3"))], deg_hide: false, e: base_arg() }),
        1 => Just(MNode::Delim { beg: Some('('), end: Some(')'), sep: None, grow: false, shp_match: true, elems: vec![base_arg()] }),
        1 => Just(MNode::Func { name: vec![MNode::Run(MRun::plain("sin"))], e: base_arg() }),
        1 => Just(MNode::Lim { upper: false, e: vec![MNode::Run(MRun::plain("lim"))], lim: vec![MNode::Run(MRun::new("n"))] }),
        1 => Just(MNode::Acc { chr: '\u{302}', e: base_arg() }),
        1 => arb_bar,
        1 => arb_border,
        1 => Just(MNode::Boxed { e: base_arg() }),
        1 => Just(MNode::GroupChr { chr: '⏞', top: true, e: base_arg() }),
        1 => arb_phant,
        1 => Just(MNode::Matrix {
            rows: vec![vec![vec![MNode::Run(MRun::new("a"))], vec![MNode::Run(MRun::new("b"))]]],
            col_jc: vec![ColJc::Left, ColJc::Right],
        }),
        1 => Just(MNode::EqArr { rows: vec![vec![MNode::Run(MRun::new("a=b"))], vec![MNode::Run(MRun::new("c=d"))]] }),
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

/// Built base LaTeX expressions whose incremental postfix/continuation build-up matches one-shot `parse_latex`.
fn arb_built_base_latex() -> BoxedStrategy<String> {
    prop_oneof![
        Just(r"\frac{a}{b}".to_string()),
        Just(r"\sqrt{x+1}".to_string()),
        Just(r"\sqrt[3]{x}".to_string()),
        Just(r"\left(a+b\right)".to_string()),
        Just(r"\left[x\right]".to_string()),
        (arb_atom_latex(), arb_script_arg()).prop_map(|(b, s)| format!("{b}^{{{s}}}")),
        (arb_atom_latex(), arb_script_arg()).prop_map(|(b, s)| format!("{b}_{{{s}}}")),
        (arb_atom_latex(), arb_script_arg(), arb_script_arg()).prop_map(|(b, lo, hi)| format!("{b}_{{{lo}}}^{{{hi}}}")),
        arb_nary_latex_head(),
        Just(r"\hat{x}".to_string()),
        Just(r"\overline{a+b}".to_string()),
        Just(r"\boxed{x}".to_string()),
        Just(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}".to_string()),
        Just(r"\text{note}".to_string()),
        Just(r"a\_".to_string()),
        Just(r"\{x\}".to_string()),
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

#[derive(Clone, Copy, Debug)]
enum PostfixTail {
    None,
    Stop(char),
    OperandAndStop(char),
}

#[derive(Clone, Debug)]
struct PostfixCase {
    kind: PostfixKind,
    text: String,
    tail: PostfixTail,
}

fn arb_postfix_latex() -> BoxedStrategy<PostfixCase> {
    let prefix = select(&["", r"\displaystyle ", r"\textstyle "][..]);
    let stop = select(NARY_STOP_OPS);
    let body = prop_oneof![
        (arb_script_arg(), proptest::option::of(stop.clone())).prop_map(|(s, stop)| match stop {
            Some(op) => (PostfixKind::Sup, format!("^{{{s}}} {op} y"), PostfixTail::Stop(op)),
            None => (PostfixKind::Sup, format!("^{{{s}}}"), PostfixTail::None),
        }),
        (arb_script_arg(), proptest::option::of(stop.clone())).prop_map(|(s, stop)| match stop {
            Some(op) => (PostfixKind::Sub, format!("_{{{s}}} {op} y"), PostfixTail::Stop(op)),
            None => (PostfixKind::Sub, format!("_{{{s}}}"), PostfixTail::None),
        }),
        (arb_script_arg(), arb_script_arg(), proptest::option::of(stop)).prop_map(|(a, b, stop)| match stop {
            Some(op) => (PostfixKind::SubSup, format!("_{{{a}}}^{{{b}}} x {op} y"), PostfixTail::OperandAndStop(op)),
            None => (PostfixKind::SubSup, format!("_{{{a}}}^{{{b}}}"), PostfixTail::None),
        }),
        (arb_script_arg(), arb_script_arg()).prop_map(|(a, b)| (PostfixKind::SupSub, format!("^{{{a}}}_{{{b}}}"), PostfixTail::None)),
        (arb_script_arg(), arb_script_arg()).prop_map(|(a, b)| (PostfixKind::StackedSup, format!("^{{{a}}}^{{{b}}}"), PostfixTail::None)),
        (arb_script_arg(), arb_script_arg()).prop_map(|(a, b)| (PostfixKind::Limits, format!(r"\limits_{{{a}}}^{{{b}}}"), PostfixTail::None)),
        arb_script_arg().prop_map(|a| (PostfixKind::Nolimits, format!(r"\nolimits_{{{a}}}"), PostfixTail::None)),
    ];
    (prefix, body).prop_map(|(lead, (kind, text, tail))| PostfixCase { kind, text: format!("{lead}{text}"), tail }).boxed()
}

/// Incomplete LaTeX inputs with unbalanced unescaped braces (including escaped braces inside groups).
fn arb_incomplete_latex() -> BoxedStrategy<String> {
    let inner = arb_latex_expr(1);
    prop_oneof![
        inner.clone().prop_map(|e| format!("x^{{{e}")),
        inner.clone().prop_map(|e| format!(r"\frac{{{e}}}{{c")),
        inner.clone().prop_map(|e| format!("{{{e}")),
        inner.clone().prop_map(|e| format!(r"x^{{{e}\}}")),
        inner.clone().prop_map(|e| format!(r"x^{{\{{{e}")),
        inner.clone().prop_map(|e| format!(r"\frac{{{e}\}}}}{{c")),
        inner.clone().prop_map(|e| format!("{e}}}")),
        inner.prop_map(|e| format!("}}{e}{{")),
        Just(r"\text{for all".to_string()),
    ]
    .boxed()
}

/// Hostile LaTeX token soups for fuzzing stability and caret invariants.
fn arb_hostile_latex() -> BoxedStrategy<String> {
    let piece = prop_oneof![
        3 => select(&[
            "\\", "{", "}", "^", "_", "(", ")", "/", "#", "&", "~", "a", "x", "1", "0", " ",
            r"\frac", r"\sqrt", r"\left", r"\right", r"\limits", r"\nolimits", r"\displaystyle ", r"\textstyle ",
            r"\_", r"\{", r"\}",
        ][..]).prop_map(str::to_string),
        1 => arb_nary_char().prop_map(|c| c.to_string()),
    ];
    vec(piece, 0..=16).prop_map(|parts| parts.concat()).boxed()
}

#[derive(Clone, Debug)]
enum HostileOp {
    Insert(String),
    MoveLeft,
    MoveRight,
    MoveVertical(bool),
    DeleteBack,
    BuildUpAt(usize, usize),
    Autocorrect,
    BuildUp,
}

fn arb_hostile_op() -> BoxedStrategy<HostileOp> {
    prop_oneof![
        arb_hostile_latex().prop_map(HostileOp::Insert),
        Just(HostileOp::MoveLeft),
        Just(HostileOp::MoveRight),
        proptest::bool::ANY.prop_map(HostileOp::MoveVertical),
        Just(HostileOp::DeleteBack),
        (0usize..4, 0usize..12).prop_map(|(node_idx, off)| HostileOp::BuildUpAt(node_idx, off)),
        Just(HostileOp::Autocorrect),
        Just(HostileOp::BuildUp),
    ]
    .boxed()
}

fn build_incremental(chunks: &[String]) -> Result<Arg, proptest::test_runner::TestCaseError> {
    let mut eq: Arg = Vec::new();
    let mut pos = MathPos::default();
    for chunk in chunks {
        let p = insert_text(&mut eq, &pos, chunk, TypeStyle::default());
        let Some(next) = build_up(&mut eq, &p, true) else {
            prop_assert!(false, "incremental build-up returned None for chunk {:?} in {:?}", chunk, chunks);
            return Ok(eq);
        };
        pos = next;
    }
    Ok(eq)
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
        let expects_build = has_latex_trigger(&suffix);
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
        case in arb_postfix_latex(),
        bold in arb_optional_bold(),
    ) {
        let kind = case.kind;
        let postfix = &case.text;
        let mut eq = vec![prev.clone()];
        let style = TypeStyle { nor: false, bold };
        let want_bold = bold.unwrap_or(false);
        let caret = insert_text(&mut eq, &MathPos::new(Vec::new(), 1), postfix, style);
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
                match case.tail {
                    PostfixTail::OperandAndStop(stop) => {
                        let expected_tail = format!("{stop}y");
                        prop_assert!(
                            matches!(nary_e.as_slice(), [MNode::Run(r)] if r.text == "x"),
                            "expected only x in nary operand for {:?}, got {:?}",
                            postfix,
                            nary_e
                        );
                        assert_runs_bold(nary_e, want_bold, "nary operand")?;
                        prop_assert!(
                            matches!(eq.get(1), Some(MNode::Run(r)) if r.text == expected_tail),
                            "expected {:?} outside nary operand for {:?}, got {:?}",
                            expected_tail,
                            postfix,
                            eq
                        );
                        assert_runs_bold(&eq[1..], want_bold, "after nary operand")?;
                    }
                    PostfixTail::Stop(stop) => {
                        let expected_tail = format!("{stop}y");
                        prop_assert!(nary_e.is_empty(), "expected empty nary operand for {:?}, got {:?}", postfix, nary_e);
                        prop_assert!(
                            matches!(eq.get(1), Some(MNode::Run(r)) if r.text == expected_tail),
                            "expected {:?} after nary for {:?}, got {:?}",
                            expected_tail,
                            postfix,
                            eq
                        );
                        assert_runs_bold(&eq[1..], want_bold, "after nary")?;
                    }
                    PostfixTail::None => {}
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
                let mut expected_prev = prev.clone();
                if let MNode::Nary { lim_loc, .. } = &mut expected_prev {
                    match kind {
                        PostfixKind::Limits => *lim_loc = Some(LimLoc::UndOvr),
                        PostfixKind::Nolimits => *lim_loc = Some(LimLoc::SubSup),
                        _ => {}
                    }
                }
                prop_assert_eq!(base.as_slice(), std::slice::from_ref(&expected_prev));
                assert_runs_bold(sub, want_bold, "wrapped sub")?;
                assert_runs_bold(sup, want_bold, "wrapped sup")?;
            }
        }

        // Standalone `\limits` and `\nolimits` update limit placement on both empty and filled n-aries.
        if let MNode::Nary { chr, grow, sub_hide, sup_hide, sub, sup, e, .. } = &prev {
            for (cmd, expected_loc) in [(r"\limits", LimLoc::UndOvr), (r"\nolimits", LimLoc::SubSup)] {
                let mut lim_eq = vec![prev.clone()];
                let caret = insert_text(&mut lim_eq, &MathPos::new(Vec::new(), 1), cmd, TypeStyle::default());
                let lim_res = build_up(&mut lim_eq, &caret, true);
                prop_assert!(lim_res.is_some(), "expected standalone {} build-up for {:?}", cmd, prev);
                prop_assert_eq!(lim_eq.len(), 1, "unexpected extra nodes for {}: {:?}", cmd, lim_eq);
                let Some(MNode::Nary { chr: c2, lim_loc, grow: g2, sub_hide: sh2, sup_hide: sph2, sub: s2, sup: sp2, e: e2 }) = lim_eq.first() else {
                    prop_assert!(false, "expected Nary after {}, got {:?}", cmd, lim_eq);
                    return Ok(());
                };
                prop_assert_eq!(c2, chr);
                prop_assert_eq!(*lim_loc, Some(expected_loc));
                prop_assert_eq!(g2, grow);
                prop_assert_eq!(sh2, sub_hide);
                prop_assert_eq!(sph2, sup_hide);
                prop_assert_eq!(s2, sub);
                prop_assert_eq!(sp2, sup);
                prop_assert_eq!(e2, e);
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

        for &ch in NARY_CHARS {
            let literal = parse_latex(&format!("{ch}{suffix}"));
            prop_assert!(matches!(literal.first(), Some(MNode::Nary { chr, .. }) if *chr == ch), "expected Nary for {}: {:?}", ch, literal);
            let exported = to_latex(&literal);
            prop_assert_eq!(&parse_latex(&exported), &literal, "round-trip mismatch for {} ({:?})", ch, exported);
            for &(name, sym) in SYMBOLS {
                if sym == ch {
                    let command = parse_latex(&format!("\\{name} {suffix}"));
                    prop_assert_eq!(&literal, &command, "mismatch for \\{} ({})", name, ch);
                }
            }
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
        if has_latex_trigger(&expr) {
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
        ops in vec(arb_hostile_op(), 0..=20),
    ) {
        let mut eq = seed;
        let mut pos = MathPos::default();
        for op in ops {
            match op {
                HostileOp::Insert(text) => pos = insert_text(&mut eq, &pos, &text, TypeStyle::default()),
                HostileOp::MoveLeft => pos = move_left(&eq, &pos).unwrap_or_default(),
                HostileOp::MoveRight => pos = move_right(&eq, &pos).unwrap_or_else(|| MathPos::new(Vec::new(), units(&eq))),
                HostileOp::MoveVertical(up) => pos = move_vertical(&eq, &pos, up).unwrap_or(pos),
                HostileOp::DeleteBack => pos = delete_back(&mut eq, &pos),
                HostileOp::BuildUpAt(node_idx, off) => {
                    let bad = MathPos::new(vec![(node_idx, off)], off);
                    if let Some(p) = build_up(&mut eq, &bad, true) {
                        prop_assert_eq!(&clamp(&eq, &p), &p);
                    }
                }
                HostileOp::Autocorrect => {
                    if let Some(p) = autocorrect(&mut eq, &pos) {
                        prop_assert_eq!(&clamp(&eq, &p), &p);
                        pos = p;
                    }
                }
                HostileOp::BuildUp => {
                    if let Some(p) = build_up(&mut eq, &pos, true) {
                        prop_assert_eq!(&clamp(&eq, &p), &p);
                        pos = p;
                    }
                }
            }
            prop_assert!(tree_depth(&eq) <= MAX_DEPTH + 4, "depth exceeded: {}", tree_depth(&eq));
        }
    }

    #[test]
    fn latex_build_up_preserves_mixed_bold_on_standalone_and_postfix(
        base_txt in "[a-zA-Z]",
        sub_txt in "[a-z0-9]{1,3}",
        sup_txt in "[a-z0-9]{1,3}",
        prev in arb_structure_node(0),
        b1 in proptest::bool::ANY,
    ) {
        let s1 = TypeStyle { nor: false, bold: Some(b1) };
        let s2 = TypeStyle { nor: false, bold: Some(!b1) };

        // Standalone mixed bold: `base` with `b1`, then `^{sup}` with `!b1`.
        let mut eq: Arg = Vec::new();
        let p = insert_text(&mut eq, &MathPos::default(), &base_txt, s1);
        let p = insert_text(&mut eq, &p, &format!("^{{{sup_txt}}}"), s2);
        prop_assert!(build_up(&mut eq, &p, true).is_some(), "standalone mixed bold failed for {}^{{{}}}", base_txt, sup_txt);
        let Some(MNode::Script { kind: ScriptKind::Sup, base, sup, .. }) = eq.first() else {
            prop_assert!(false, "expected standalone Sup, got {:?}", eq);
            return Ok(());
        };
        assert_runs_bold(base, b1, "standalone base")?;
        assert_runs_bold(sup, !b1, "standalone sup")?;

        // Postfix mixed bold after an existing structure: `_{sub}` with `b1`, then `^{sup}` with `!b1`.
        let mut eq = vec![prev.clone()];
        let p = insert_text(&mut eq, &MathPos::new(Vec::new(), 1), &format!("_{{{sub_txt}}}"), s1);
        let p = insert_text(&mut eq, &p, &format!("^{{{sup_txt}}}"), s2);
        prop_assert!(build_up(&mut eq, &p, true).is_some(), "postfix mixed bold failed after {:?}", prev);
        match &prev {
            MNode::Nary { chr, grow, e, .. } if e.is_empty() => {
                let Some(MNode::Nary { chr: c2, grow: g2, sub, sup, .. }) = eq.first() else {
                    prop_assert!(false, "expected Nary, got {:?}", eq);
                    return Ok(());
                };
                prop_assert_eq!(c2, chr);
                prop_assert_eq!(g2, grow);
                assert_runs_bold(sub, b1, "nary mixed sub")?;
                assert_runs_bold(sup, !b1, "nary mixed sup")?;
            }
            MNode::Script { kind: ScriptKind::Sup, base, sup: prev_sup, .. } => {
                let Some(MNode::Script { kind: ScriptKind::Sup, base: outer_base, sup: outer_sup, .. }) = eq.first() else {
                    prop_assert!(false, "expected outer Sup, got {:?}", eq);
                    return Ok(());
                };
                let Some(MNode::Script { kind: ScriptKind::SubSup, base: b2, sub, sup: sp2, .. }) = outer_base.first() else {
                    prop_assert!(false, "expected inner SubSup, got {:?}", outer_base);
                    return Ok(());
                };
                prop_assert_eq!(b2, base);
                prop_assert_eq!(sp2, prev_sup);
                assert_runs_bold(sub, b1, "merged mixed sub")?;
                assert_runs_bold(outer_sup, !b1, "outer mixed sup")?;
            }
            _ => {
                let Some(MNode::Script { base, sub, sup, .. }) = eq.first() else {
                    prop_assert!(false, "expected Script wrapping prev, got {:?}", eq);
                    return Ok(());
                };
                prop_assert_eq!(base.as_slice(), std::slice::from_ref(&prev));
                assert_runs_bold(sub, b1, "wrapped mixed sub")?;
                assert_runs_bold(sup, !b1, "wrapped mixed sup")?;
            }
        }
    }

    #[test]
    fn latex_incremental_build_up_matches_one_shot_parse_latex(
        base in arb_built_base_latex(),
        case in arb_postfix_latex(),
        chain in vec(arb_built_base_latex(), 2..=4),
    ) {
        let chunks = [base.clone(), case.text.clone()];
        let eq = build_incremental(&chunks)?;
        prop_assert_eq!(&eq, &parse_latex(&chunks.concat()), "incremental mismatch for {:?}", chunks);

        let mut chained_chunks = Vec::with_capacity(chain.len());
        for (i, part) in chain.iter().enumerate() {
            chained_chunks.push(if i == 0 { part.clone() } else { format!(" + {part}") });
        }
        let eq2 = build_incremental(&chained_chunks)?;
        prop_assert_eq!(&eq2, &parse_latex(&chained_chunks.concat()), "chained mismatch for {:?}", chained_chunks);
    }

    #[test]
    fn latex_parse_to_latex_round_trips_and_stays_idempotent(expr in arb_latex_expr_opts(2, false)) {
        let parsed = parse_latex(&expr);
        let printed = to_latex(&parsed);
        let mut reparsed = parse_latex(&printed);
        prop_assert_eq!(&reparsed, &parsed, "expr={:?} printed={:?}", expr, printed);
        let end = MathPos::new(Vec::new(), units(&reparsed));
        prop_assert_eq!(build_up(&mut reparsed, &end, true), None, "round-tripped expr was not idempotent: {:?} -> {:?}", expr, printed);
        prop_assert_eq!(&reparsed, &parsed, "round-tripped expr mutated on build_up: {:?} -> {:?}", expr, printed);
    }
}
