//! A script whose base is itself a script survives linear text (#6075). `to_linear` puts a base that
//! isn't simple in invisible brackets, `〖a^b〗^c`, as Word linearizes it, and the parser treats
//! `〖…〗` as a script base as grouping only, as Word builds it: no delimiter is left.

use wordcraft_doc::math::{FracKind, MNode, MRun, ScriptKind, parse_linear, to_linear};

fn a(t: &str) -> Vec<MNode> {
    vec![MNode::Run(MRun::new(t))]
}

fn sup(base: Vec<MNode>, s: Vec<MNode>) -> MNode {
    MNode::Script { kind: ScriptKind::Sup, base, sub: Vec::new(), sup: s }
}

#[test]
fn a_script_on_a_script_prints_back_the_same() {
    // sSup(sSup(a, b), c), as Word files hold it.
    let left = vec![sup(vec![sup(a("a"), a("b"))], a("c"))];
    assert_eq!(to_linear(&left), "〖a^b〗^c");
    assert_eq!(parse_linear(&to_linear(&left)), left);
    // Subscripts and a longer base too.
    let sub =
        vec![MNode::Script { kind: ScriptKind::Sub, base: vec![sup(a("x"), a("2")), MNode::Run(MRun::new("+y"))], sub: a("i"), sup: Vec::new() }];
    assert_eq!(parse_linear(&to_linear(&sub)), sub, "{}", to_linear(&sub));
}

#[test]
fn invisible_brackets_only_group_a_script_base() {
    assert_eq!(parse_linear("〖a+b〗^2"), vec![sup(a("a+b"), a("2"))]);
    // Visible brackets stay.
    let [MNode::Script { base, .. }] = &parse_linear("(a+b)^2")[..] else { panic!() };
    assert!(matches!(&base[..], [MNode::Delim { beg: Some('('), .. }]), "{base:?}");
}

#[test]
fn half_typed_scripts_print_back_the_same() {
    for s in ["x^2^", "x_i_", "(a^b)^c", "a^b"] {
        let n = parse_linear(s);
        assert_eq!(parse_linear(&to_linear(&n)), n, "{s} → {}", to_linear(&n));
    }
}

#[test]
fn an_invisible_delimiter_as_the_base_is_kept() {
    // A base that is itself an invisible delimiter (LaTeX `\left.a\right.^2` makes one) is written
    // `〖〖a〗〗^2`: the outer pair only groups, the inner one reads back as that delimiter.
    let invisible = MNode::Delim { beg: None, end: None, sep: None, grow: true, shp_match: false, elems: vec![a("a")] };
    let n = vec![sup(vec![invisible], a("2"))];
    assert_eq!(parse_linear(&to_linear(&n)), n, "{}", to_linear(&n));
    let latex = wordcraft_doc::math_latex::parse_latex(r"\left.a\right.^2");
    assert!(matches!(&latex[..], [MNode::Script { base, .. }] if matches!(&base[..], [MNode::Delim { beg: None, end: None, .. }])), "{latex:?}");
    assert_eq!(parse_linear(&to_linear(&latex)), latex, "{}", to_linear(&latex));
}

#[test]
fn an_operator_as_the_base_prints_back_the_same() {
    // A script after most operators reads as a pre-script, so an operator base is grouped: `〖⊗〗_i`.
    // `#` doesn't start a pre-script, but grouping it reads back the same too.
    for op in ["⊗", "×", "∗", "*", "<", "&", "@", "#", ",", ";"] {
        let n = vec![MNode::Script { kind: ScriptKind::Sub, base: a(op), sub: a("i"), sup: Vec::new() }];
        assert_eq!(parse_linear(&to_linear(&n)), n, "{op}: {}", to_linear(&n));
        let n = vec![sup(a(op), a("2"))];
        assert_eq!(parse_linear(&to_linear(&n)), n, "{op}: {}", to_linear(&n));
    }
}

