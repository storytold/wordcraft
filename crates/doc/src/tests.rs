use super::*;
use std::sync::Arc;

mod note_conversion;

#[test]
fn new_document_is_valid() {
    let d = Document::new();
    assert_eq!(d.body.len(), 1);
    assert_eq!(d.para_paths(StoryRef::Body).len(), 1);
    assert_eq!(d.plain_text(StoryRef::Body), "");
    assert_eq!(d.sections().len(), 1);
}

#[test]
fn word_count() {
    let d = Document::from_text("Hello, world!\nThis is — a test 42.\n\n");
    assert_eq!(d.word_count(), 7);
    assert_eq!(count_words(" -- "), 0);
}

/// Every break in a paragraph separates words, without spaces too. The column break (U+000E) is
/// the one that Unicode doesn't class as whitespace.
#[test]
fn word_count_splits_at_line_page_and_column_breaks() {
    for brk in [para::LINE_BREAK, para::PAGE_BREAK, para::COLUMN_BREAK] {
        assert_eq!(count_words(&format!("left{brk}right")), 2, "{brk:?}");
    }
}

/// #7223: em and en dashes separate words (without spaces too); hyphens and apostrophes don't.
#[test]
fn word_count_splits_at_em_and_en_dashes() {
    assert_eq!(count_words("stopped\u{2014}then"), 2);
    assert_eq!(count_words("pages 10\u{2013}12"), 3);
    assert_eq!(count_words("a \u{2014} b"), 2);
    assert_eq!(count_words("well-known"), 1);
    assert_eq!(count_words("well\u{2011}known"), 1, "a non-breaking hyphen doesn't separate");
    assert_eq!(count_words("don't"), 1);
    assert_eq!(count_words("don\u{2019}t"), 1);
    assert_eq!(count_words("\u{2014}"), 0);
    assert_eq!(count_words("word\u{2014}\u{2014}word"), 2);
}

/// #2797: the status bar's character counts, worded like the Word Count dialog's: characters
/// with spaces leave the paragraph breaks out, characters without spaces leave every
/// whitespace character out.
#[test]
fn character_counts() {
    assert_eq!(count_chars(""), 0);
    assert_eq!(count_chars("Hello"), 5);
    // Paragraph breaks join the paragraphs but aren't characters.
    assert_eq!(count_chars("Hello\nworld\r\n"), 10);
    assert_eq!(count_chars("a\tb"), 3, "a tab is a character");
    // Every kind of whitespace goes, spaces, tabs and (non-ASCII) spaces between words.
    assert_eq!(count_chars_no_spaces("Hello world"), 10);
    assert_eq!(count_chars_no_spaces("a\tb c\u{a0}d"), 4, "including a non-breaking space");
    assert_eq!(count_chars_no_spaces(" \n\r\t "), 0);
    // Accented letters and emoji count as one character each, as they are.
    assert_eq!(count_chars("café 🚀"), 6);
    assert_eq!(count_chars_no_spaces("café 🚀"), 5);
}

/// #4547: each Han ideograph and kana counts as a word; punctuation and Hangul spacing don't change.
#[test]
fn word_count_counts_each_chinese_and_japanese_character() {
    // #4547: unspaced Chinese counted as one word per run.
    assert_eq!(count_words("我们今天去公园。"), 7);
    assert_eq!(count_words("WordCraft是一个文字处理器，很好用！"), 1 + 11);
    assert_eq!(count_words("ひらがなとカタカナ"), 9);
    assert_eq!(count_words("ｶﾀｶﾅ"), 4);
    assert_eq!(count_words("ｶﾞｷﾞ"), 2, "voiced sound marks belong to their kana");
    assert_eq!(count_words("。、・「」"), 0);
    // Korean is spaced: Hangul counts by tokens.
    assert_eq!(count_words("안녕하세요 세계"), 2);
}

#[test]
fn word_count_includes_numbered_list_labels_but_not_bullets() {
    let mut d = Document::new();
    let num_id = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    let bul_id = Arc::make_mut(&mut d.numbering).add_list(ListKind::Bullet);

    let mut p1 = Paragraph::with_text("Apple", CharProps::default());
    p1.props.numbering = Some(props::NumRef { num: num_id, level: 0 });
    let mut p2 = Paragraph::with_text("Banana", CharProps::default());
    p2.props.numbering = Some(props::NumRef { num: num_id, level: 0 });

    let mut p3 = Paragraph::with_text("Cherry", CharProps::default());
    p3.props.numbering = Some(props::NumRef { num: bul_id, level: 0 });
    let mut p4 = Paragraph::with_text("Date", CharProps::default());
    p4.props.numbering = Some(props::NumRef { num: bul_id, level: 0 });

    d.body = vec![Arc::new(Block::Para(p1)), Arc::new(Block::Para(p2)), Arc::new(Block::Para(p3)), Arc::new(Block::Para(p4))];

    // Numbered items contribute 2 words each (label + text) = 4 words.
    // Bullet items contribute 1 word each (bullet marker is not a word + text) = 2 words.
    assert_eq!(d.word_count(), 6);
    let plain = d.plain_text(StoryRef::Body);
    assert_eq!(plain, "Apple\nBanana\nCherry\nDate");
}

#[test]
fn word_count_includes_numbered_labels_with_nothing_suffix() {
    let mut d = Document::new();
    let num_id = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    let aid = d.numbering.num(num_id).expect("list num exists").abstract_id;
    let a = Arc::make_mut(&mut d.numbering).abstracts.iter_mut().find(|a| a.id == aid).expect("abstract num exists");
    a.levels[0].suffix = numbering::LevelSuffix::Nothing;

    let mut p1 = Paragraph::with_text("Apple", CharProps::default());
    p1.props.numbering = Some(props::NumRef { num: num_id, level: 0 });
    let mut p2 = Paragraph::with_text("Banana Cherry", CharProps::default());
    p2.props.numbering = Some(props::NumRef { num: num_id, level: 0 });
    d.body = vec![Arc::new(Block::Para(p1)), Arc::new(Block::Para(p2))];

    // Label "1." and text "Apple" must each be counted as a separate word (2 words),
    // and label "2." and text "Banana Cherry" as 3 words (total: 5 words),
    // even though LevelSuffix::Nothing produces no visible separator between label and text.
    assert_eq!(d.word_count(), 5);
}

/// #4828: a deleted item can go away before a following paragraph, but not on its own.
#[test]
fn word_count_leaves_out_the_number_of_an_item_deleted_whole() {
    let mut d = Document::new();
    let num = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    let (kept, deleted) = (CharProps::default(), CharProps { del: Some(0), ..Default::default() });
    for (text, mark, alone, followed) in [(&kept, &deleted, 2, 2), (&deleted, &kept, 1, 1), (&deleted, &deleted, 1, 0)] {
        let mut p = Paragraph::with_text("Apple", text.clone());
        p.mark = mark.clone();
        p.props.numbering = Some(props::NumRef { num, level: 0 });
        d.body = vec![para_block(p)];
        assert_eq!(d.word_count(), alone);
        d.body.push(para_block(Paragraph::new()));
        assert_eq!(d.word_count(), followed);
    }
}

/// An item deleted whole is gone once accepted, so it doesn't advance the numbers after it.
#[test]
fn word_count_numbers_follow_an_item_deleted_whole() {
    let mut d = Document::new();
    let num = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    let aid = d.numbering.num(num).expect("list num exists").abstract_id;
    let a = Arc::make_mut(&mut d.numbering).abstracts.iter_mut().find(|a| a.id == aid).expect("abstract num exists");
    a.levels[0].format = section::NumFormat::CardinalText;
    a.levels[0].start = 99;
    let deleted = CharProps { del: Some(0), ..Default::default() };
    let mut first = Paragraph::with_text("Apple", deleted.clone());
    first.mark = deleted;
    let mut second = Paragraph::with_text("Banana", CharProps::default());
    for p in [&mut first, &mut second] {
        p.props.numbering = Some(props::NumRef { num, level: 0 });
    }
    d.body = vec![Arc::new(Block::Para(first)), Arc::new(Block::Para(second.clone()))];
    let tracked = d.word_count();
    d.body = vec![Arc::new(Block::Para(second))];
    assert_eq!(tracked, d.word_count());
}

/// #4547: a generated CJK list label such as 第十二章 still counts as one word.
#[test]
fn word_count_keeps_a_cjk_list_label_one_word() {
    let mut d = Document::new();
    let num_id = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    let aid = d.numbering.num(num_id).expect("list num exists").abstract_id;
    let a = Arc::make_mut(&mut d.numbering).abstracts.iter_mut().find(|a| a.id == aid).expect("abstract num exists");
    a.levels[0].format = section::NumFormat::ChineseCounting;
    a.levels[0].text = "第%1章".into();
    a.levels[0].start = 12;
    let mut p = Paragraph::with_text("总结", CharProps::default());
    p.props.numbering = Some(props::NumRef { num: num_id, level: 0 });
    d.body = vec![Arc::new(Block::Para(p))];
    // The label 第十二章 stays one word (#4547 changed only document text); 总结 is two.
    assert_eq!(d.word_count(), 1 + 2);
}

/// #11481: numbered-list labels split at em and en dashes just like paragraph text.
#[test]
fn word_count_splits_numbered_list_labels_at_em_and_en_dashes() {
    for dash in ['\u{2014}', '\u{2013}'] {
        let mut d = Document::new();
        let num_id = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
        let aid = d.numbering.num(num_id).expect("list num exists").abstract_id;
        let a = Arc::make_mut(&mut d.numbering).abstracts.iter_mut().find(|a| a.id == aid).expect("abstract num exists");
        a.levels[0].text = format!("Chapter %1{dash}Opening");
        let mut p = Paragraph::with_text("Intro", CharProps::default());
        p.props.numbering = Some(props::NumRef { num: num_id, level: 0 });
        d.body = vec![Arc::new(Block::Para(p))];

        let same_as_para = count_words(&format!("Chapter 1{dash}Opening Intro"));
        assert_eq!(same_as_para, 4);
        assert_eq!(d.word_count(), same_as_para, "dash U+{:04X}", dash as u32);
    }
}

