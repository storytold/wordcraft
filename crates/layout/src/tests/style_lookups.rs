use super::*;

/// #3615: scale the style definitions and paragraphs together. Scaling only paragraphs
/// against a fixed sheet would also accept a linear scan of that sheet per paragraph.
fn style_chain_document(paragraphs: usize) -> Document {
    use wordcraft_doc::styles::Style;
    let mut d = Document::new();
    for i in 0..16 * paragraphs {
        std::sync::Arc::make_mut(&mut d.styles).styles.push(Style { id: format!("Unused{i}"), ..Default::default() });
    }
    for i in 0..32 {
        std::sync::Arc::make_mut(&mut d.styles).styles.push(Style {
            id: format!("Chain{i}"),
            based_on: Some(if i == 0 { "Normal".into() } else { format!("Chain{}", i - 1) }),
            para: ParaProps { indent_left: (i == 0).then_some(72.0), ..Default::default() },
            chr: CharProps { italic: (i == 0).then_some(true), ..Default::default() },
            ..Default::default()
        });
    }
    d.body = (0..paragraphs)
        .map(|i| {
            let mut p = Paragraph::with_text(&format!("Original style workload {i}."), CharProps::default());
            p.props.style = Some("Chain31".into());
            wordcraft_doc::para_block(p)
        })
        .collect();
    d
}

fn assert_style_work_scales(what: &str, small: impl FnOnce(), big: impl FnOnce()) {
    use wordcraft_doc::work::count_style_visits;
    let (a, b) = (count_style_visits(small), count_style_visits(big));
    assert!(a > 0 && b <= SCALE * 3 / 2 * a, "{what}: {a} to {b} style visits for {SCALE}x the input");
}

fn first_placed_cluster_italic(layout: &DocLayout) -> bool {
    let para = layout
        .pages
        .iter()
        .flat_map(|page| &page.items)
        .find_map(|item| match item {
            Placed::Lines { story: StoryRef::Body, path, para, .. } if path.0 == [0] => Some(para),
            _ => None,
        })
        .expect("first paragraph laid out");
    let cluster = para.clusters.first().expect("first paragraph has text");
    para.styles[cluster.style as usize].rc.italic
}

#[test]
fn many_styles_and_long_chains_do_not_multiply_paragraph_layout_work() {
    crate::test_fonts();
    let (small, big) = (style_chain_document(16), style_chain_document(SCALE * 16));
    for proofing in [false, true] {
        let opts = LayoutOptions { proofing, ..Default::default() };
        let lay = |d: &Document| layout(d, &mut LayoutCache::default(), &opts);
        assert_style_work_scales(
            &format!("style lookups with proofing={proofing}"),
            || drop(std::hint::black_box(lay(&small))),
            || drop(std::hint::black_box(lay(&big))),
        );
        let l = lay(&big);
        assert!(l.pages.len() > 1);
        assert_eq!(big.body.len(), SCALE * 16);
        let first = l.index.get(&(StoryRef::Body, wordcraft_doc::Path(vec![0]))).expect("first paragraph placed");
        assert!(!first.is_empty());
        assert!(first_placed_cluster_italic(&l), "laid-out text inherits italic with proofing={proofing}");
    }
    assert!(big.styles.resolve_char(Some("Chain31"), &CharProps::default()).italic);
}

#[test]
fn reused_layout_cache_updates_placed_text_when_base_style_changes() {
    crate::test_fonts();
    let mut doc = style_chain_document(4);
    let opts = LayoutOptions::default();
    let mut cache = LayoutCache::default();

    let first = layout(&doc, &mut cache, &opts);
    let before = first_placed_cluster_italic(&first);
    assert!(before, "laid-out text starts italic from base style");

    let base = std::sync::Arc::make_mut(&mut doc.styles).get_mut("Chain0").expect("base style");
    base.chr.italic = Some(!base.chr.italic.unwrap_or(false));

    let second = layout(&doc, &mut cache, &opts);
    let after = first_placed_cluster_italic(&second);
    assert_ne!(after, before, "toggling italic on base style must update cached placed cluster");

    let (hits, misses) = (cache.hits, cache.misses);
    let third = layout(&doc, &mut cache, &opts);
    assert_eq!(first_placed_cluster_italic(&third), after);
    assert!(cache.hits > hits && cache.misses == misses, "unchanged pass should reuse cached paragraph layouts");
}

/// Explicit AutoFit measures a batch of paragraphs, so it must share style lookups too.
#[test]
fn autofit_measurement_does_not_rescan_styles_per_paragraph() {
    crate::test_fonts();
    let make = |rows| {
        let d = style_chain_document(rows * 2);
        let mut table = wordcraft_doc::Table::new(rows, 2, 468.0);
        for (i, row) in table.rows.iter_mut().enumerate() {
            for cell in &mut row.cells {
                let mut p = Paragraph::with_text(if i % 2 == 0 { "" } else { "Original AutoFit workload." }, CharProps::default());
                p.props.style = Some("Chain31".into());
                cell.blocks = vec![wordcraft_doc::para_block(p)];
            }
        }
        (d, table)
    };
    let (small, mut big) = (make(8), make(SCALE * 8));
    let measure = |(d, table): &(Document, wordcraft_doc::Table)| crate::table::measure_table_columns(d, table);
    assert_style_work_scales("AutoFit style lookups", || drop(std::hint::black_box(measure(&small))), || drop(std::hint::black_box(measure(&big))));
    let measured = measure(&big);
    std::sync::Arc::make_mut(&mut big.0.styles).styles.retain(|style| !style.id.starts_with("Unused"));
    assert_eq!(measured, measure(&big));
    std::sync::Arc::make_mut(&mut big.0.styles).get_mut("Chain0").unwrap().para.indent_left = None;
    let plain = measure(&big);
    assert_eq!(measured.len(), 2);
    for ((min, max), (plain_min, plain_max)) in measured.into_iter().zip(plain) {
        assert!((min - plain_min - 72.0).abs() < 0.01 && (max - plain_max - 72.0).abs() < 0.01);
    }
}