#[test]
fn a_closer_as_the_base_is_not_grouped() {
    // Inside `〖…〗` a closer would end the group early: `〖)〗^2` read back as an empty delimiter and a
    // stray `〗`. A closer base is written bare, as before #6075, and a script after a stray closer
    // is that closer's, not a pre-script with no base.
    for c in [")", "]", "}", "〗", "┤"] {
        let subscript = MNode::Script { kind: ScriptKind::Sub, base: a(c), sub: a("i"), sup: Vec::new() };
        for n in [vec![sup(a(c), a("2"))], vec![subscript.clone()], vec![MNode::Run(MRun::new("a")), sup(a(c), a("2"))]] {
            let linear = to_linear(&n);
            assert!(!linear.contains('〖'), "{c}: {linear}");
            assert_eq!(parse_linear(&linear), n, "{c}: {linear}");
        }
    }
    // Nor is a longer base with a stray closer, or a script on one: no `〖…〗` can hold it.
    for base in [a("))"), a("x)"), a(")+"), a("[x)"), vec![sup(a(")"), a("2"))]] {
        let linear = to_linear(&[sup(base, a("3"))]);
        assert!(!linear.contains('〖') && !linear.contains('〗'), "{linear}");
    }
    // A closer that its own opener takes is grouped as usual.
    let n = vec![sup(a("f(x)"), a("2"))];
    assert_eq!(to_linear(&n), "〖f(x)〗^2");
}

#[test]
fn a_fraction_bar_or_separator_as_the_base_prints_back_the_same() {
    // Bare, `/^2` is a fraction over `^2` and `▒^2` a pre-script; alone in `〖…〗` they are characters.
    for c in ["/", "⁄", "∕", "¦", "▒", "\u{2061}", "//"] {
        let subscript = MNode::Script { kind: ScriptKind::Sub, base: a(c), sub: a("i"), sup: Vec::new() };
        for n in [vec![sup(a(c), a("2"))], vec![subscript]] {
            assert_eq!(parse_linear(&to_linear(&n)), n, "{c}: {}", to_linear(&n));
        }
    }
    // An empty fraction is still written and read as one.
    let empty = vec![sup(vec![MNode::Frac { kind: FracKind::Bar, num: Vec::new(), den: Vec::new() }], a("2"))];
    assert_eq!(parse_linear(&to_linear(&empty)), empty, "{}", to_linear(&empty));
}

#[test]
fn a_fraction_bar_or_separator_as_the_base_keeps_its_script_without_brackets() {
    // Grouped, the script stays on the base and no visible bracket appears, where the parenthesised
    // base before #6075 read back inside a `(…)` delimiter. `│` doesn't read back as the character:
    // `〖│〗` is two empty elements.
    for c in ["/", "⁄", "∕", "¦", "│"] {
        let n = [sup(a(c), a("2"))];
        let back = parse_linear(&to_linear(&n));
        let [MNode::Script { kind: ScriptKind::Sup, base, sup: two, .. }] = &back[..] else { panic!("{c}: {back:?}") };
        assert_eq!(two, &a("2"), "{c}");
        assert!(!matches!(&base[..], [MNode::Delim { beg: Some(_), .. }]), "{c}: {base:?}");
    }
}

#[test]
fn an_explicit_delimiter_as_the_base_is_kept() {
    // `├a┤` is an explicit (invisible) delimiter, not a grouping `〖a〗`: it stays the base.
    let [MNode::Script { base, sup: two, .. }] = &parse_linear("├a┤^2")[..] else { panic!() };
    assert_eq!(two, &a("2"));
    assert!(matches!(&base[..], [MNode::Delim { beg: None, end: None, elems, .. }] if elems == &vec![a("a")]), "{base:?}");
    // Grouping still leaves none.
    assert_eq!(parse_linear("〖a〗^2"), vec![sup(a("a"), a("2"))]);
}

#[test]
fn invisible_brackets_before_a_space_stay_a_delimiter() {
    // Only `〗` right before `^`/`_` makes them a script base; after a space they are kept as typed.
    let n = parse_linear("〖a+b〗 ^2");
    assert!(matches!(&n[..], [MNode::Delim { beg: None, end: None, .. }, ..]), "{n:?}");
}