#[test]
fn sections_and_section_mut() {
    let mut d = Document::from_text("a\nb\nc");
    if let Some(Block::Para(p)) = d.body.get_mut(0).map(Arc::make_mut) {
        p.section = Some(Box::new(SectionProps { landscape: true, ..Default::default() }));
    }
    let s = d.sections();
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].0, 0);
    assert_eq!(d.section_index_of(0), 0);
    assert_eq!(d.section_index_of(2), 1);
    d.section_mut(0).margin_left = 10.0;
    d.section_mut(2).margin_left = 20.0;
    assert_eq!(d.sections()[0].1.margin_left, 10.0);
    assert_eq!(d.last_section.margin_left, 20.0);
}

#[test]
fn parts_and_media() {
    let mut d = Document::new();
    let id = d.add_part(PartKind::Header, Vec::new());
    assert_eq!(d.story(StoryRef::Part(id)).map(|b| b.len()), Some(1));
    let k1 = d.add_media(vec![1, 2, 3], "png");
    let k2 = d.add_media(vec![1, 2, 3], "png");
    let k3 = d.add_media(vec![4], "png");
    assert_eq!(k1, k2);
    assert_ne!(k1, k3);
}

#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn many_distinct_media_add_in_linear_time() {
    // An import with tens of thousands of small distinct images (same length, differing only at
    // the end) used to compare each against every earlier one.
    let mut d = Document::new();
    let t = std::time::Instant::now();
    let n = 40_000u32;
    for i in 0..n {
        let mut bytes = vec![7u8; 256];
        bytes.extend(i.to_le_bytes());
        d.add_media(bytes, "png");
    }
    assert_eq!(d.media.len(), n as usize);
    // Duplicates still find their first copy, including media inserted directly.
    let mut first = vec![7u8; 256];
    first.extend(0u32.to_le_bytes());
    assert_eq!(d.add_media(first, "png"), "image1.png");
    d.media.insert("direct.png".into(), Arc::new(vec![9, 9]));
    assert_eq!(d.add_media(vec![9, 9], "png"), "direct.png");
    // About half a second on a loaded machine; the old scan took over two minutes.
    assert!(t.elapsed().as_secs_f32() < 10.0, "{:?}", t.elapsed());
    // The lookup cache isn't part of the document.
    let mut e = d.clone();
    e.media_index = MediaIndex::default();
    assert_eq!(d, e);
}

#[test]
fn media_keys_skip_taken_names_once() {
    let mut d = Document::new();
    // A file whose media already use the names add_media would pick next.
    for i in 2..2002u32 {
        d.media.insert(format!("image{i}.png"), Arc::new(i.to_le_bytes().to_vec()));
    }
    assert_eq!(d.add_media(vec![0], "png"), "image2002.png");
    assert_eq!(d.add_media(vec![1], "png"), "image2003.png");
    assert_eq!(d.add_media(vec![2], "png"), "image2004.png");
}

#[test]
fn free_ids_skip_taken_ones_instead_of_overflowing() {
    assert_eq!(free_id(None, std::iter::empty(), 1), Some(1));
    assert_eq!(free_id(Some(7), [3, 7].into_iter(), 1), Some(8));
    assert_eq!(free_id(Some(0), [0].into_iter(), 1), Some(1));
    // A file used the largest id: the lowest free one, not a wrapped 0 or a taken id.
    assert_eq!(free_id(Some(u32::MAX), [1, 2, 4, u32::MAX].into_iter(), 1), Some(3));
    assert_eq!(free_id(Some(u32::MAX), [u32::MAX, 1, 0, 1].into_iter(), 0), Some(2));
    // Every id from `min` up taken: none, rather than a duplicate.
    assert_eq!(free_id(Some(u32::MAX), [u32::MAX, u32::MAX - 1, u32::MAX - 2].into_iter(), u32::MAX - 2), None);
}

#[test]
fn parts_and_lists_after_the_largest_ids_take_free_ones() {
    // A file can carry any ids, 0 and u32::MAX included; new ones must not overflow or replace them.
    let mut d = Document::new();
    for id in [0, 1, u32::MAX] {
        let blocks = vec![para_block(Paragraph::with_text(&id.to_string(), CharProps::default()))];
        d.parts.insert(id, Part { kind: PartKind::Header, blocks, ..Default::default() });
    }
    let parts = d.parts.clone();
    assert_eq!(d.try_add_part(PartKind::Comment, Vec::new()), Ok(2));
    assert_eq!(d.add_part(PartKind::Footer, Vec::new()), 3);
    assert!(parts.iter().all(|(k, p)| d.parts.get(k) == Some(p)));

    let n = Arc::make_mut(&mut d.numbering);
    n.add_list(ListKind::Bullet);
    n.add_list(ListKind::Bullet);
    n.abstracts[1].id = u32::MAX;
    n.nums[1].id = u32::MAX;
    n.nums[1].abstract_id = u32::MAX;
    let lists = n.clone();
    let num = n.try_add_list(ListKind::Numbered).unwrap();
    assert_eq!((num, n.num(num).map(|x| x.abstract_id)), (2, Some(1)));
    assert_eq!(n.abstract_of(num).map(|a| &a.levels), Some(&numbering::levels_for(ListKind::Numbered)));
    assert_eq!(n.restart(num), Some(3));
    assert_eq!(n.num(3).map(|x| x.abstract_id), Some(1));
    assert_eq!((&n.abstracts[..2], &n.nums[..2]), (&lists.abstracts[..], &lists.nums[..]));
}

#[test]
fn clone_is_shallow() {
    let d = Document::from_text("a\nb");
    let mut e = d.clone();
    assert!(Arc::ptr_eq(&d.body[0], &e.body[0]));
    e.insert_text(&Pos::body(1, 0), "x", &CharProps::default()).unwrap();
    assert!(Arc::ptr_eq(&d.body[0], &e.body[0]));
    assert!(!Arc::ptr_eq(&d.body[1], &e.body[1]));
    assert_eq!(d.plain_text(StoryRef::Body), "a\nb");
}

/// [`Document::same_content`] is what tells the engine that a command changed nothing: it
/// must see every change, and it must not call two different documents the same.
#[test]
fn same_content_sees_every_change() {
    let d = Document::from_text("Hello\nWorld");
    assert!(d.same_content(&d.clone()), "a copy is the same document");
    // The text changed.
    let mut e = d.clone();
    e.insert_text(&Pos::body(0, 0), "x", &CharProps::default()).unwrap();
    assert!(!d.same_content(&e), "the text changed");
    // The formatting changed.
    let mut e = d.clone();
    e.format_range(&Pos::body(0, 0), &Pos::body(0, 5), &|c| c.bold = Some(true)).unwrap();
    assert!(!d.same_content(&e), "the formatting changed");
    // The styles changed.
    let mut e = d.clone();
    Arc::make_mut(&mut e.styles).get_mut("Normal").unwrap().chr.bold = Some(true);
    assert!(!d.same_content(&e), "a style changed");
    // The lists changed.
    let mut e = d.clone();
    Arc::make_mut(&mut e.numbering).add_list(ListKind::Numbered);
    assert!(!d.same_content(&e), "a list was added");
    // The settings changed.
    let mut e = d.clone();
    e.settings.track_changes = true;
    assert!(!d.same_content(&e), "a setting changed");
    // The metadata changed.
    let mut e = d.clone();
    e.core.title = "Draft".into();
    assert!(!d.same_content(&e), "the title changed");
    // A part changed.
    let mut e = d.clone();
    e.add_part(PartKind::Header, vec![para_block(Paragraph::new())]);
    assert!(!d.same_content(&e), "a part was added");
    // A picture changed.
    let mut e = d.clone();
    e.media.insert("i.png".into(), Arc::new(vec![1, 2, 3]));
    assert!(!d.same_content(&e), "a picture was added");
    // A revision was recorded.
    let mut e = d.clone();
    e.revisions.push(Revision::new(RevisionKind::Insert, "Mira", "2026-10-23T00:00:00Z"));
    assert!(!d.same_content(&e), "a revision was recorded");
    // A comment was added.
    let mut e = d.clone();
    e.comments.insert(1, Comment { author: "Mira".into(), ..Default::default() });
    assert!(!d.same_content(&e), "a comment was added");
    // A paragraph that was marked as changed but holds the same content is the same.
    let mut e = d.clone();
    e.para_mut(StoryRef::Body, &Path::top(0)).unwrap().touch();
    assert!(d.same_content(&e), "the paragraph only changed its counter");
    // A table copied for an edit: the same until a cell's content changes.
    let mut d = Document::from_text("Hello");
    d.body.insert(0, Arc::new(Block::Table(Table::new(2, 2, 200.0))));
    let mut e = d.clone();
    Arc::make_mut(&mut e.body[0]);
    assert!(!Arc::ptr_eq(&d.body[0], &e.body[0]));
    assert!(d.same_content(&e), "the table was only copied");
    let Block::Table(t) = Arc::make_mut(&mut e.body[0]) else { panic!("a table") };
    t.rows[1].cells[1].blocks[0] = para_block(Paragraph::with_text("x", CharProps::default()));
    assert!(!d.same_content(&e), "a cell's text changed");
    // A building block was added.
    let mut e = d.clone();
    e.glossary.push(BuildingBlock { name: "Sign-off".into(), ..Default::default() });
    assert!(!d.same_content(&e), "a building block was added");
}

