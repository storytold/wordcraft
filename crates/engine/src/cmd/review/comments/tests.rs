use super::*;
use wordcraft_doc::{Document, Path};

fn marked(objects: Vec<InlineObject>) -> Session {
    let mut doc = Document::from_text("é tail");
    let p = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.text = format!("é{} tail", "\u{fffc}".repeat(objects.len()));
    p.runs.first_mut().unwrap().len = p.text.len();
    p.objects = objects;
    let part = doc.try_add_part(PartKind::Comment, vec![para_block(Paragraph::with_text("Original comment.", Default::default()))]).unwrap();
    doc.comments.insert(7, Comment { author: "Original author".into(), part, ..Default::default() });
    Session::new(doc)
}

fn marker_heavy(n: usize) -> Session {
    let mut objects: Vec<_> = (0..n).map(|id| InlineObject::BookmarkEnd { name: id.to_string() }).collect();
    objects.push(InlineObject::CommentStart { id: 7 });
    marked(objects)
}

fn scales(check: impl Fn(&mut Session, usize)) {
    let measure = |n| {
        let mut s = marker_heavy(n);
        wordcraft_doc::work::count(|| check(&mut s, n))
    };
    let a = measure(2_048);
    let b = measure(16_384);
    assert!(a > 0 && b <= a * 12, "steps for 8x the markers: {a} -> {b}");
}

#[test]
fn listing_markers_scales_without_rescanning_prefixes() {
    scales(|s, n| assert_eq!(comment_list(s), [(7, Some(Pos::body(0, 2 + n * 3)))]));
}

#[test]
fn caret_targeting_scales_without_rescanning_prefixes() {
    scales(|s, _| {
        s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
        assert_eq!(comment_at_caret(s), Some(7));
    });
}

#[test]
fn anchor_lookup_scales_without_rescanning_prefixes() {
    scales(|s, n| {
        remove_anchors(s, &BTreeSet::from([999])).unwrap();
        assert_eq!(s.doc.body[0].as_para().unwrap().objects.len(), n + 1);
    });
}

#[test]
fn unanchored_comments_follow_a_lone_end_marker_in_numeric_order() {
    let mut s = marked(vec![InlineObject::CommentEnd { id: 7 }]);
    for id in (0..16_384).rev() {
        s.doc.comments.entry(id).or_default();
    }
    let got = comment_list(&s);
    assert_eq!(got[0], (7, Some(Pos::body(0, 2))));
    assert!(got[1..].iter().cloned().eq((0..16_384).filter(|id| *id != 7).map(|id| (id, None))));
}

#[test]
fn list_keeps_duplicate_and_missing_ids_and_numeric_unanchored_order() {
    let mut s = marked(vec![InlineObject::CommentStart { id: 7 }, InlineObject::CommentStart { id: 999 }, InlineObject::CommentStart { id: 7 }]);
    s.doc.comments.insert(4, Comment::default());
    s.doc.comments.insert(2, Comment::default());
    let original = s.doc.clone();
    assert_eq!(comment_list(&s), vec![(7, Some(Pos::body(0, 2))), (999, Some(Pos::body(0, 5))), (7, Some(Pos::body(0, 8))), (2, None), (4, None)]);
    assert_eq!(s.doc, original);
    // Extra objects without text markers and markers without objects stay unreachable.
    s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.push(InlineObject::CommentStart { id: 2 });
    assert_eq!(comment_list(&s).last(), Some(&(4, None)));
    s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.truncate(1);
    assert_eq!(comment_list(&s), vec![(7, Some(Pos::body(0, 2))), (2, None), (4, None)]);
}

#[test]
fn caret_targeting_keeps_nested_duplicate_and_first_anchor_fallback() {
    let mut s = marked(vec![
        InlineObject::CommentEnd { id: 9 },
        InlineObject::CommentStart { id: 7 },
        InlineObject::CommentStart { id: 8 },
        InlineObject::CommentStart { id: 7 },
        InlineObject::CommentEnd { id: 7 },
    ]);
    for (off, expected) in [(1, None), (2, None), (5, Some(7)), (8, Some(8)), (11, Some(7)), (14, Some(8)), (17, Some(8))] {
        s.sel = Selection::caret(Pos::body(0, off));
        assert_eq!(comment_range_at_caret(&s), expected, "offset {off}");
    }
    s.sel = Selection::caret(Pos::body(0, 0));
    assert_eq!(comment_at_caret(&s), Some(9), "first end marker is the fallback even without a matching start");
}

#[test]
fn anchor_removal_keeps_unrelated_objects_text_and_unreachable_extras() {
    let mut s = marked(vec![
        InlineObject::BookmarkEnd { name: "keep".into() },
        InlineObject::CommentStart { id: 7 },
        InlineObject::CommentEnd { id: 8 },
        InlineObject::CommentEnd { id: 7 },
    ]);
    s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.push(InlineObject::CommentStart { id: 7 });
    remove_anchors(&mut s, &BTreeSet::from([7])).unwrap();
    let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.text, "é\u{fffc}\u{fffc} tail");
    assert_eq!(
        p.objects,
        vec![InlineObject::BookmarkEnd { name: "keep".into() }, InlineObject::CommentEnd { id: 8 }, InlineObject::CommentStart { id: 7 }]
    );
    assert!(s.doc.comments.contains_key(&7), "the scan helper only removes reachable anchors");
}