#[test]
fn invisible_brackets_group_a_script_base_inside_an_operand() {
    // A radical's operand reads `〖…〗` itself; the grouping must hold until the script attaches,
    // as it does outside an operand.
    let rad_e = |s: &str| match &parse_linear(s)[..] {
        [MNode::Rad { e, .. }] => e.clone(),
        other => panic!("{s}: {other:?}"),
    };
    // `√〖a_b〗^c`: a superscript on the base a_b, not a_b^c.
    let a_b = MNode::Script { kind: ScriptKind::Sub, base: a("a"), sub: a("b"), sup: Vec::new() };
    assert_eq!(rad_e("√〖a_b〗^c"), vec![sup(vec![a_b.clone()], a("c"))]);
    assert_eq!(parse_linear("〖a_b〗^c"), rad_e("√〖a_b〗^c"), "same as outside the radical");
    // `√〖〖a〗〗^2`: the outer pair groups, the inner one stays as a delimiter.
    let invisible = MNode::Delim { beg: None, end: None, sep: None, grow: true, shp_match: false, elems: vec![a("a")] };
    assert_eq!(rad_e("√〖〖a〗〗^2"), vec![sup(vec![invisible], a("2"))]);
    // Both print back the same inside a radical.
    for e in [vec![sup(vec![a_b], a("c"))], rad_e("√〖〖a〗〗^2")] {
        let n = vec![MNode::Rad { deg: Vec::new(), deg_hide: true, e }];
        assert_eq!(parse_linear(&to_linear(&n)), n, "{}", to_linear(&n));
    }
    // A lone grouped operand without a script still loses its brackets.
    assert_eq!(rad_e("√〖a+b〗"), a("a+b"));
}

#[test]
fn a_pre_script_after_an_item_stays_on_its_own_base() {
    // A script right after an item is that item's, so a pre-script after anything but an operator
    // is written after a space: `)_1^n▒Y` read back as a script on `)` and a bare `Y`.
    for t in [") _1^n▒Y", "a _1^n▒Y", "(a) _1^n▒Y", "x^2 _1^n▒Y", "a/b _1^n▒Y", "+_1^n▒Y", "_1^n▒Y"] {
        let n = parse_linear(t);
        assert!(matches!(n.last(), Some(MNode::Script { kind: ScriptKind::Pre, .. })), "{t}: {n:?}");
        let linear = to_linear(&n);
        assert_eq!(parse_linear(&linear), n, "{t}: {linear}");
    }
}

#[test]
fn multi_char_script_base_round_trips_in_linear() {
    // Multi-char ordinary bases (`ab`, `x1`, `αβ`, `2.`) are split by `parse_linear` if written
    // bare (`ab^2` reads as `a` + `b^2`), so `lin_base` groups them invisibly (`〖ab〗^2`).
    for base in ["ab", "x1", "αβ", "2."] {
        let sup_node = vec![sup(a(base), a("2"))];
        let sup_lin = to_linear(&sup_node);
        assert_eq!(sup_lin, format!("〖{base}〗^2"), "{base}^2");
        assert_eq!(parse_linear(&sup_lin), sup_node, "{base}^2 round-trip via {sup_lin}");

        let sub_node = vec![MNode::Script { kind: ScriptKind::Sub, base: a(base), sub: a("i"), sup: Vec::new() }];
        let sub_lin = to_linear(&sub_node);
        assert_eq!(sub_lin, format!("〖{base}〗_i"), "{base}_i");
        assert_eq!(parse_linear(&sub_lin), sub_node, "{base}_i round-trip via {sub_lin}");
    }

    // Upright non-function and text (`nor`) multi-letter bases also group invisibly so `parse_linear`
    // keeps the whole run as the script base instead of splitting off the last character.
    let plain_ab = vec![sup(vec![MNode::Run(MRun::plain("ab"))], a("2"))];
    assert_eq!(to_linear(&plain_ab), "〖ab〗^2");
    assert!(
        matches!(&parse_linear(&to_linear(&plain_ab))[..], [MNode::Script { base, .. }] if matches!(base.as_slice(), [MNode::Run(r)] if r.text == "ab"))
    );

    let nor_ab = vec![sup(vec![MNode::Run(MRun { text: "ab".into(), nor: true, ..Default::default() })], a("2"))];
    assert_eq!(to_linear(&nor_ab), "〖ab〗^2");
    assert!(
        matches!(&parse_linear(&to_linear(&nor_ab))[..], [MNode::Script { base, .. }] if matches!(base.as_slice(), [MNode::Run(r)] if r.text == "ab"))
    );

    // Numbers, single characters and plain function names stay bare and round-trip.
    for expr in ["12^2", "1,000^2", "2.5^2", "12_i", "x^2", "α^2", "sin^2 x", "log_2 x"] {
        let nodes = parse_linear(expr);
        let lin = to_linear(&nodes);
        assert!(!lin.contains('〖'), "{expr} should stay bare: {lin}");
        assert_eq!(parse_linear(&lin), nodes, "{expr} round-trip via {lin}");
    }
}