#[test]
fn json_round_trip() {
    let mut d = Document::from_text("Hello\nWorld");
    d.format_range(&Pos::body(0, 0), &Pos::body(0, 5), &|c| c.bold = Some(true)).unwrap();
    let j = serde_json::to_string(&d).unwrap();
    let back: Document = serde_json::from_str(&j).unwrap();
    assert_eq!(back.plain_text(StoryRef::Body), "Hello\nWorld");
    assert_eq!(back.para(StoryRef::Body, &Path::top(0)).unwrap().runs[0].props.bold, Some(true));
}

#[test]
fn ensure_nonempty_repairs() {
    let mut d = Document::new();
    d.body.clear();
    d.body.push(Arc::new(Block::Table(Table::new(1, 1, 100.0))));
    d.ensure_nonempty();
    assert!(matches!(d.body.last().map(|b| &**b), Some(Block::Para(_))));
}

#[test]
fn text_box_anchor_finds_the_owning_shape() {
    let mut d = Document::from_text("Before after");
    let id = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("Inside", CharProps::default()))]);
    let shape = |story| InlineObject::Shape {
        kind: para::ShapeKind::TextBox,
        w: 144.0,
        h: 72.0,
        fill: None,
        stroke: None,
        stroke_width: 0.75,
        float: Default::default(),
        story,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    // A plain shape before it doesn't count.
    d.insert_object(&Pos::body(0, 0), shape(None), &CharProps::default()).unwrap();
    let end = d.insert_object(&Pos::body(0, 10), shape(Some(id)), &CharProps::default()).unwrap();
    assert_eq!(d.text_box_anchor(id), Some(end));
    assert_eq!(d.text_box_anchor(id + 1), None);
}

