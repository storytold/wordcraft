use super::*;

/// #11813: a maqaf joins two words, so a whole-word search leaves each half alone.
#[test]
fn whole_word_does_not_match_half_of_a_maqaf_joined_word() {
    let mut s = s();
    let original = "אב אב־גד גד־אב אב-אב";
    run(&mut s, "document.setText", json!({"text": original}));
    assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": "אב", "with": "X", "wholeWord": true}))["replaced"], 3);
    assert_eq!(text(&s), "X אב־גד גד־אב X-X");

    // The joined word as a whole is still found, and so is a match overlapping a rejected one.
    run(&mut s, "document.setText", json!({"text": original}));
    assert_eq!(run(&mut s, "edit.find", json!({"text": "אב־גד", "wholeWord": true}))["count"], 1);
    run(&mut s, "document.setText", json!({"text": "גד־אב אב אב"}));
    assert_eq!(run(&mut s, "edit.find", json!({"text": "אב אב", "wholeWord": true}))["count"], 1);

    // A regular expression whose first alternative is half of the joined word still finds the whole word.
    for query in ["אב|אב־גד", "אב־גד|אב"] {
        run(&mut s, "document.setText", json!({"text": "אב־גד אב"}));
        assert_eq!(run(&mut s, "edit.find", json!({"text": query, "regex": true, "wholeWord": true}))["count"], 2, "{query}");
    }
    run(&mut s, "document.setText", json!({"text": "אב־גד אב"}));
    assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": "(אב|אב־גד)", "with": "<$1>", "regex": true, "wholeWord": true}))["replaced"], 2);
    assert_eq!(text(&s), "<אב־גד> <אב>");

    // `$0` is the word as found, and the retry adds no group of its own to the query's.
    for (with, replaced) in [("<$0>", "<אב־גד> <אב>"), ("<$1>", "<> <>")] {
        run(&mut s, "document.setText", json!({"text": "אב־גד אב"}));
        run(&mut s, "edit.replaceAll", json!({"text": "אב|אב־גד", "with": with, "regex": true, "wholeWord": true}));
        assert_eq!(text(&s), replaced, "{with}");
    }
    // A query may give its groups any name.
    run(&mut s, "document.setText", json!({"text": "אב־גד"}));
    assert_eq!(run(&mut s, "edit.find", json!({"text": "(?P<maqaf_next__>אב)|אב־גד", "regex": true, "wholeWord": true}))["count"], 1);

    // Match prefix and suffix ask for the same word edges.
    run(&mut s, "document.setText", json!({"text": original}));
    assert_eq!(run(&mut s, "edit.find", json!({"text": "גד", "wholeWord": false, "matchPrefix": true}))["count"], 1);
    assert_eq!(run(&mut s, "edit.find", json!({"text": "גד", "matchPrefix": false, "matchSuffix": true}))["count"], 1);
}
