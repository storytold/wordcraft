use super::*;

#[test]
fn rebuilding_fences_consumes_each_original_atom_once() {
    let atom = |off| {
        let mut b = Bx::default();
        b.slot(&[], off, 0.0);
        b
    };
    let fence = |i, first| FenceExpansion { atom: i, left: atom(first), inner: vec![atom(first + 1)], right: atom(first + 2) };
    let mut visits = 0;
    let originals = (0..6).map(atom).inspect(|_| visits += 1);
    let atoms = rebuild_fence_atoms(originals, vec![fence(5, 20), fence(1, 10)]);

    assert_eq!(visits, 6);
    assert_eq!(atoms.iter().map(|b| b.slots[0].off).collect::<Vec<_>>(), [0, 10, 11, 12, 2, 3, 4, 20, 21, 22]);
}

#[test]
fn display_fence_expansion_preserves_order_and_the_rightmost_budget() {
    crate::test_fonts();
    let (face, table) = wordcraft_fonts::math::resolve_math("Cambria Math");
    let mut cx = Ctx {
        face,
        t: table,
        upem: face.upem.max(1.0) as f32,
        base: 12.0,
        color: Rgb::BLACK,
        text_font: "Cambria Math".into(),
        nodes: 0,
        path: Vec::new(),
        node_stack: Vec::new(),
    };
    let st = St { level: 0, display: true, cramped: false, upright: false };
    let fence = |beg, end, text: &str| MNode::Delim {
        beg: Some(beg),
        end: Some(end),
        sep: None,
        grow: false,
        shp_match: false,
        elems: vec![vec![MNode::Run(MRun::new(text))]],
    };
    let nodes = [fence('(', ')', "a+b"), fence('{', '}', "nooperator"), fence('[', ']', "c+d")];
    let prepare = |cx: &mut Ctx| {
        let mut fences = Vec::new();
        let atoms: Vec<Bx> = cx.row_with_fences(&nodes, st, 0, 0, Some(&mut fences)).into_iter().map(|(b, _)| b).collect();
        (atoms, fences)
    };
    let (mut limited, fences) = prepare(&mut cx);
    let original = limited.clone();
    cx.nodes = MAX_NODES - 1;
    assert!(cx.open_display_fences(&nodes, st, &mut limited, fences, 0.0));
    assert_eq!(cx.nodes, MAX_NODES);
    assert_eq!(limited.len(), 7);
    assert_eq!(limited[0].slots, original[0].slots);
    assert_eq!(limited[1].slots, original[1].slots);
    assert!(limited[3].slots.iter().any(|s| s.path == [(2, 0)] && s.off == 0));

    cx.nodes = 0;
    let (mut expanded, fences) = prepare(&mut cx);
    assert!(cx.open_display_fences(&nodes, st, &mut expanded, fences, 0.0));
    assert_eq!(expanded.len(), 11);
    assert_eq!(expanded[5].slots, original[1].slots);
    assert_eq!(expanded[5].w, original[1].w);
    let delimiters: String = expanded
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MItem::Glyphs { text, .. } if matches!(text.as_str(), "(" | ")" | "{" | "}" | "[" | "]") => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(delimiters, "(){}[]");
    for (start, end, node) in [(0, 4, 0), (6, 10, 2)] {
        assert!(expanded[start].slots.iter().any(|s| s.path.is_empty() && s.off == node));
        assert!(expanded[end].slots.iter().any(|s| s.path.is_empty() && s.off == node + 1));
        let children = || expanded[start + 1..end].iter().flat_map(|b| &b.slots);
        assert!(children().any(|s| s.path == [(node, 0)] && s.off == 0));
        assert!(children().any(|s| s.path == [(node, 0)] && s.off == 3));
    }
}