#[test]
fn word_count_including_notes_counts_used_boxes_and_notes_only() {
    let mut d = Document::from_text("one two");
    let shape = |story| InlineObject::Shape {
        kind: para::ShapeKind::TextBox,
        w: 144.0,
        h: 72.0,
        fill: None,
        stroke: None,
        stroke_width: 0.75,
        float: Default::default(),
        story: Some(story),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let boxed = d.add_part(PartKind::TextBox, para_of("three four"));
    let nested = d.add_part(PartKind::TextBox, para_of("five"));
    let note = d.add_part(PartKind::Footnote, para_of("six seven"));
    // Not counted: an orphaned box (deleted or cut), a header, a comment.
    d.add_part(PartKind::TextBox, para_of("orphan words here"));
    d.add_part(PartKind::Header, para_of("header words"));
    d.add_part(PartKind::Comment, para_of("comment words"));
    d.insert_object(&Pos::body(0, 3), shape(boxed), &CharProps::default()).unwrap();
    d.insert_object(&Pos { story: StoryRef::Part(boxed), path: Path::top(0), off: 0 }, shape(nested), &CharProps::default()).unwrap();
    d.insert_object(
        &Pos::body(0, 0),
        InlineObject::NoteRef { kind: para::NoteKind::Footnote, id: note, custom: String::new() },
        &CharProps::default(),
    )
    .unwrap();
    // A box pointing at a header doesn't make the header count.
    let hdr = d.parts.iter().find(|(_, p)| p.kind == PartKind::Header).map(|(k, _)| *k).unwrap();
    d.insert_object(&Pos::body(0, 0), shape(hdr), &CharProps::default()).unwrap();
    assert_eq!(d.word_count(), 2);
    assert_eq!(d.word_count_including_notes(), 7);
    assert_eq!(d.counted_stories(), vec![StoryRef::Body, StoryRef::Part(note), StoryRef::Part(boxed), StoryRef::Part(nested)]);
}

#[test]
fn counted_stories_survive_self_nested_boxes() {
    let mut d = Document::from_text("a");
    let id = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("b", CharProps::default()))]);
    let shape = InlineObject::Shape {
        kind: para::ShapeKind::TextBox,
        w: 10.0,
        h: 10.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: Some(id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    d.insert_object(&Pos::body(0, 0), shape.clone(), &CharProps::default()).unwrap();
    d.insert_object(&Pos { story: StoryRef::Part(id), path: Path::top(0), off: 0 }, shape, &CharProps::default()).unwrap();
    assert_eq!(d.word_count_including_notes(), 2);
}

#[test]
fn prune_text_boxes_drops_only_unshown_ones() {
    let shape = |story| InlineObject::Shape {
        kind: para::ShapeKind::TextBox,
        w: 50.0,
        h: 20.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: Some(story),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let mut d = Document::from_text("body");
    assert_eq!(d.prune_text_boxes(), 0, "nothing to do without text boxes");
    let shown = d.add_part(PartKind::TextBox, para_of("shown"));
    let nested = d.add_part(PartKind::TextBox, para_of("inside shown"));
    let orphan = d.add_part(PartKind::TextBox, para_of("deleted box"));
    let orphan_child = d.add_part(PartKind::TextBox, para_of("inside the deleted box"));
    let hdr = d.add_part(PartKind::Header, para_of("header"));
    let in_header = d.add_part(PartKind::TextBox, para_of("box in the header"));
    d.insert_object(&Pos::body(0, 0), shape(shown), &CharProps::default()).unwrap();
    let at = |id| Pos { story: StoryRef::Part(id), path: Path::top(0), off: 0 };
    d.insert_object(&at(shown), shape(nested), &CharProps::default()).unwrap();
    d.insert_object(&at(orphan), shape(orphan_child), &CharProps::default()).unwrap();
    d.insert_object(&at(hdr), shape(in_header), &CharProps::default()).unwrap();
    assert_eq!(d.prune_text_boxes(), 2);
    let kept: Vec<u32> = d.parts.keys().copied().collect();
    assert_eq!(kept, vec![shown, nested, hdr, in_header]);
    assert_eq!(d.prune_text_boxes(), 0);
}

#[test]
fn prune_text_boxes_follows_chain_links_transitively() {
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let mut d = Document::from_text("body");
    let a = d.add_part(PartKind::TextBox, para_of("head"));
    let b = d.add_part(PartKind::TextBox, para_of("continuation"));
    let c = d.add_part(PartKind::TextBox, para_of("tail"));
    let nested_in_b = d.add_part(PartKind::TextBox, para_of("nested in continuation"));
    let cyc_a = d.add_part(PartKind::TextBox, para_of("cycle a"));
    let cyc_b = d.add_part(PartKind::TextBox, para_of("cycle b"));
    let orphan_head = d.add_part(PartKind::TextBox, para_of("unreached head"));
    let orphan_tail = d.add_part(PartKind::TextBox, para_of("unreached tail"));
    let dangling_holder = d.add_part(PartKind::TextBox, para_of("dangling link"));

    d.body.extend(box_para(a, 1));
    d.body.extend(box_para(cyc_a, 2));
    d.body.extend(box_para(dangling_holder, 3));
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    d.parts.get_mut(&b).unwrap().body.next = Some(c);
    d.parts.get_mut(&b).unwrap().blocks.extend(box_para(nested_in_b, 4));
    d.parts.get_mut(&cyc_a).unwrap().body.next = Some(cyc_b);
    d.parts.get_mut(&cyc_b).unwrap().body.next = Some(cyc_a);
    d.parts.get_mut(&orphan_head).unwrap().body.next = Some(orphan_tail);
    d.parts.get_mut(&dangling_holder).unwrap().body.next = Some(9999);

    assert_eq!(d.prune_text_boxes(), 2);
    let kept: Vec<u32> = d.parts.keys().copied().collect();
    assert_eq!(kept, vec![a, b, c, nested_in_b, cyc_a, cyc_b, dangling_holder]);
    assert_eq!(d.parts[&a].body.next, Some(b));
    assert_eq!(d.parts[&b].body.next, Some(c));
    assert_eq!(d.plain_text(StoryRef::Part(b)), "continuation\ncell");
    assert_eq!(d.plain_text(StoryRef::Part(c)), "tail");
    assert_eq!(d.parts[&dangling_holder].body.next, None, "dangling link cleared when unreached boxes prune");
    assert_eq!(d.prune_text_boxes(), 0);
}

#[test]
fn prune_text_boxes_preserves_preexisting_dangling_link_when_nothing_pruned() {
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let mut d = Document::from_text("body");
    let head = d.add_part(PartKind::TextBox, para_of("head"));
    let tail = d.add_part(PartKind::TextBox, para_of("tail"));
    let dangling = d.add_part(PartKind::TextBox, para_of("dangling"));

    d.body.extend(box_para(head, 1));
    d.body.extend(box_para(tail, 2));
    d.body.extend(box_para(dangling, 3));
    d.parts.get_mut(&head).unwrap().body.next = Some(tail);
    d.parts.get_mut(&dangling).unwrap().body.next = Some(9999);

    assert_eq!(d.prune_text_boxes(), 0);
    let kept: Vec<u32> = d.parts.keys().copied().collect();
    assert_eq!(kept, vec![head, tail, dangling]);
    assert_eq!(d.parts[&dangling].body.next, Some(9999), "pre-existing dangling link left alone when no boxes prune");
    assert_eq!(d.parts[&head].body.next, Some(tail), "valid link untouched");
}

#[test]
fn prune_text_boxes_keeps_separator_anchored_boxes_and_chains() {
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let mut d = Document::from_text("body");
    let sep_box = d.add_part(PartKind::TextBox, para_of("in footnote separator"));
    let sep_chain = d.add_part(PartKind::TextBox, para_of("chained from separator box"));
    let notice_box = d.add_part(PartKind::TextBox, para_of("in endnote notice"));
    let orphan = d.add_part(PartKind::TextBox, para_of("unshown"));

    d.parts.get_mut(&sep_box).unwrap().body.next = Some(sep_chain);
    let mut sep_p = Paragraph::new();
    sep_p.insert_object(0, test_shape(Some(sep_box)), &CharProps::default()).unwrap();
    d.footnote_separators.separator = Some(vec![para_block(sep_p)]);

    let mut notice_p = Paragraph::new();
    notice_p.insert_object(0, test_shape(Some(notice_box)), &CharProps::default()).unwrap();
    d.endnote_separators.continuation_notice = Some(vec![para_block(notice_p)]);

    assert_eq!(d.prune_text_boxes(), 1);
    let kept: Vec<u32> = d.parts.keys().copied().collect();
    assert_eq!(kept, vec![sep_box, sep_chain, notice_box]);
    assert!(!d.parts.contains_key(&orphan));
    assert_eq!(d.parts[&sep_box].body.next, Some(sep_chain));
    assert_eq!(d.prune_text_boxes(), 0);
}

/// A text-box shape (`story: Some(id)`) or plain shape (`story: None`) for nested-group tests.
fn test_shape(story: Option<u32>) -> InlineObject {
    InlineObject::Shape {
        kind: para::ShapeKind::TextBox,
        w: 50.0,
        h: 20.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    }
}

/// A group holding `children`.
fn test_group(children: Vec<InlineObject>) -> InlineObject {
    InlineObject::Group {
        w: 100.0,
        h: 100.0,
        float: Default::default(),
        ch_w: 100.0,
        ch_h: 100.0,
        children: children.into_iter().map(|obj| para::GroupChild { x: 0.0, y: 0.0, obj }).collect(),
        canvas: None,
    }
}

/// `obj` wrapped inside `levels` nested [`InlineObject::Group`]s.
fn nested_group(levels: usize, obj: InlineObject) -> InlineObject {
    (0..levels).fold(obj, |inner, _| test_group(vec![inner]))
}

#[test]
fn nested_group_text_boxes_are_collected_and_slots_repointed_in_order() {
    let mut outer = test_group(vec![
        test_shape(Some(1)),
        test_shape(None),
        nested_group(1, test_shape(Some(2))),                                        // depth 2 from outer
        test_group(vec![nested_group(1, test_shape(Some(3))), test_shape(Some(4))]), // depth 3 and depth 2
        nested_group(39, test_shape(Some(5))),                                       // depth 40 from outer
    ]);
    assert_eq!(outer.text_boxes(), vec![1, 2, 3, 4, 5]);
    let slots = outer.text_box_slots();
    assert_eq!(slots.len(), 6);
    for id in slots.into_iter().flatten() {
        *id += 100;
    }
    assert_eq!(outer.text_boxes(), vec![101, 102, 103, 104, 105]);
}

#[test]
fn prune_text_boxes_keeps_nested_group_boxes_and_drops_unreachable() {
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let mut d = Document::from_text("body");
    let depth2 = d.add_part(PartKind::TextBox, para_of("depth 2"));
    let depth3 = d.add_part(PartKind::TextBox, para_of("depth 3"));
    let deep = d.add_part(PartKind::TextBox, para_of("depth 40"));
    let linked_live = d.add_part(PartKind::TextBox, para_of("linked follower"));
    let orphan = d.add_part(PartKind::TextBox, para_of("unreachable"));
    let orphan_nested = d.add_part(PartKind::TextBox, para_of("inside unreachable"));

    // Live link between two nested-group boxes and a dangling link to a nonexistent part.
    d.parts.get_mut(&depth2).unwrap().body.next = Some(linked_live);
    d.parts.get_mut(&depth3).unwrap().body.next = Some(9999);

    d.insert_object(&Pos::body(0, 0), nested_group(2, test_shape(Some(depth2))), &CharProps::default()).unwrap();
    d.insert_object(&Pos::body(0, 0), nested_group(3, test_shape(Some(depth3))), &CharProps::default()).unwrap();
    d.insert_object(&Pos::body(0, 0), nested_group(40, test_shape(Some(deep))), &CharProps::default()).unwrap();
    d.insert_object(&Pos::body(0, 0), nested_group(2, test_shape(Some(linked_live))), &CharProps::default()).unwrap();
    let at_orphan = Pos { story: StoryRef::Part(orphan), path: Path::top(0), off: 0 };
    d.insert_object(&at_orphan, nested_group(2, test_shape(Some(orphan_nested))), &CharProps::default()).unwrap();

    assert_eq!(d.prune_text_boxes(), 2);
    let kept: Vec<u32> = d.parts.keys().copied().collect();
    assert_eq!(kept, vec![depth2, depth3, deep, linked_live]);
    assert_eq!(d.plain_text(StoryRef::Part(depth2)), "depth 2");
    assert_eq!(d.plain_text(StoryRef::Part(depth3)), "depth 3");
    assert_eq!(d.plain_text(StoryRef::Part(deep)), "depth 40");
    assert_eq!(d.parts.get(&depth2).unwrap().body.next, Some(linked_live), "live chain link stays");
    assert_eq!(d.parts.get(&depth3).unwrap().body.next, None, "dangling chain link is cleared");
    assert_eq!(d.prune_text_boxes(), 0);
}

#[test]
fn prune_text_boxes_terminates_on_cyclic_nested_group_stories() {
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let mut d = Document::from_text("body");
    let a = d.add_part(PartKind::TextBox, para_of("a"));
    let b = d.add_part(PartKind::TextBox, para_of("b"));
    let dead_c = d.add_part(PartKind::TextBox, para_of("dead c"));
    let dead_d = d.add_part(PartKind::TextBox, para_of("dead d"));

    let at = |id| Pos { story: StoryRef::Part(id), path: Path::top(0), off: 0 };
    // Reachable cycle: body -> nested group -> a -> nested group -> b -> nested group -> (a, b).
    d.insert_object(&Pos::body(0, 0), nested_group(2, test_shape(Some(a))), &CharProps::default()).unwrap();
    d.insert_object(&at(a), nested_group(2, test_shape(Some(b))), &CharProps::default()).unwrap();
    d.insert_object(&at(b), nested_group(2, test_group(vec![test_shape(Some(a)), test_shape(Some(b))])), &CharProps::default()).unwrap();
    // Unreachable cycle: dead_c <-> dead_d through nested groups.
    d.insert_object(&at(dead_c), nested_group(2, test_shape(Some(dead_d))), &CharProps::default()).unwrap();
    d.insert_object(&at(dead_d), nested_group(2, test_shape(Some(dead_c))), &CharProps::default()).unwrap();

    assert_eq!(d.prune_text_boxes(), 2);
    let kept: Vec<u32> = d.parts.keys().copied().collect();
    assert_eq!(kept, vec![a, b]);
    assert_eq!(d.counted_stories(), vec![StoryRef::Body, StoryRef::Part(a), StoryRef::Part(b)]);
}

/// `blocks` in the only cell of `levels` tables, each nested in the next.
fn nested_tables(levels: usize, blocks: Blocks) -> Blocks {
    (0..levels).fold(blocks, |inner, _| {
        let mut t = Table::new(1, 1, 100.0);
        t.rows[0].cells[0].blocks = inner;
        vec![Arc::new(Block::Table(t))]
    })
}

#[test]
fn word_count_keeps_list_order_through_a_deep_table() {
    let mut d = Document::new();
    d.revisions.push(Revision::new(RevisionKind::Delete, "Writer", ""));
    let num = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    let aid = d.numbering.num(num).unwrap().abstract_id;
    let list = Arc::make_mut(&mut d.numbering).abstracts.iter_mut().find(|a| a.id == aid).unwrap();
    list.levels[0].format = section::NumFormat::CardinalText;
    list.levels[0].start = 99;
    let item = |text| {
        let mut p = Paragraph::with_text(text, CharProps::default());
        p.props.numbering = Some(props::NumRef { num, level: 0 });
        p
    };
    let mut first = item("sun");
    first.mark.del = Some(0);
    let mut last = item("flower");
    last.mark.del = Some(0);
    let mut t = Table::new(1, 2, 200.0);
    t.rows[0].cells[0].blocks = vec![para_block(first), para_block(last)];
    t.rows[0].cells[1].blocks = Document::from_text("seed").body;
    d.body = nested_tables(PARA_WALK_DEPTH, vec![Arc::new(Block::Table(t))]);
    d.body.push(para_block(item("water")));
    // Ninety-nine sunflower | seed | One Hundred water. The second mark can't join cells.
    assert_eq!(d.word_count(), 6);
}

#[test]
fn range_word_count_follows_a_selection_inside_a_deep_cell() {
    let mut d = Document::new();
    d.revisions.push(Revision::new(RevisionKind::Delete, "Writer", ""));
    let mut first = Paragraph::with_text("a sun", CharProps::default());
    first.mark.del = Some(0);
    let mut blocks = Document::from_text("flower\nseed packet").body;
    blocks.insert(0, para_block(first));
    for depth in [PARA_WALK_DEPTH, PARA_WALK_DEPTH + 1] {
        d.body = nested_tables(depth, blocks.clone());
        let path = Path(vec![0; 3 * depth + 1]);
        let at = |i, off| Pos::new(StoryRef::Body, path.with_last(i), off);
        let start = at(0, 2);
        let end = at(2, 4);
        assert_eq!(d.range_word_count(&at(1, 0), &at(1, 6)), 1, "flower at depth {depth}");
        assert_eq!(d.copy_range(&start, &end).counted_text(), "sun\nflower\nseed");
        assert_eq!(d.range_word_count(&end, &start), 2, "sunflower seed at depth {depth}");
    }
}

#[test]
fn range_word_count_includes_a_nested_table_only_when_the_selection_takes_it() {
    let mut d = Document::new();
    let mut row = Table::new(1, 2, 200.0);
    let mut left = Document::from_text("north").body;
    left.extend(nested_tables(1, Document::from_text("centre").body));
    left.extend(Document::from_text("south").body);
    row.rows[0].cells[0].blocks = left;
    row.rows[0].cells[1].blocks = Document::from_text("east").body;
    d.body = nested_tables(PARA_WALK_DEPTH - 1, vec![Arc::new(Block::Table(row)), para_block(Paragraph::new())]);
    let prefix = vec![0; 3 * (PARA_WALK_DEPTH - 1) + 1];
    let at = |cell, i, off| Pos::new(StoryRef::Body, Path([prefix.as_slice(), &[0, cell, i]].concat()), off);
    let end = at(1, 0, 4);
    // A partial row takes only the paragraphs the story walk sees. The whole row and
    // the range within its first cell both take the nested table as a block.
    assert_eq!(d.range_word_count(&at(0, 0, 1), &end), 3);
    assert_eq!(d.range_word_count(&at(0, 0, 0), &end), 4);
    assert_eq!(d.range_word_count(&at(0, 0, 1), &at(0, 2, 5)), 3);
}

/// A paragraph showing text box story `story` (drawing id `id`).
fn box_para(story: u32, id: u32) -> Blocks {
    let shape = InlineObject::Shape {
        kind: para::ShapeKind::TextBox,
        w: 50.0,
        h: 20.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: Some(story),
        freeform: None,
        effects: Default::default(),
        extra: connector::ShapeExtra { id, ..Default::default() },
    };
    let mut p = Paragraph::with_text("cell", CharProps::default());
    p.insert_object(0, shape, &CharProps::default()).unwrap();
    vec![para_block(p)]
}

#[test]
fn adopting_relinks_lists_in_deeply_nested_tables() {
    // As #1339: a list paragraph 20 tables down takes the list it is brought in with.
    let mut ours = Document::from_text("ours");
    let our_list = Arc::make_mut(&mut ours.numbering).add_list(numbering::ListKind::Bullet);
    let mut theirs = Document::from_text("theirs");
    let list = Arc::make_mut(&mut theirs.numbering).add_list(numbering::ListKind::Bullet);
    assert_eq!(list, our_list);
    let mut p = Paragraph::with_text("item", CharProps::default());
    p.props.numbering = Some(props::NumRef { num: list, level: 0 });
    theirs.body = nested_tables(20, vec![para_block(p)]);
    let mut nums = Vec::new();
    for b in &ours.adopt(theirs).blocks {
        edit::each_para(b, 0, &mut |p| nums.extend(p.props.numbering.map(|n| n.num)));
    }
    assert_eq!(nums.len(), 1);
    assert_ne!(nums[0], our_list);
}

#[test]
fn adopting_a_table_keeps_the_author_of_a_merge_in_earlier_cell_formatting() {
    use crate::props::{CellMergeChange, CellProps, MergeMark, PropChange};

    let revision = |author| Revision::new(RevisionKind::Format, author, "");
    let mut target = Document::new();
    target.revisions.push(revision("Destination editor"));
    let mut source = Document::new();
    source.revisions = vec![revision("Merge editor"), revision("First formatter"), revision("Last formatter")];

    let merge = CellMergeChange { rev: 0, v_merge: Some(MergeMark::Restart), v_merge_orig: None };
    let earliest = CellProps { merge_change: Some(merge), ..Default::default() };
    let previous = CellProps {
        fmt_change: PropChange::boxed(1, earliest),
        merge_change: Some(CellMergeChange { rev: 3, ..merge }), // Missing from the source revision table.
        ..Default::default()
    };
    let mut table = Table::new(1, 1, 100.0);
    table.rows[0].cells[0].props.fmt_change = PropChange::boxed(2, previous);
    source.body = vec![Arc::new(Block::Table(table))];

    let pasted = target.adopt(source);
    let Some(Block::Table(table)) = pasted.blocks.first() else { panic!("expected the pasted table") };
    let current = table.rows[0].cells[0].props.fmt_change.as_ref().unwrap();
    let previous = current.old.fmt_change.as_ref().unwrap();
    let pasted_merge = previous.old.merge_change.unwrap();
    assert_eq!(target.revisions[pasted_merge.rev as usize].author, "Merge editor");
    assert_eq!(pasted_merge.v_merge, merge.v_merge);
    assert_eq!(target.revisions[previous.rev as usize].author, "First formatter");
    assert!(current.old.merge_change.is_none(), "a missing source revision must not bind to a different change");
}

#[test]
fn text_boxes_shown_from_deeply_nested_tables_are_kept() {
    // #1339: the paragraph walk stopped 16 tables down, so a box shown only from deeper was taken
    // for unshown and the next edit pruned its story.
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let mut d = Document::from_text("body");
    let at_17 = d.add_part(PartKind::TextBox, para_of("17 tables down"));
    let at_40 = d.add_part(PartKind::TextBox, para_of("40 tables down"));
    let inner = d.add_part(PartKind::TextBox, para_of("deep in a box"));
    let outer = d.add_part(PartKind::TextBox, nested_tables(18, box_para(inner, 0)));
    let in_header = d.add_part(PartKind::TextBox, para_of("deep in a header"));
    let hdr = d.add_part(PartKind::Header, nested_tables(20, box_para(in_header, 0)));
    let unshown = d.add_part(PartKind::TextBox, para_of("shown nowhere"));
    d.body.extend(nested_tables(17, box_para(at_17, 0)));
    d.body.extend(nested_tables(40, box_para(at_40, 7)));
    d.body.extend(box_para(outer, 0));
    assert_eq!(d.prune_text_boxes(), 1);
    assert!(!d.parts.contains_key(&unshown));
    let kept: Vec<u32> = d.parts.keys().copied().collect();
    assert_eq!(kept, vec![at_17, at_40, inner, outer, in_header, hdr]);
    assert_eq!(d.prune_text_boxes(), 0);
    // Counted in reading order, the nested box after its own; new drawing ids above the deep one.
    let part = StoryRef::Part;
    assert_eq!(d.counted_stories(), vec![StoryRef::Body, part(at_17), part(at_40), part(outer), part(inner)]);
    assert_eq!(d.next_shape_id(), 8);
}

#[test]
fn a_deeply_nested_table_is_copied_with_its_text_boxes() {
    // A copy takes the box 17 tables down along, so pasting it into another document shows its
    // text, not the other document's box that happens to have the same id.
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let mut d = Document::from_text("body");
    let deep = d.add_part(PartKind::TextBox, para_of("deep box"));
    d.body.extend(nested_tables(17, box_para(deep, 0)));
    let frag = d.body_fragment();
    assert_eq!(frag.parts.keys().copied().collect::<Vec<_>>(), vec![deep]);
    let mut e = Document::new();
    let own = e.add_part(PartKind::TextBox, para_of("its own box"));
    assert_eq!(own, deep, "the same id in both documents");
    e.body = box_para(own, 0);
    let end = e.end_of(StoryRef::Body);
    e.insert_fragment(&end, &frag).unwrap();
    let mut shown = Vec::new();
    e.objects_in_reading_order(&mut |o| shown.extend(o.text_box()));
    let texts: Vec<String> = shown.iter().map(|id| e.plain_text(StoryRef::Part(*id))).collect();
    assert_eq!(texts, vec!["its own box", "deep box"]);
}

#[test]
fn notes_in_text_box_follow_nested_boxes_once() {
    let shape = |story| InlineObject::Shape {
        kind: para::ShapeKind::TextBox,
        w: 50.0,
        h: 20.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: Some(story),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let note = |id| InlineObject::NoteRef { kind: para::NoteKind::Footnote, id, custom: String::new() };
    let mut d = Document::new();
    let outer = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::new())]);
    let inner = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::new())]);
    let (n1, n2) = (d.add_part(PartKind::Footnote, Vec::new()), d.add_part(PartKind::Footnote, Vec::new()));
    let at = |id| Pos { story: StoryRef::Part(id), path: Path::top(0), off: 0 };
    // outer: [note n1][box inner][box outer (itself)]; inner: [note n2]
    d.insert_object(&at(outer), shape(outer), &CharProps::default()).unwrap();
    d.insert_object(&at(outer), shape(inner), &CharProps::default()).unwrap();
    d.insert_object(&at(outer), note(n1), &CharProps::default()).unwrap();
    d.insert_object(&at(inner), note(n2), &CharProps::default()).unwrap();
    assert_eq!(d.notes_in_text_box(outer), vec![n1, n2]);
    assert_eq!(d.notes_in_text_box(inner), vec![n2]);
    assert!(d.notes_in_text_box(n1).is_empty(), "not a text box");
}

fn fs(instr: &str) -> InlineObject {
    InlineObject::FieldStart { instr: instr.into(), locked: false, dirty: false }
}

#[test]
fn field_ranges_pair_across_paragraphs_and_nest() {
    let mut d = Document::from_text("See .\nBib one\nBib two");
    let c = CharProps::default();
    // Citation in paragraph 0: "See ␣[cite](Smith 2020)␣." with a nested field inside.
    let p0 = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p0.insert_object(4, fs("ADDIN ZOTERO_ITEM CSL_CITATION {}"), &c).unwrap();
    let n = p0.insert_text(7, "(Smith 2020)", &c).unwrap();
    p0.insert_object(7 + n, InlineObject::FieldEnd, &c).unwrap();
    p0.insert_object(7, fs("ADDIN inner"), &c).unwrap();
    p0.insert_object(10, InlineObject::FieldEnd, &c).unwrap();
    // Bibliography from paragraph 1 to the end of paragraph 2.
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().insert_object(0, fs("ADDIN ZOTERO_BIBL {} CSL_BIBLIOGRAPHY"), &c).unwrap();
    let p2 = d.para_mut(StoryRef::Body, &Path::top(2)).unwrap();
    let end = p2.len();
    p2.insert_object(end, InlineObject::FieldEnd, &c).unwrap();

    let r = d.field_ranges(StoryRef::Body);
    assert_eq!(r.len(), 3);
    assert!(r[0].instr.starts_with("ADDIN ZOTERO_ITEM"));
    assert_eq!((r[0].start.off, r[0].depth), (4, 0));
    assert_eq!((r[1].instr.as_str(), r[1].depth), ("ADDIN inner", 1));
    assert_eq!(r[2].start.path, Path::top(1));
    assert_eq!(r[2].end.path, Path::top(2));
    assert!(!d.has_unbalanced_field_ranges());
    assert_eq!(d.balance_field_ranges(), 0);
    // Markers contribute no text.
    assert_eq!(d.plain_text(StoryRef::Body), "See (Smith 2020).\nBib one\nBib two");
}

#[test]
fn orphan_field_markers_are_removed() {
    let mut d = Document::from_text("ab\ncd");
    let c = CharProps::default();
    let p0 = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p0.insert_object(0, InlineObject::FieldEnd, &c).unwrap();
    // OBJ is three bytes: "␣a[x]b]" → start after "␣a", end after "b".
    p0.insert_object(4, fs("ADDIN x"), &c).unwrap();
    p0.insert_object(8, InlineObject::FieldEnd, &c).unwrap();
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().insert_object(1, fs("ADDIN open"), &c).unwrap();
    assert!(d.has_unbalanced_field_ranges());
    assert_eq!(d.balance_field_ranges(), 2);
    assert!(!d.has_unbalanced_field_ranges());
    let r = d.field_ranges(StoryRef::Body);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].instr, "ADDIN x");
    assert_eq!(d.plain_text(StoryRef::Body), "ab\ncd");
}

#[test]
fn custom_props_set_get_remove() {
    let mut d = Document::new();
    assert_eq!(d.custom_prop("ZOTERO_PREF_1"), None);
    d.set_custom_prop("ZOTERO_PREF_1", "<data/>");
    d.set_custom_prop("Other", "x");
    d.set_custom_prop("zotero_pref_1", "<data2/>");
    assert_eq!(d.custom_props.len(), 2);
    assert_eq!(d.custom_props[0].name, "ZOTERO_PREF_1");
    assert_eq!(d.custom_prop("Zotero_Pref_1"), Some("<data2/>"));
    assert!(d.remove_custom_prop("other"));
    assert!(!d.remove_custom_prop("other"));
    assert_eq!(d.custom_props.len(), 1);
}

/// A paragraph that is nothing but `objs` (built directly: inserting one at a time is slow too).
fn para_of_objects(objs: Vec<InlineObject>) -> Paragraph {
    let mut p = Paragraph::new();
    p.text = para::OBJ.to_string().repeat(objs.len());
    p.runs = vec![Run { len: p.text.len(), props: CharProps::default() }];
    p.objects = objs;
    p
}

#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn object_walks_are_linear_in_the_paragraph() {
    // #3614: loops of object_offsets + object_at recounted the objects before each one, so a
    // paragraph of 40,000 markers took seconds per walk.
    let n = 40_000u32;
    let w = para::OBJ.len_utf8();
    let mut objs: Vec<InlineObject> = Vec::new();
    for i in 0..n {
        objs.push(InlineObject::BookmarkStart { name: format!("b{i}") });
        objs.push(fs("ADDIN x"));
        objs.push(InlineObject::PermStart { id: i, group: "everyone".into(), editor: String::new() });
    }
    // Ranges close in the order they opened (the worst case for a backwards search).
    for i in 0..n {
        objs.push(InlineObject::FieldEnd);
        objs.push(InlineObject::PermEnd { id: i });
    }
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Para(para_of_objects(objs)))];
    let t = std::time::Instant::now();
    assert_eq!(d.bookmarks().len(), n as usize);
    assert_eq!(d.field_ranges(StoryRef::Body).len(), n as usize);
    let perms = d.perm_ranges();
    assert_eq!(perms.len(), n as usize);
    assert!(perms.iter().all(|r| r.end.off > r.start.off), "every range closed by its own end");
    assert_eq!(d.text_box_anchor(7), None);
    // A caret before a long row of field ends moves past all of them.
    let first_end = 3 * n as usize * w;
    let p = d.past_field_ends(&Pos::body(0, first_end));
    assert_eq!(p.off, first_end + w);
    // Under 0.3 s on a loaded machine; the old walks took minutes (360 s for the first test).
    assert!(t.elapsed().as_secs_f32() < 10.0, "{:?}", t.elapsed());

    let ends: Vec<InlineObject> = (0..n).map(|_| InlineObject::FieldEnd).collect();
    d.body = vec![Arc::new(Block::Para(para_of_objects(ends)))];
    let t = std::time::Instant::now();
    assert_eq!(d.past_field_ends(&Pos::body(0, 0)).off, n as usize * w);
    // Typing at the end of a row of block-level control starts.
    let block = ContentControl { block: true, ..Default::default() };
    let starts: Vec<InlineObject> = (0..n).map(|_| InlineObject::ControlStart { control: Box::new(block.clone()) }).collect();
    d.body = vec![Arc::new(Block::Para(para_of_objects(starts)))];
    let end = Pos::body(0, n as usize * w);
    assert_eq!(d.typing_pos(&end), end);
    assert!(t.elapsed().as_secs_f32() < 10.0, "{:?}", t.elapsed());
}

#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn deleting_across_many_lone_control_markers_is_not_quadratic() {
    // A millisecond now; the old delete took 18 s at 1,500 markers and 114 s at 3,000.
    let n = 3_000;
    let starts: Vec<InlineObject> = (0..n).map(|_| InlineObject::ControlStart { control: Box::default() }).collect();
    let mut d = Document::from_text("before\n\nafter");
    d.body[1] = Arc::new(Block::Para(para_of_objects(starts)));
    let t = std::time::Instant::now();
    let at = d.delete_range(&Pos::body(0, 3), &Pos::body(2, 2)).unwrap();
    assert_eq!(at, Pos::body(0, 3));
    assert_eq!(d.plain_text(StoryRef::Body), "befter");
    assert!(t.elapsed().as_secs_f32() < 10.0, "{:?}", t.elapsed());
}

/// #3973: looking up controls at each new paragraph must not revisit all earlier text.
#[test]
fn control_lookup_at_the_end_does_not_rescan_the_story() {
    let measure = |n: usize| {
        let mut d = Document::new();
        crate::work::count(|| {
            for i in 0..n {
                d.body.push(para_block(Paragraph::with_text("Text.", CharProps::default())));
                assert!(d.control_at(&Pos::body(i + 1, 5)).is_none());
            }
        })
    };
    let small = measure(64);
    let large = measure(512);
    assert!(small > 0 && large < small * 16, "eight times the paragraphs took {small} → {large} steps");
}

#[test]
fn a_control_can_span_a_plain_paragraph_and_close_in_the_last() {
    let mut d = Document::from_text("before\ninside\nafter");
    d.body[0] = para_block(para_of_objects(vec![InlineObject::ControlStart { control: Box::default() }]));
    d.body[2] = para_block(para_of_objects(vec![InlineObject::ControlEnd]));
    let at = Pos::body(1, 3);
    let control = d.control_at(&at).unwrap();
    assert_eq!(control.end, Pos::body(2, 0));
    assert!(d.control_at(&control.end).is_some());
    assert!(d.control_at(&Pos::body(2, para::OBJ.len_utf8())).is_none());
}

#[test]
fn control_markers_kept_are_sorted() {
    // `delete_range` groups the kept markers by paragraph and binary-searches each group, so
    // `kept_control_markers` must hand them over sorted and without repeats (review of #3874).
    let start = || InlineObject::ControlStart { control: Box::default() };
    let mut d = Document::from_text("before");
    // Controls open and close across paragraphs: 1 closes the one 0 opens, 3 the one 2 opens…
    for i in 0..12 {
        let objs = if i % 2 == 0 { vec![start(), start()] } else { vec![InlineObject::ControlEnd, InlineObject::ControlEnd] };
        d.body.push(Arc::new(Block::Para(para_of_objects(objs))));
    }
    d.body.push(Arc::new(Block::Para(Paragraph::with_text("after", CharProps::default()))));
    let w = para::OBJ.len_utf8();
    for (a, b) in [(Pos::body(2, w), Pos::body(11, w)), (Pos::body(1, w), Pos::body(12, w)), (Pos::body(3, w), Pos::body(8, 0))] {
        let kept = d.kept_control_markers(&a, &b);
        assert!(!kept.is_empty(), "{a:?}..{b:?}");
        assert!(kept.windows(2).all(|p| p[0] < p[1]), "sorted, no repeats: {kept:?}");
    }
}

#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn lone_table_open_markers_linear_time() {
    let mut d = Document::new();
    let mut t = Table::new(1, 1, 100.0);
    const COUNT: usize = 2_000;
    t.controls.open = (0..COUNT).map(|i| ContentControl { tag: format!("ctrl_{i}"), ..Default::default() }).collect();
    d.body.insert(0, Arc::new(Block::Table(t)));

    let mut paras = Vec::new();
    let mut tables = Vec::new();
    let timer = std::time::Instant::now();
    crate::control::orphans(&d.body, &mut Vec::new(), 0, &mut paras, &mut tables);

    assert_eq!(paras.len(), 0);
    assert_eq!(tables.len(), COUNT);
    for (i, (path, nth, is_open)) in tables.iter().enumerate() {
        assert_eq!(*path, Path::top(0));
        assert_eq!(*nth, i);
        assert!(*is_open);
    }

    assert!(d.has_unbalanced_controls());
    let removed = d.balance_controls();
    assert_eq!(removed, COUNT);
    assert!(!d.has_unbalanced_controls());
    assert!(timer.elapsed().as_secs_f32() < 10.0, "{:?}", timer.elapsed());
    let Block::Table(tbl) = &*d.body[0] else { panic!("expected table") };
    assert!(tbl.controls.open.is_empty());
}

#[test]
fn lone_table_open_markers_mixed_tables_and_paired() {
    let mut d = Document::new();
    let mut t0 = Table::new(1, 1, 100.0);
    t0.controls.open = (0..3).map(|i| ContentControl { tag: format!("t0_{i}"), ..Default::default() }).collect();
    t0.controls.close = 1;

    let mut t1 = Table::new(1, 1, 100.0);
    t1.controls.open = (0..2).map(|i| ContentControl { tag: format!("t1_{i}"), ..Default::default() }).collect();

    d.body = vec![Arc::new(Block::Table(t0)), Arc::new(Block::Table(t1))];

    let mut paras = Vec::new();
    let mut tables = Vec::new();
    crate::control::orphans(&d.body, &mut Vec::new(), 0, &mut paras, &mut tables);

    assert_eq!(paras.len(), 0);
    assert_eq!(tables, vec![(Path::top(0), 0, true), (Path::top(0), 1, true), (Path::top(1), 0, true), (Path::top(1), 1, true),]);

    let removed = d.balance_controls();
    assert_eq!(removed, 4);
    assert!(!d.has_unbalanced_controls());

    let Block::Table(res0) = &*d.body[0] else { panic!("expected table") };
    assert_eq!(res0.controls.open.len(), 1);
    assert_eq!(res0.controls.open[0].tag, "t0_2");
    assert_eq!(res0.controls.close, 1);

    let Block::Table(res1) = &*d.body[1] else { panic!("expected table") };
    assert!(res1.controls.open.is_empty());
    assert_eq!(res1.controls.close, 0);
}

#[test]
fn missing_picture_names_are_capped_at_a_char_boundary() {
    let mut d = Document::new();
    let long: String = "é".repeat(5000);
    d.missing_pictures.push(MissingPicture { part: long.clone(), story: long, reason: MissingPictureReason::MissingPart });
    let item = &d.missing_pictures.list[0];
    assert_eq!((item.part.chars().count(), item.story.chars().count()), (1024, 1024));
}

#[test]
fn missing_pictures_are_capped_deduplicated_and_not_content() {
    let mut d = Document::new();
    let item = |n: usize| MissingPicture { part: format!("p{n}"), story: "word/document.xml".into(), reason: MissingPictureReason::MissingPart };
    d.missing_pictures.push(item(0));
    d.missing_pictures.push(item(0));
    assert_eq!(d.missing_pictures.list.len(), 1);
    for n in 1..MAX_MISSING_PICTURES + 3 {
        d.missing_pictures.push(item(n));
    }
    assert_eq!(d.missing_pictures.list.len(), MAX_MISSING_PICTURES);
    assert!(d.missing_pictures.truncated);
    let e = Document::new();
    assert_eq!(d, e);
    assert!(d.same_content(&e));
    assert!(!serde_json::to_string(&d).unwrap().contains("p0"));
    assert_eq!(MissingPictureReason::ExternalTarget.label(), "external target");
}

#[test]
fn normalize_runs_reconciles_objects_with_markers() {
    let c = CharProps::default();
    let markers = |p: &Paragraph| p.text.chars().filter(|ch| *ch == '\u{FFFC}').count();
    let build = || {
        let mut d = Document::from_text("abc");
        let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.insert_object(1, fs("A"), &c).unwrap();
        p.insert_object(5, fs("B"), &c).unwrap();
        d
    };
    // More objects than markers (as a hand-edited .json can say): the surplus goes.
    let mut d = build();
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.push(fs("C"));
    d.normalize_runs();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!((markers(p), p.objects.len()), (2, 2));
    assert_eq!(p.objects, vec![fs("A"), fs("B")]);
    // More markers than objects: the unmatched marker goes, runs still cover the text.
    let mut d = build();
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.text.push('\u{FFFC}');
    p.runs[0].len += 3;
    d.normalize_runs();
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!((markers(p), p.objects.len()), (2, 2));
    assert_eq!(p.runs.iter().map(|r| r.len).sum::<usize>(), p.text.len());
    // Deleting the first marker keeps B on the second.
    p.delete(1, 4).unwrap();
    assert_eq!(p.objects, vec![fs("B")]);

    let mut d = build();
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.objects.push(fs("Surplus"));
    p.runs[0].len = 1;
    d.footnote_separators.continuation_notice = Some(d.body.clone());
    d.endnote_separators.separator = Some(d.body.clone());
    d.glossary.push(BuildingBlock { name: "Quick Parts example".into(), blocks: d.body.clone(), ..Default::default() });
    d.normalize_runs();
    for (name, blocks) in [
        ("footnote continuation notice", d.footnote_separators.continuation_notice.as_ref().unwrap()),
        ("endnote separator", d.endnote_separators.separator.as_ref().unwrap()),
        ("Quick Parts entry", &d.glossary[0].blocks),
    ] {
        edit::each_para(&blocks[0], 0, &mut |p| {
            assert_eq!(p.objects, vec![fs("A"), fs("B")], "{name} drops the surplus object");
            assert_eq!(p.runs.iter().map(|r| r.len).sum::<usize>(), p.text.len(), "{name} repairs its runs");
        });
    }
    // The cost is linear: the markers and runs `reconcile_objects` walks (`crate::work`), not a
    // timing. 8x the unmatched markers cost about 8x the steps, far more if each removal rescans.
    let reconcile = |extra: usize| {
        let mut p = Paragraph::default();
        p.objects = vec![fs("A")];
        p.text = format!("\u{FFFC}{}x", "\u{FFFC}".repeat(extra));
        p.runs = vec![Run { len: p.text.len(), props: c.clone() }];
        crate::work::count(|| {
            p.reconcile_objects();
            assert_eq!(p.text, "\u{FFFC}x");
            std::hint::black_box(&p);
        })
    };
    let (s1, s8) = (reconcile(2_000), reconcile(16_000));
    assert!(s1 > 0, "no steps counted, so the walk this test watches no longer counts them (crate::work)");
    let ratio = s8 as f64 / s1 as f64;
    assert!(ratio <= 12.0, "8x the markers cost {ratio:.1}x the steps ({s1} -> {s8})");
}

#[test]
fn reconcile_objects_drops_many_unmatched_markers_in_one_pass() {
    let c = CharProps::default();
    let mut d = Document::from_text("");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.insert_object(0, fs("A"), &c).unwrap();
    p.insert_object(p.text.len(), fs("B"), &c).unwrap();
    let extra = 50_000;
    // "<A>x<B>" followed by many unmatched markers around more text, in one run.
    p.text = format!("\u{FFFC}x\u{FFFC}{}y{}z", "\u{FFFC}".repeat(extra), "\u{FFFC}".repeat(extra));
    p.runs = vec![Run { len: p.text.len(), props: c.clone() }];
    p.reconcile_objects();
    assert_eq!(p.text, "\u{FFFC}x\u{FFFC}yz");
    assert_eq!(p.objects, vec![fs("A"), fs("B")]);
    assert_eq!(p.runs.iter().map(|r| r.len).sum::<usize>(), p.text.len());
}

#[test]
fn reconcile_objects_keeps_every_matched_object() {
    let c = CharProps::default();
    let n = 100_050;
    let mut d = Document::from_text("");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.text = "\u{FFFC}".repeat(n);
    p.objects = (0..n).map(|_| fs("A")).collect();
    p.runs = vec![Run { len: p.text.len(), props: c }];
    p.reconcile_objects();
    assert_eq!(p.objects.len(), n);
    assert_eq!(p.text.matches('\u{FFFC}').count(), n);
    assert_eq!(p.runs.iter().map(|r| r.len).sum::<usize>(), p.text.len());
}

#[test]
fn reconcile_objects_keeps_run_props_across_several_runs() {
    let (plain, bold) = (CharProps::default(), CharProps { bold: Some(true), ..CharProps::default() });
    let italic = CharProps { italic: Some(true), ..CharProps::default() };
    let mut d = Document::from_text("");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.objects = vec![fs("A")];
    // Runs: plain "a<A>b<X>" | bold "<X><X>" (only unmatched, becomes empty) | italic "<X>c<X>" | plain "d".
    let x = "\u{FFFC}";
    let parts = [
        (format!("a\u{FFFC}b{x}"), plain.clone()),
        (format!("{x}{x}"), bold),
        (format!("{x}c{x}"), italic.clone()),
        ("d".to_string(), plain.clone()),
    ];
    p.text = parts.iter().map(|(t, _)| t.as_str()).collect();
    p.runs = parts.iter().map(|(t, c)| Run { len: t.len(), props: c.clone() }).collect();
    p.reconcile_objects();
    assert_eq!(p.text, "a\u{FFFC}bcd");
    assert_eq!(p.objects, vec![fs("A")]);
    let got: Vec<(usize, CharProps)> = p.runs.iter().map(|r| (r.len, r.props.clone())).collect();
    // "a<A>b" plain (5 bytes: 1 + 3 + 1), "c" italic, "d" plain.
    assert_eq!(got, vec![(5, plain.clone()), (1, italic), (1, plain)]);
}

#[test]
fn reconcile_objects_marker_on_run_boundary_shrinks_the_right_run() {
    let (plain, bold) = (CharProps::default(), CharProps { bold: Some(true), ..CharProps::default() });
    let mut d = Document::from_text("");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    let x = "\u{FFFC}";
    // plain "ab" | bold "<X>cd" : the marker is the first byte of the second run.
    p.text = format!("ab{x}cd");
    p.runs = vec![Run { len: 2, props: plain.clone() }, Run { len: 2 + x.len(), props: bold.clone() }];
    p.reconcile_objects();
    assert_eq!(p.text, "abcd");
    let got: Vec<(usize, CharProps)> = p.runs.iter().map(|r| (r.len, r.props.clone())).collect();
    assert_eq!(got, vec![(2, plain), (2, bold)]);
}

#[test]
fn reconcile_objects_all_unmatched_markers_empties_the_paragraph() {
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let mut d = Document::from_text("");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.text = "\u{FFFC}".repeat(3);
    p.runs = vec![Run { len: p.text.len(), props: bold.clone() }];
    p.mark = CharProps { ins: Some(7), ..CharProps::default() };
    p.reconcile_objects();
    assert_eq!(p.text, "");
    assert!(p.objects.is_empty());
    assert!(p.runs.is_empty());
    // The mark takes the deleted formatting but keeps its own revision.
    assert_eq!(p.mark, CharProps { bold: Some(true), ins: Some(7), ..CharProps::default() });
}

fn shape_with_id(id: u32, story: Option<u32>) -> InlineObject {
    InlineObject::Shape {
        kind: para::ShapeKind::Rectangle,
        w: 50.0,
        h: 20.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story,
        freeform: None,
        effects: Default::default(),
        extra: connector::ShapeExtra { id, ..Default::default() },
    }
}

fn group_of(children: Vec<InlineObject>) -> InlineObject {
    InlineObject::Group {
        w: 100.0,
        h: 100.0,
        float: Default::default(),
        ch_w: 100.0,
        ch_h: 100.0,
        children: children.into_iter().map(|obj| para::GroupChild { x: 0.0, y: 0.0, obj }).collect(),
        canvas: None,
    }
}

fn nested_group_of(depth: usize, leaf: InlineObject) -> InlineObject {
    (0..depth).fold(leaf, |inner, _| group_of(vec![inner]))
}

#[test]
fn next_shape_id_accounts_for_shapes_in_nested_groups() {
    // Doubly-nested group carrying shape id 1: must not reissue id 1.
    let mut d = Document::from_text("body");
    d.insert_object(&Pos::body(0, 0), nested_group_of(2, shape_with_id(1, None)), &CharProps::default()).unwrap();
    assert_eq!(d.next_shape_id(), 2);

    // Deeper nesting (5-level and 40-level groups) with mixed siblings.
    d.insert_object(
        &Pos::body(0, 0),
        nested_group_of(5, group_of(vec![shape_with_id(42, None), nested_group_of(35, shape_with_id(99, None))])),
        &CharProps::default(),
    )
    .unwrap();
    assert_eq!(d.next_shape_id(), 100);

    // Nested group inside a secondary story (part).
    let hdr = d.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("hdr", CharProps::default()))]);
    let at_hdr = Pos { story: StoryRef::Part(hdr), path: Path::top(0), off: 0 };
    d.insert_object(&at_hdr, nested_group_of(3, shape_with_id(150, None)), &CharProps::default()).unwrap();
    assert_eq!(d.next_shape_id(), 151);
}

#[test]
fn next_shape_id_preserves_flat_group_and_ungrouped_allocation() {
    let mut d = Document::from_text("body");
    assert_eq!(d.next_shape_id(), 1);

    // Ungrouped shapes (including id 0).
    d.insert_object(&Pos::body(0, 0), shape_with_id(0, None), &CharProps::default()).unwrap();
    assert_eq!(d.next_shape_id(), 1);
    d.insert_object(&Pos::body(0, 0), shape_with_id(3, None), &CharProps::default()).unwrap();
    d.insert_object(&Pos::body(0, 0), shape_with_id(7, None), &CharProps::default()).unwrap();
    assert_eq!(d.next_shape_id(), 8);

    // Flat (1-level) group.
    d.insert_object(&Pos::body(0, 0), group_of(vec![shape_with_id(12, None), shape_with_id(4, None)]), &CharProps::default()).unwrap();
    assert_eq!(d.next_shape_id(), 13);

    // At u32::MAX, overflow falls back to an unused non-zero id rather than reissuing u32::MAX.
    d.insert_object(&Pos::body(0, 0), nested_group_of(2, shape_with_id(u32::MAX, None)), &CharProps::default()).unwrap();
    let id = d.next_shape_id();
    assert_ne!(id, 0);
    for used in [3, 4, 7, 12, u32::MAX] {
        assert_ne!(id, used);
    }
    assert_eq!(id, 1);
}

#[test]
fn next_shape_id_avoids_reissuing_u32_max_on_overflow() {
    // Non-overflow boundary: u32::MAX - 1 still advances to u32::MAX.
    let mut d = Document::from_text("body");
    d.insert_object(&Pos::body(0, 0), shape_with_id(u32::MAX - 1, None), &CharProps::default()).unwrap();
    assert_eq!(d.next_shape_id(), u32::MAX);

    // Once u32::MAX is in use inside a nested group, allocator must not reissue any in-use id.
    let hdr = d.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("hdr", CharProps::default()))]);
    let at_hdr = Pos { story: StoryRef::Part(hdr), path: Path::top(0), off: 0 };
    d.insert_object(&Pos::body(0, 0), shape_with_id(1, None), &CharProps::default()).unwrap();
    d.insert_object(&at_hdr, nested_group_of(2, shape_with_id(2, None)), &CharProps::default()).unwrap();
    d.insert_object(&Pos::body(0, 0), nested_group_of(3, shape_with_id(u32::MAX, None)), &CharProps::default()).unwrap();

    let in_use = [1, 2, u32::MAX - 1, u32::MAX];
    let first = d.next_shape_id();
    assert_ne!(first, 0);
    assert!(!in_use.contains(&first), "reissued in-use shape id {first}");
    assert_eq!(first, 3);

    // Using the returned id advances to the next unused id rather than repeating it.
    d.insert_object(&Pos::body(0, 0), nested_group_of(2, shape_with_id(first, None)), &CharProps::default()).unwrap();
    let second = d.next_shape_id();
    assert_ne!(second, 0);
    assert_ne!(second, first);
    assert!(!in_use.contains(&second), "reissued in-use shape id {second}");
    assert_eq!(second, 4);
}

#[test]
fn next_shape_id_terminates_on_cyclic_nested_group_stories() {
    // InlineObject::Group owns Vec<GroupChild> by value (and unsafe is forbidden), so a cyclic
    // in-memory Group tree cannot be constructed in safe Rust; mirror #8068 by constructing a
    // cyclic text-box story graph through nested groups instead.
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let mut d = Document::from_text("body");
    let a = d.add_part(PartKind::TextBox, para_of("a"));
    let b = d.add_part(PartKind::TextBox, para_of("b"));
    let at = |id| Pos { story: StoryRef::Part(id), path: Path::top(0), off: 0 };

    d.insert_object(&Pos::body(0, 0), nested_group_of(2, shape_with_id(5, Some(a))), &CharProps::default()).unwrap();
    d.insert_object(&at(a), nested_group_of(2, shape_with_id(10, Some(b))), &CharProps::default()).unwrap();
    d.insert_object(&at(b), nested_group_of(2, shape_with_id(25, Some(a))), &CharProps::default()).unwrap();

    assert_eq!(d.next_shape_id(), 26);
}

#[test]
fn next_shape_id_accounts_for_shapes_in_note_separators() {
    let blocks_with = |obj: InlineObject| -> Blocks {
        let mut p = Paragraph::with_text("sep", CharProps::default());
        p.insert_object(0, obj, &CharProps::default()).unwrap();
        vec![para_block(p)]
    };

    // A shape ID used only in a footnote separator story must not be reissued.
    let mut d = Document::from_text("body");
    d.footnote_separators.separator = Some(blocks_with(shape_with_id(1, None)));
    assert_eq!(d.next_shape_id(), 2);

    // Every footnote and endnote separator slot is walked, including nested groups and tables.
    d.footnote_separators.continuation_separator = Some(blocks_with(nested_group_of(2, shape_with_id(2, None))));
    d.footnote_separators.continuation_notice = Some(nested_tables(1, blocks_with(shape_with_id(5, None))));
    assert_eq!(d.next_shape_id(), 6);

    d.endnote_separators.separator = Some(blocks_with(shape_with_id(9, None)));
    assert_eq!(d.next_shape_id(), 10);

    d.endnote_separators.continuation_separator = Some(blocks_with(nested_group_of(3, shape_with_id(14, None))));
    assert_eq!(d.next_shape_id(), 15);

    // Overflow fallback also respects IDs held exclusively in note-separator stories.
    d.endnote_separators.continuation_notice = Some(blocks_with(nested_group_of(2, shape_with_id(u32::MAX, None))));
    let allocated = d.next_shape_id();
    assert_ne!(allocated, 0);
    for used in [1, 2, 5, 9, 14, u32::MAX] {
        assert_ne!(allocated, used);
    }
    assert_eq!(allocated, 3);
}
