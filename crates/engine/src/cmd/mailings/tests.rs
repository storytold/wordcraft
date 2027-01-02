use super::*;

#[test]
fn inline_csv_signature_is_not_a_field_character() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"csv": "\u{feff}\r\nName,City\r\nAna,Bled"})).unwrap();
    s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Ana");
    s.run("mailings.recipients", &json!({"csv": "\u{feff}Ana,Bl\u{feff}ed", "headers": false})).unwrap();
    assert_eq!(s.merge.rows[0], ["Ana", "Bl\u{feff}ed"]);
}

#[test]
fn csv_parsing() {
    let r = parse_csv("Name,City\n\"Smith, Ann\",Paris\r\nBo,\"Oslo \"\"N\"\"\"\n\n", &RECIPIENT_LIMITS).unwrap();
    assert_eq!(r, vec![vec!["Name", "City"], vec!["Smith, Ann", "Paris"], vec!["Bo", "Oslo \"N\""]]);
    assert_eq!(parse_csv("a;b\n1;2", &RECIPIENT_LIMITS).unwrap()[1], vec!["1", "2"]);
}

/// The parser keeps its limits while it reads the list, so a hostile list is refused
/// instead of being built and then cut.
#[test]
fn csv_parsing_refuses_a_list_over_its_limits() {
    // A record wider than the limit.
    let e = parse_csv("a,b,c,d,e", &CsvLimits { fields: 4, cells: 100, text: 1_000 }).unwrap_err();
    assert!(e.to_string().contains("4 columns"), "{e}");
    // More cells than the list keeps.
    let e = parse_csv("a,b\nc,d\ne,f\ng,h\ni,j\nk,l", &CsvLimits { fields: 10, cells: 10, text: 1_000 }).unwrap_err();
    assert!(e.to_string().contains("10 cells"), "{e}");
    // More text than the list keeps.
    let e = parse_csv("abcdefghij", &CsvLimits { fields: 10, cells: 100, text: 8 }).unwrap_err();
    assert!(e.to_string().contains("of text"), "{e}");
    // A list inside the limits still parses.
    let limits = CsvLimits { fields: 4, cells: 10, text: 1_000 };
    assert_eq!(parse_csv("a,b\nc,d", &limits).unwrap(), vec![vec!["a", "b"], vec!["c", "d"]]);
}

/// A recipient list over its limits is refused, not built.
#[test]
fn a_recipient_list_over_its_limits_is_refused() {
    // A record wider than the list's fields.
    let wide = format!("{}\nvalue", "f,".repeat(MAX_FIELDS + 1));
    let e = parse_csv(&wide, &RECIPIENT_LIMITS).unwrap_err();
    assert!(e.to_string().contains(&format!("{MAX_FIELDS} columns")), "{e}");

    // A record of exactly the limit's width is kept.
    let exact = format!("{}\nvalue", "f,".repeat(MAX_FIELDS - 1));
    assert_eq!(parse_csv(&exact, &RECIPIENT_LIMITS).unwrap()[0].len(), MAX_FIELDS);

    // A wide header over many records: the list would cost more cells than it keeps, and
    // every record is padded to the header's width.
    let mut csv = format!("{}\n", (0..MAX_FIELDS).map(|i| format!("f{i}")).collect::<Vec<_>>().join(","));
    for _ in 0..=MAX_CELLS / MAX_FIELDS {
        csv.push_str("value\n");
    }
    let e = parse_csv(&csv, &RECIPIENT_LIMITS).unwrap_err();
    assert!(e.to_string().contains(&format!("{MAX_CELLS} cells")), "{e}");

    // The command refuses it too, with a message of its own.
    let mut s = Session::new(Document::new());
    let e = s.run("mailings.recipients", &json!({"csv": wide})).unwrap_err();
    assert!(e.to_string().contains("columns"), "{e}");
}

/// #4001: finishing a merge opens a new document, with a new undo history. It is not an
/// edit of the open document, even when the merged document holds the same content.
#[test]
fn finishing_a_merge_opens_a_new_document_with_a_new_history() {
    let mut s = Session::new(Document::from_text("Hello"));
    s.run("text.insert", &json!({"text": "!"})).unwrap();
    assert_eq!(s.undo_depth(), 1);
    s.run("caret.docStart", &json!({})).unwrap();
    // One recipient and no merge fields: the merged document holds the same content.
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Ada"}]})).unwrap();
    let id = s.document_id();
    s.run("mailings.finish", &json!({})).unwrap();
    assert_ne!(s.document_id(), id, "the document was replaced");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "!Hello");
    assert_eq!(s.undo_depth(), 0, "the new document starts with an empty undo history");
    // Undo cannot bring the old document's text back.
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "!Hello", "the old text does not come back");
}

/// #4004: finishing a merge to a file saves the merged copy there and leaves the open
/// document alone: it changes nothing, so it is not an edit.
#[test]
fn finishing_a_merge_to_a_file_is_not_an_edit() {
    let dir = std::env::temp_dir().join(format!("wordcraft-merge-to-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("merged.docx");
    let mut s = Session::new(Document::from_text("Hello"));
    s.run("text.insert", &json!({"text": "!"})).unwrap();
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Ada"}]})).unwrap();
    let (depth, dirty, text) = (s.undo_depth(), s.dirty, s.doc.plain_text(StoryRef::Body));
    s.run("mailings.finish", &json!({"path": out.to_string_lossy()})).unwrap();
    assert!(out.exists(), "the merged copy was written");
    assert_eq!(s.doc.plain_text(StoryRef::Body), text, "the open document is unchanged");
    assert_eq!(s.undo_depth(), depth, "no undo step");
    assert_eq!(s.dirty, dirty, "the unsaved-changes flag is unchanged");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A scratch directory made for one test: its name is new (process id, clock and a
/// counter), it is created exclusively so a leftover directory is never reused, and it is
/// removed when the guard drops, also when an assertion panics.
#[cfg(not(target_arch = "wasm32"))]
struct ScratchDir(std::path::PathBuf);

#[cfg(not(target_arch = "wasm32"))]
impl ScratchDir {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wordcraft-{label}-{}-{nanos}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn join(&self, file: &str) -> std::path::PathBuf {
        self.0.join(file)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// #11786: every way of writing a protected document to a .docx keeps its password.
/// `file.saveTemplate` is left out: PR #10120 fixes it separately.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn every_writer_keeps_the_password() {
    let dir = ScratchDir::new("password-writers");
    let mut s = Session::new(Document::from_text("Secret"));
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Ada"}]})).unwrap();
    s.run("file.encrypt", &json!({"password": "fixture-pw"})).unwrap();
    for (command, file, copy) in [
        ("file.save", "save.docx", false),
        ("file.saveAs", "save-as.docx", false),
        ("file.save", "copy.docx", true),
        ("mailings.finish", "merge.docx", false),
    ] {
        let path = dir.join(file);
        s.run(command, &json!({"path": path.to_string_lossy(), "copy": copy})).unwrap();
        assert!(wordcraft_docx::is_encrypted(&std::fs::read(&path).unwrap()), "{file} is in the clear");
        let (doc, _) = crate::io::open_path_with(&path, Some("fixture-pw")).unwrap();
        assert_eq!(doc.plain_text(StoryRef::Body), "Secret", "{file}");
    }
}

/// #11786: a merge of a protected document to a format that can't be encrypted is refused.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn finishing_a_protected_merge_to_an_unencryptable_format_is_refused() {
    let dir = ScratchDir::new("merge-refused");
    let mut s = Session::new(Document::from_text("Secret"));
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Ada"}]})).unwrap();
    s.run("file.encrypt", &json!({"password": "fixture-pw"})).unwrap();
    for file in ["merge.rtf", "merge.txt"] {
        let path = dir.join(file);
        let r = s.run("mailings.finish", &json!({"path": path.to_string_lossy()}));
        assert!(matches!(r, Err(CmdError::Params(_))), "{file}: {r:?}");
        assert!(!path.exists(), "{file} was written");
    }
    // Without a password, a text file is still a fine place for the merge.
    s.password = None;
    let path = dir.join("plain.txt");
    s.run("mailings.finish", &json!({"path": path.to_string_lossy()})).unwrap();
    assert!(path.exists());
}

#[test]
fn csv_delimiter_reads_complete_header_record() {
    for sep in [',', ';', '\t'] {
        for newline in ["\n", "\r\n", "\r"] {
            // All candidate separators and doubled quotes occur on both sides of the newline.
            // The real separators follow the closing quote, beyond the first physical line.
            let header = format!("Name,;\t \"given\"{newline}family,;\t \"last\"");
            let quoted = header.replace('"', "\"\"");
            let text = format!("\"{quoted}\"{sep}City{sep}{sep}\r\nAda{sep}Paris{sep}{sep}\nBo{sep}Oslo{sep}{sep}");
            assert_eq!(
                parse_csv(&text, &RECIPIENT_LIMITS).unwrap(),
                vec![vec![header.as_str(), "City", "", ""], vec!["Ada", "Paris", "", ""], vec!["Bo", "Oslo", "", ""]],
                "separator {sep:?}, embedded newline {newline:?}"
            );
            // A multiline field after an ordinary column must not end detection either.
            let text = format!("ID{sep}\"{quoted}\"{sep}City\n1{sep}Ada{sep}Paris\n2{sep}Bo{sep}Oslo");
            assert_eq!(
                parse_csv(&text, &RECIPIENT_LIMITS).unwrap(),
                vec![vec!["ID", header.as_str(), "City"], vec!["1", "Ada", "Paris"], vec!["2", "Bo", "Oslo"]]
            );
        }
    }
}

#[test]
fn csv_delimiter_reads_multiline_headers_after_blank_lines() {
    for sep in [',', ';', '\t'] {
        for newline in ["\n", "\r\n", "\r"] {
            let header = format!("Given{newline}Family");
            for prefix in ["\n\r\n", "\r", "\r\r"] {
                let text = format!("{prefix}\"{header}\"{sep}City\rAda{sep}Paris");
                assert_eq!(parse_csv(&text, &RECIPIENT_LIMITS).unwrap(), vec![vec![header.as_str(), "City"], vec!["Ada", "Paris"]]);
            }
        }
    }
}

#[test]
fn recipient_csv_blank_prefix_keeps_columns_without_dropping_literal_records() {
    let mut s = Session::new(Document::new());
    for sep in [',', ';', '\t'] {
        for newline in ["\n", "\r\n", "\r"] {
            let header = format!("First{newline}Name");
            let csv = format!(" \t{newline}\"{header}\"{sep}Email{newline}Ada{sep}ada@example.com");
            let result = s.run("mailings.recipients", &json!({"csv": csv})).unwrap();
            assert_eq!(result, json!({"fields": [header, "Email"], "records": 1}));
            assert_eq!(s.run("mailings.editRecipients", &json!({})).unwrap()["rows"], json!([["Ada", "ada@example.com"]]));
        }
    }
    s.run("mailings.recipients", &json!({"csv": " \nName,Email\nAda,ada@example.com", "headers": false})).unwrap();
    assert_eq!(s.run("mailings.editRecipients", &json!({})).unwrap()["rows"], json!([[" ", ""], ["Name", "Email"], ["Ada", "ada@example.com"]]));
    s.run("mailings.recipients", &json!({"csv": "\" \",Email\nAda,ada@example.com"})).unwrap();
    assert_eq!(s.run("mailings.editRecipients", &json!({})).unwrap()["rows"], json!([["Ada", "ada@example.com"]]));
    let rows = s.merge.rows.clone();
    assert!(s.run("mailings.recipients", &json!({"csv": " \t\r\n \r"})).is_err());
    assert_eq!(s.merge.rows, rows, "an empty headered list must not replace existing recipients");
    assert_eq!(
        parse_csv(" \nName,Email\nAda,ada@example.com", &RECIPIENT_LIMITS).unwrap()[0],
        vec![" "],
        "the shared CSV reader keeps literal whitespace rows"
    );
}

#[test]
fn csv_delimiter_keeps_record_boundaries_and_ties() {
    // Later records cannot choose the header's delimiter.
    assert_eq!(
        parse_csv("Name;City\rAda;Paris,,,,\rBo;Oslo", &RECIPIENT_LIMITS).unwrap(),
        vec![vec!["Name", "City"], vec!["Ada", "Paris,,,,"], vec!["Bo", "Oslo"]]
    );
    // Existing ties prefer tab, then semicolon, then comma.
    assert_eq!(parse_csv("A,B;C\n1,2;3", &RECIPIENT_LIMITS).unwrap(), vec![vec!["A,B", "C"], vec!["1,2", "3"]]);
    assert_eq!(parse_csv("A;B\tC\n1;2\t3", &RECIPIENT_LIMITS).unwrap(), vec![vec!["A;B", "C"], vec!["1;2", "3"]]);
    assert_eq!(parse_csv("Name\nAda,Paris;Oslo", &RECIPIENT_LIMITS).unwrap(), vec![vec!["Name"], vec!["Ada,Paris;Oslo"]]);
    assert!(parse_csv("", &RECIPIENT_LIMITS).unwrap().is_empty());
    assert_eq!(parse_csv("\nName\nAda", &RECIPIENT_LIMITS).unwrap(), vec![vec!["Name"], vec!["Ada"]]);
    // The reader remains permissive about an unterminated quoted cell.
    assert_eq!(parse_csv("Name,City\nAda,\"Paris\nOslo", &RECIPIENT_LIMITS).unwrap(), vec![vec!["Name", "City"], vec!["Ada", "Paris\nOslo"]]);
}

#[test]
fn csv_delimiter_ignores_quoted_text() {
    let r = parse_csv("\"Name, first, last\";City\nAnn;Paris\n", &RECIPIENT_LIMITS).unwrap();
    assert_eq!(r, vec![vec!["Name, first, last", "City"], vec!["Ann", "Paris"]]);
}

#[test]
fn csv_delimiter_skips_leading_blank_lines() {
    let want = vec![vec!["Name", "Email"], vec!["Ann", "ann@x.org"]];
    assert_eq!(parse_csv("\nName,Email\nAnn,ann@x.org\n", &RECIPIENT_LIMITS).unwrap(), want);
    assert_eq!(parse_csv("\r\n\r\nName;Email\r\nAnn;ann@x.org", &RECIPIENT_LIMITS).unwrap(), want);
}

/// Field types ignore case (ECMA-376 Part 1, 17.16.1), and `MERGEFIELDX` is another field.
#[test]
fn merge_field_types_ignore_case() {
    assert_eq!(mergefield_name(" mergefield City ").as_deref(), Some("City"));
    assert_eq!(mergefield_name(r#"MergeField "First Name""#).as_deref(), Some("First Name"));
    assert_eq!(mergefield_name(r#"MERGEFIELD"City""#).as_deref(), Some("City"));
    assert_eq!(mergefield_name("MERGEFIELDX City"), None);
    assert_eq!(placeholder("mergefield City").as_deref(), Some("«City»"));
    assert_eq!(placeholder(r#"if { mergefield City } = "x" "y" "z""#).as_deref(), Some(""));
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Alpha"}, {"Name": "Beta"}]})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    s.run("insert.field", &json!({"instr": "mergefield Name", "result": ""})).unwrap();
    s.run("insert.field", &json!({"instr": r#"if { mergefield Name } = "Beta" " (b)" """#, "result": ""})).unwrap();
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Alpha\nBeta (b)");
}

#[test]
fn check_errors_includes_conditions_but_not_quoted_field_names() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"csv": "First Name\nAna"})).unwrap();
    for (rule, field) in [("IF", "City"), ("SKIPIF", "Skip"), ("NEXTIF", "Batch"), ("IF", "City"), ("IF", "First_Name")] {
        s.run("mailings.rules", &json!({"rule": rule, "field": field, "value": "yes"})).unwrap();
    }
    s.run("insert.field", &json!({"instr": r#"IF { PAGE } = "1" "MERGEFIELD" "other""#})).unwrap();
    let report = s.run("mailings.checkErrors", &json!({})).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(report["unknownFields"], json!(["City", "Skip", "Batch"]));
}

/// A merge field's capitalization switch (`\* Upper`, `\* Lower`, `\* Caps`, `\* FirstCap`)
/// applies to the record's value in Preview Results and Finish & Merge.
#[test]
fn merge_fields_apply_their_capitalization_switch() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"City": "new york", "Name": "ADA lovelace"}]})).unwrap();
    s.run("insert.field", &json!({"instr": r"MERGEFIELD City \* Upper \* MERGEFORMAT", "result": ""})).unwrap();
    s.run("text.insert", &json!({"text": " "})).unwrap();
    s.run("insert.field", &json!({"instr": r#"MERGEFIELD "Name" \* Lower"#, "result": ""})).unwrap();
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "NEW YORK ada lovelace");
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "NEW YORK ada lovelace");
}

#[test]
fn preview_and_finish_apply_numeric_pictures_to_numeric_merge_fields() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"csv": "Cost,Precise,Label,Empty,O'Néil\n12.346,12.3467,Item-7,,Mixed\n"})).unwrap();
    for instr in [
        "MERGEFIELD Cost",
        r#"MERGEFIELD Cost \# "0.00""#,
        r"MERGEFIELD Precise \#.###",
        r#"MERGEFIELD Cost \# "0.00 'net'" \* Upper"#,
        r"MERGEFIELD Cost \#0.00\*Upper",
        r"MERGEFIELD Cost \*Upper\#0.00",
        r"MERGEFIELD Cost \* MERGEFORMAT\#0.00",
        r"MERGEFIELD Cost \# 0.00'net'\*Upper",
        r"MERGEFIELD Cost \#0.00'net'\*Upper\*Lower",
        r"MERGEFIELD Cost \#0.00'\*tag'\*Upper",
        r"MERGEFIELD Cost \#0.00\\*tag\*Upper",
        r#"MERGEFIELD Cost \#"0.00'\\*Upper'""#,
        r"MERGEFIELD Cost \#0.00net\\*Upper",
        r"MERGEFIELD Cost \#0.00net\\*Upper \* Lower",
        r"MERGEFIELD Cost \#0.00net\\\*Upper",
        r"MERGEFIELD Cost \#0.00'net\*Upper\*tag'",
        r"MERGEFIELD Cost \# 0.00'Net\*Upper\*Tag'\*Lower",
        r"MERGEFIELD Cost \* Lower \#0.00'Net\*Upper\*Tag'",
        r"MERGEFIELD Cost \#0.00'Net\*Lower\*Tag' \*Upper",
        r"MERGEFIELD Label \#0.00'net\*Upper\*tag'",
        r"MERGEFIELD O'Néil \* Upper \#0.00'Net\*Lower\*Tag'",
        r"MERGEFIELD Cost \# \* MERGEFORMAT",
        r#"MERGEFIELD Cost \* "literal \# 0.00""#,
        r#"MERGEFIELD Label \# "0.00""#,
        r#"MERGEFIELD Empty \# "0.00""#,
    ] {
        s.run("insert.field", &json!({"instr": instr, "result": "stale"})).unwrap();
        s.run("text.insert", &json!({"text": "|"})).unwrap();
    }
    let expected = concat!(
        r"12.346|12.35|12.347|12.35 NET|12.35|12.35|12.35|12.35NET|12.35net|12.35\*TAG|12.35\\*TAG|12.35\*Upper|",
        r"12.35net\\*Upper|12.35net\\*upper|12.35NET\\|",
        r"12.35net\*Upper\*tag|12.35net\*upper\*tag|12.35net\*upper\*tag|12.35NET\*LOWER\*TAG|Item-7|MIXED|",
        r"12.346|12.346|Item-7||",
    );
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), expected);
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), expected);
}

/// A picture reads an amount written with grouping or a currency sign; a `%` value stays as it is.
#[test]
fn numeric_pictures_read_formatted_amounts() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"Grouped": "1,234.5", "Currency": "$1234.5", "Percent": "12%"}]})).unwrap();
    for instr in [r#"MERGEFIELD Grouped \# "$#,##0.00""#, r#"MERGEFIELD Currency \# "0.00""#, r#"MERGEFIELD Percent \# "0.00""#] {
        s.run("insert.field", &json!({"instr": instr, "result": ""})).unwrap();
        s.run("text.insert", &json!({"text": "|"})).unwrap();
    }
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "$1,234.50|1234.50|12%|");
}

#[test]
fn merge_fields_match_spaces_and_underscores_in_recipient_headers() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"csv": "First Name,last_name\nAda,Lovelace"})).unwrap();
    s.run("insert.field", &json!({"instr": "MERGEFIELD first_name", "result": ""})).unwrap();
    s.run("text.insert", &json!({"text": " "})).unwrap();
    s.run("mailings.insertField", &json!({"field": "Last Name"})).unwrap();
    s.run("mailings.rules", &json!({"rule": "IF", "field": "first_name", "value": "Ada", "then": " (selected)", "else": ""})).unwrap();

    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Ada Lovelace (selected)");
    let check = s.run("mailings.checkErrors", &json!({})).unwrap();
    assert_eq!(check["unknownFields"], json!([]));
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Ada Lovelace (selected)");
}

#[test]
fn merge_fields_prefer_an_exact_header_even_if_its_cell_is_blank() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"csv": "First Name,first_name\nAlternate,Ada\nAlternate,\n"})).unwrap();
    s.run("mailings.insertField", &json!({"field": "First_Name"})).unwrap();

    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Ada");
    s.run("mailings.next", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "");
}

#[test]
fn merge_fields_reject_ambiguous_underscore_fallback_in_either_column_order() {
    for csv in ["Home Street_2,Home_Street 2\nOak Road,Elm Road", "Home_Street 2,Home Street_2\nElm Road,Oak Road"] {
        let mut s = Session::new(Document::new());
        s.run("mailings.recipients", &json!({"csv": csv})).unwrap();
        s.run("insert.field", &json!({"instr": "MERGEFIELD Home_Street_2", "result": ""})).unwrap();

        let check = s.run("mailings.checkErrors", &json!({})).unwrap();
        assert_eq!(check["ok"], false);
        assert_eq!(check["unknownFields"], json!(["Home_Street_2"]));
        s.run("mailings.preview", &json!({"value": true})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), "");
        s.run("mailings.finish", &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), "");
    }
}

/// A rule compares what the tested field's numeric picture shows, still as a number when the
/// picture adds a currency sign and grouping.
#[test]
fn rule_conditions_apply_the_tested_fields_numeric_picture() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"Cost": "12.346", "Total": "1234.5"}]})).unwrap();
    for instr in
        [r#"IF { MERGEFIELD Cost \# "0.00" } = "12.35" "rounded" "raw""#, r#"IF { MERGEFIELD Total \# "$#,##0.00" } > "999" " more" " less""#]
    {
        s.run("insert.field", &json!({"instr": instr, "result": ""})).unwrap();
    }
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "rounded more");
}

/// A numeric picture reads a recipient's amount in the document's language: in a German letter
/// `1,234` from a semicolon list is 1.234, not 1234, and `12,35` is a number. A rule compares
/// the same amount, and its typed value, the same way.
#[test]
fn numeric_pictures_read_recipient_amounts_in_the_document_language() {
    let mut s = Session::new(Document::new());
    std::sync::Arc::make_mut(&mut s.doc.styles).default_chr.lang = Some("de-DE".into());
    s.run("mailings.recipients", &json!({"csv": "Cost;Name\n1,234;Ana\n12,35;Bo\n1.234,50;Cy"})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    for instr in [r#"MERGEFIELD Cost \# "0.000""#, r#"IF { MERGEFIELD Cost \# "0.00" } > "100,5" "|big" "|small""#] {
        s.run("insert.field", &json!({"instr": instr, "result": ""})).unwrap();
    }
    let expected = ["1.234|small", "12.350|small", "1234.500|big"];
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    for (i, record) in expected.iter().enumerate() {
        assert_eq!(s.doc.plain_text(StoryRef::Body), *record, "record {}", i + 1);
        if i + 1 < expected.len() {
            s.run("mailings.next", &json!({})).unwrap();
        }
    }
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), expected.join("\n"));
}

/// A number a JSON list or a spreadsheet stores is the same amount in any document language:
/// 12.346 stays 12.346 in a German letter, while a spreadsheet's text cell `12,35` is read as
/// German. A rule without a picture compares the same values the same way.
#[test]
fn stored_recipient_numbers_keep_their_value_in_any_document_language() {
    let mut s = Session::new(Document::new());
    std::sync::Arc::make_mut(&mut s.doc.styles).default_chr.lang = Some("de-DE".into());
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    for instr in [r#"MERGEFIELD Cost \# "0.00""#, r#"IF { MERGEFIELD Cost } = "12,346" "|same" "|other""#] {
        s.run("insert.field", &json!({"instr": instr, "result": ""})).unwrap();
    }
    s.run("mailings.recipients", &json!({"rows": [{"Cost": 12.346}]})).unwrap();
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "12.35|same");
    let book = wordcraft_formats::sheet::ods_fixture(
        r#"<table:table table:name="List"><table:table-row><table:table-cell office:value-type="string"><text:p>Cost</text:p></table:table-cell></table:table-row>
        <table:table-row><table:table-cell office:value-type="float" office:value="12.346"><text:p>12,346</text:p></table:table-cell></table:table-row>
        <table:table-row><table:table-cell office:value-type="string"><text:p>12,346</text:p></table:table-cell></table:table-row></table:table>"#,
    )
    .unwrap();
    s.run("mailings.recipients", &json!({"path": "list.ods", "data": b64(&book)})).unwrap();
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "12.35|same\n12.35|same");
}

/// A percentage is not the bare number in front of its sign: a rule without a picture skips the
/// record that shows `25%` for `25%` alone, in a German letter as in an English one.
#[test]
fn a_rule_without_a_picture_tells_a_percentage_from_a_number() {
    for lang in ["en-US", "de-DE"] {
        let merged = |skipped: &str| {
            let mut s = Session::new(Document::new());
            std::sync::Arc::make_mut(&mut s.doc.styles).default_chr.lang = Some(lang.into());
            s.run("mailings.recipients", &json!({"rows": [{"Name": "Ana", "Rate": "25%"}, {"Name": "Bo", "Rate": "25"}]})).unwrap();
            s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
            s.run("insert.field", &json!({"instr": format!("SKIPIF {{ MERGEFIELD Rate }} = \"{skipped}\""), "result": ""})).unwrap();
            s.run("insert.field", &json!({"instr": "MERGEFIELD Name", "result": ""})).unwrap();
            s.run("mailings.finish", &json!({})).unwrap();
            s.doc.plain_text(StoryRef::Body)
        };
        assert_eq!(merged("25"), "Ana", "{lang}");
        assert_eq!(merged("25%"), "Bo", "{lang}");
    }
}

/// Edit Recipient List keeps the numbers the list stores in the cells it leaves as they were,
/// even when records are renamed, moved or removed, while a typed amount is read in the
/// document's language.
#[test]
fn edited_recipient_lists_keep_their_stored_numbers() {
    let mut s = Session::new(Document::new());
    std::sync::Arc::make_mut(&mut s.doc.styles).default_chr.lang = Some("de-DE".into());
    s.run("mailings.recipients", &json!({"rows": [{"Cost": 12.346, "Name": "Ana"}, {"Cost": 7.5, "Name": "Bo"}, {"Cost": 3, "Name": "Cy"}]}))
        .unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    s.run("insert.field", &json!({"instr": r#"MERGEFIELD Cost \# "0.00""#, "result": ""})).unwrap();
    let list = s.run("mailings.editRecipients", &json!({})).unwrap();
    let rows = list["rows"].as_array().unwrap();
    // Bo moves first, Ana is renamed, Cy goes, and a typed German amount is added.
    let edited = json!([rows[1], [rows[0][0], "Anna"], ["1,5", "Dee"]]);
    s.run("mailings.editRecipients", &json!({"fields": list["headers"], "rows": edited, "rowsFrom": [1, 0, null]})).unwrap();
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "7.50\n12.35\n1.50");
}

/// A German directory of `rows` merging `MERGEFIELD field \# "0.00"`, and the list as Edit
/// Recipient List gives it.
fn german_amounts(rows: Value, field: &str) -> (Session, Value) {
    let mut s = Session::new(Document::new());
    std::sync::Arc::make_mut(&mut s.doc.styles).default_chr.lang = Some("de-DE".into());
    s.run("mailings.recipients", &json!({"rows": rows})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    s.run("insert.field", &json!({"instr": format!(r#"MERGEFIELD {field} \# "0.00""#), "result": ""})).unwrap();
    let list = s.run("mailings.editRecipients", &json!({})).unwrap();
    (s, list)
}

/// The merged directory's text.
fn merged(s: &mut Session) -> String {
    s.run("mailings.finish", &json!({})).unwrap();
    s.doc.plain_text(StoryRef::Body)
}

/// A field renamed in Edit Recipient List keeps the numbers its cells store.
#[test]
fn a_renamed_recipient_field_keeps_its_stored_numbers() {
    let (mut s, list) = german_amounts(json!([{"Cost": 12.346}]), "Price");
    s.run("mailings.editRecipients", &json!({"fields": ["Price"], "rows": list["rows"], "rowsFrom": [0], "fieldsFrom": [0]})).unwrap();
    assert_eq!(merged(&mut s), "12.35");
}

/// Two records that read the same stay apart: the one left after the other goes keeps its own
/// text, not the removed one's stored number.
#[test]
fn a_kept_recipient_is_itself_not_a_removed_one_that_reads_the_same() {
    let (mut s, list) = german_amounts(json!([{"Cost": 12.346}, {"Cost": "12.346"}]), "Cost");
    assert_eq!(list["rows"][0], list["rows"][1], "both records read the same");
    s.run("mailings.editRecipients", &json!({"fields": list["headers"], "rows": [list["rows"][1]], "rowsFrom": [1]})).unwrap();
    assert_eq!(merged(&mut s), "12346.00");
}

/// A record whose other field is edited keeps its stored amount though another record has the
/// same amount as text.
#[test]
fn an_edited_recipient_keeps_its_stored_amount_beside_the_same_text() {
    let (mut s, list) = german_amounts(json!([{"Cost": 12.346, "Name": "Ana"}, {"Cost": "12.346", "Name": "Bo"}]), "Cost");
    let name = list["headers"].as_array().unwrap().iter().position(|h| h == "Name").unwrap();
    let mut rows = list["rows"].clone();
    rows[0][name] = json!("Anna");
    s.run("mailings.editRecipients", &json!({"fields": list["headers"], "rows": rows, "rowsFrom": [0, 1]})).unwrap();
    assert_eq!(merged(&mut s), "12.35\n12346.00");
}

/// An amount typed into a record is text in the document's language, even when another record
/// stores a number that reads the same.
#[test]
fn a_typed_recipient_amount_is_text_though_another_record_stores_it() {
    let (mut s, list) = german_amounts(json!([{"Cost": 12.346, "Name": "Ana"}, {"Cost": 7.5, "Name": "Bo"}]), "Cost");
    let cost = list["headers"].as_array().unwrap().iter().position(|h| h == "Cost").unwrap();
    let mut rows = list["rows"].clone();
    rows[1][cost] = json!("12.346");
    s.run("mailings.editRecipients", &json!({"fields": list["headers"], "rows": rows, "rowsFrom": [0, 1]})).unwrap();
    assert_eq!(merged(&mut s), "12.35\n12346.00");
}

/// #11453 review: record indexes read from one list never reach another. An edit that names the
/// revision it read is refused once the list was replaced, and the new list stays as it was.
#[test]
fn a_recipient_edit_read_from_a_replaced_list_is_refused() {
    let (mut s, list) = german_amounts(json!([{"Cost": "12.346"}]), "Cost");
    s.run("mailings.recipients", &json!({"rows": [{"Cost": 12.346}]})).unwrap();
    let now = s.run("mailings.editRecipients", &json!({})).unwrap();
    assert_ne!(now["revision"], list["revision"], "a new list is a new revision");
    let stale = json!({"fields": list["headers"], "rows": list["rows"], "rowsFrom": [0], "revision": list["revision"]});
    assert!(s.run("mailings.editRecipients", &stale).is_err(), "the edit read another list");
    // The same edit of the list it read applies, and the record keeps its stored number.
    let fresh = json!({"fields": now["headers"], "rows": now["rows"], "rowsFrom": [0], "revision": now["revision"]});
    s.run("mailings.editRecipients", &fresh).unwrap();
    assert_eq!(merged(&mut s), "12.35");
}

/// #11453: a rule without a picture reads the recipient's amount and its typed value in the
/// document's language, so `12,35` equals `12,350` in a German letter.
#[test]
fn unpictured_rules_compare_amounts_in_the_document_language() {
    let mut s = Session::new(Document::new());
    std::sync::Arc::make_mut(&mut s.doc.styles).default_chr.lang = Some("de-DE".into());
    s.run("mailings.recipients", &json!({"csv": "Cost;Name\n12,35;Ana\n12,4;Bo"})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    s.run("insert.field", &json!({"instr": r#"IF { MERGEFIELD Cost } = "12,350" "same" "other""#, "result": ""})).unwrap();
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "same\nother");
}

#[test]
fn merge_rules_read_unquoted_numbers() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"csv": "Age\n17\n18\n21"})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    s.run("insert.field", &json!({"instr": r#"IF { MERGEFIELD Age } >=18 "Adult" "Minor""#})).unwrap();
    s.run("mailings.first", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Minor");
    s.run("mailings.next", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Adult");
    s.run("insert.field", &json!({"instr": "SKIPIF { MERGEFIELD Age } = 21"})).unwrap();
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Minor\nAdult");
}

/// An IF, NEXTIF or SKIPIF compares the tested merge field after its capitalization switch.
#[test]
fn rule_conditions_apply_the_tested_fields_capitalization_switch() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"City": "new york"}, {"City": "paris"}]})).unwrap();
    s.run("insert.field", &json!({"instr": r#"IF { MERGEFIELD City \* Upper } = "NEW YORK" "match" "other""#, "result": ""})).unwrap();
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "match");
    s.run("mailings.next", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "other");
}

/// An IF is a merge rule only when the field it tests is a MERGEFIELD: the word in a quoted
/// value doesn't make `IF { PAGE } = "mergefield" …` one.
#[test]
fn an_if_on_another_field_is_not_a_merge_rule() {
    let other = r#"IF { PAGE } = "mergefield" "yes" "no""#;
    assert_eq!(placeholder(other), None);
    assert_eq!(placeholder(r#"IF { PAGE } = { MERGEFIELD City } "yes" "no""#), None);
    assert_eq!(placeholder(r#"IF { MERGEFIELD City } = "mergefield" "yes" "no""#).as_deref(), Some(""));
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Alpha"}]})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    s.run("insert.field", &json!({"instr": "mergefield Name", "result": ""})).unwrap();
    s.run("insert.field", &json!({"instr": other, "result": " kept"})).unwrap();
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Alpha kept");
}

#[test]
fn merge_end_to_end() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"csv": "First Name,Last Name,City\nAda,Lovelace,London\nAlan,Turing,Wilmslow"})).unwrap();
    s.run("mailings.greetingLine", &json!({})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "See you in "})).unwrap();
    s.run("mailings.insertField", &json!({"field": "City"})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).contains("«City»"));
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).contains("Dear Ada Lovelace,"));
    s.run("mailings.next", &json!({})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).contains("Wilmslow"));
    let chk = s.run("mailings.checkErrors", &json!({})).unwrap();
    assert_eq!(chk["ok"], true);
    let r = s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(r["records"], 2);
    let t = s.doc.plain_text(StoryRef::Body);
    assert!(t.contains("See you in London") && t.contains("Dear Alan Turing,"), "{t}");
    assert_eq!(s.layout().pages.len(), 2);
}

/// A typed list (#240) keeps its column order, and rows may be arrays in that order.
#[test]
fn recipients_from_a_workbook_ask_for_the_sheet_when_there_are_several() {
    let cell = |t: &str| format!(r#"<table:table-cell office:value-type="string"><text:p>{t}</text:p></table:table-cell>"#);
    let row = |cells: &[&str]| format!("<table:table-row>{}</table:table-row>", cells.iter().map(|c| cell(c)).collect::<String>());
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="Notes">{}</table:table><table:table table:name="Guests">{}{}{}</table:table></office:spreadsheet></office:body></office:document-content>"#,
        row(&["n"]),
        row(&["Name", "", "Name"]),
        row(&["Ada", "London", "A"]),
        row(&["Alan", "Wilmslow", "B"]),
    );
    let mut z = craft_zip::Writer::new();
    z.add("mimetype", b"application/vnd.oasis.opendocument.spreadsheet", craft_zip::Compression::Stored).unwrap();
    z.add("content.xml", content.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    let data = super::super::insert::base64_encode(&z.finish().unwrap());
    let mut s = Session::new(Document::new());
    // Two sheets and none chosen: the names come back and nothing loads.
    let r = s.run("mailings.recipients", &json!({"data": data})).unwrap();
    assert_eq!(r, json!({"sheets": ["Notes", "Guests"], "chooseSheet": true}));
    assert!(s.merge.headers.is_empty());
    let r = s.run("mailings.recipients", &json!({"data": data, "sheet": "guests"})).unwrap();
    assert_eq!(r, json!({"fields": ["Name", "Column 2", "Name 2"], "records": 2, "sheet": "Guests"}));
    assert_eq!(s.merge.rows[1], ["Alan", "Wilmslow", "B"]);
    // Without a header row every row is a record.
    let r = s.run("mailings.recipients", &json!({"data": data, "sheet": 2, "headers": false})).unwrap();
    assert_eq!(r["fields"], json!(["Column 1", "Column 2", "Column 3"]));
    assert_eq!(r["records"], 3);
    assert!(s.run("mailings.recipients", &json!({"data": data, "sheet": 3})).is_err());
    assert!(matches!(
        s.run("mailings.recipients", &json!({"data": data, "sheet": 0})),
        Err(CmdError::Params(message)) if message == "`sheet` must be a sheet name or positive integer (1 = the first sheet)"
    ));
    assert!(s.run("mailings.recipients", &json!({"data": "%%%"})).is_err());
}

#[test]
fn empty_recipient_list_ends_preview() {
    let mut s = Session::new(Document::new());
    s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
    s.run("mailings.recipients", &json!({"csv": "Name\nAna"})).unwrap();
    s.run("mailings.first", &json!({})).unwrap();
    s.run("mailings.recipients", &json!({"csv": "Name\nBea"})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Bea");
    s.run("mailings.recipients", &json!({"csv": "Name\n"})).unwrap();
    assert!(!s.merge.preview);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "«Name»");
    s.run("mailings.recipients", &json!({"csv": "Name\nCy"})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "«Name»");
}

#[test]
fn recipients_from_fields_and_array_rows() {
    let mut s = Session::new(Document::new());
    let r = s
        .run("mailings.recipients", &json!({"fields": ["Last Name", " City ", "Age"], "rows": [["Lovelace", "London", 36], ["Turing"], 7]}))
        .unwrap();
    assert_eq!(r, json!({"fields": ["Last Name", "City", "Age"], "records": 2}));
    assert_eq!(s.merge.rows, vec![vec!["Lovelace".to_string(), "London".into(), "36".into()], vec!["Turing".into(), String::new(), String::new()]]);
    // Objects follow `fields` too; missing and null cells are blank.
    s.run("mailings.editRecipients", &json!({"fields": ["Name", "City"], "rows": [{"City": "Paris", "Name": null}]})).unwrap();
    assert_eq!(s.merge.headers, vec!["Name", "City"]);
    assert_eq!(s.merge.rows, vec![vec![String::new(), "Paris".to_string()]]);
    // Array rows need the field names.
    let err = s.run("mailings.recipients", &json!({"rows": [["Ada"]]})).unwrap_err();
    assert!(matches!(err, CmdError::Params(_)), "{err}");
    assert!(s.ui_requests.is_empty(), "programmatic calls never open dialogs");
}

/// Start Mail Merge takes only the kinds it knows; Edit Recipient List needs a list.
#[test]
fn merge_kinds_and_edit_list_needs_recipients() {
    let mut s = Session::new(Document::new());
    for k in MERGE_KINDS {
        assert_eq!(s.run("mailings.start", &json!({"kind": k})).unwrap(), json!({"kind": k}));
    }
    assert_eq!(s.run("mailings.start", &json!({"kind": " Directory "})).unwrap(), json!({"kind": "directory"}));
    assert!(matches!(s.run("mailings.start", &json!({"kind": "fax"})), Err(CmdError::Params(_))));
    assert_eq!(s.merge.kind, "directory", "a rejected kind leaves the current one");
    assert!(matches!(s.run("mailings.editRecipients", &json!({})), Err(CmdError::Disabled(_))));
    s.run("mailings.recipients", &json!({"csv": "Name\nAda"})).unwrap();
    let revision = s.merge.revision;
    assert_eq!(
        s.run("mailings.editRecipients", &json!({})).unwrap(),
        json!({"headers": ["Name"], "rows": [["Ada"]], "records": 1, "rules": [], "sort": [], "revision": revision})
    );
}

fn merged_text(rule: Option<Value>, rows: Value) -> String {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({ "rows": rows })).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    if let Some(r) = rule {
        s.run("mailings.rules", &r).unwrap();
    }
    s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
    s.run("mailings.finish", &json!({})).unwrap();
    s.doc.plain_text(StoryRef::Body)
}

#[test]
fn unknown_merge_rules_leave_the_selection_intact() {
    let mut s = Session::new(Document::from_text("Keep this"));
    s.run("select.text", &json!({"text": "this"})).unwrap();
    let selection = s.sel.clone();
    for rule in [json!("NXT"), json!(""), json!(5), Value::Null] {
        assert!(matches!(s.run("mailings.rules", &json!({"rule": rule})), Err(CmdError::Params(_))));
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Keep this");
        assert_eq!(s.sel, selection);
    }
    s.run("mailings.rules", &json!({})).unwrap();
    s.run("mailings.rules", &json!({"rule": "next"})).unwrap();
    assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().objects.len(), 2);
}

/// #427: SKIPIF leaves out the recipients that match its condition.
#[test]
fn skipif_drops_matching_records() {
    let rows = json!([{"Name": "Alpha", "Skip": "yes"}, {"Name": "Beta", "Skip": "no"}]);
    let skip = |v: &str| Some(json!({"rule": "SKIPIF", "field": "Skip", "value": v}));
    assert_eq!(merged_text(skip("yes"), rows.clone()), "Beta");
    assert_eq!(merged_text(skip("no"), rows.clone()), "Alpha");
    assert_eq!(merged_text(skip("absent"), rows.clone()), "Alpha\nBeta");
    assert_eq!(merged_text(None, rows), "Alpha\nBeta");
    let all = json!([{"Name": "Alpha", "Skip": "yes"}, {"Name": "Beta", "Skip": "yes"}]);
    assert_eq!(merged_text(skip("yes"), all), "");
}

/// #10877: a SKIPIF or NEXTIF with no merge field (its nested field flattened to the cached
/// result, `SKIPIF 21 = 21`) never fires; the intact rule still skips only the matching record.
#[test]
fn skipif_and_nextif_without_a_merge_field_do_not_fire() {
    let merge = |instr: &str| {
        let mut s = Session::new(Document::new());
        s.run("mailings.recipients", &json!({"rows": [{"Name": "Alpha", "Age": "21"}, {"Name": "Beta", "Age": "30"}]})).unwrap();
        s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
        s.run("insert.field", &json!({"instr": instr})).unwrap();
        s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
        s.run("mailings.finish", &json!({})).unwrap();
        s.doc.plain_text(StoryRef::Body)
    };
    assert_eq!(merge("SKIPIF 21 = 21"), "Alpha\nBeta");
    assert_eq!(merge("NEXTIF 21 = 21"), "Alpha\nBeta");
    assert_eq!(merge("SKIPIF { MERGEFIELD Age } = 21"), "Beta");
}

/// #428: NEXT moves the following merge fields to the next recipient, and the next merged
/// copy starts after it.
#[test]
fn next_record_advances_following_fields() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Alpha"}, {"Name": "Beta"}, {"Name": "Gamma"}]})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
    s.run("text.insert", &json!({"text": " / "})).unwrap();
    s.run("mailings.rules", &json!({"rule": "NEXT"})).unwrap();
    s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Alpha / Beta");
    s.run("mailings.finish", &json!({})).unwrap();
    // Gamma has no record after it: NEXT past the end leaves the field blank, never panics.
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Alpha / Beta\nGamma / ");
}

/// #3028: First, Last and Go to Record move the preview; Finish & Merge and Print Documents
/// take all records, the current one, or a range by record number.
#[test]
fn record_navigation_and_merge_ranges() {
    let names = ["Alpha", "Beta", "Gamma", "Delta"];
    let fresh = || {
        let mut s = Session::new(Document::new());
        s.run("mailings.recipients", &json!({"rows": names.map(|n| json!({"Name": n}))})).unwrap();
        s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
        s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
        s
    };
    let mut s = fresh();
    let body = |s: &Session| s.doc.plain_text(StoryRef::Body);
    assert_eq!(s.run("mailings.last", &json!({})).unwrap(), json!({"record": 4, "of": 4}));
    assert_eq!(body(&s), "Delta");
    assert_eq!(s.run("mailings.first", &json!({})).unwrap()["record"], 1);
    assert_eq!(body(&s), "Alpha");
    assert_eq!(s.run("mailings.goToRecord", &json!({"record": 3})).unwrap()["record"], 3);
    assert_eq!(body(&s), "Gamma");
    assert_eq!(s.run("mailings.goToRecord", &json!({"record": " 2 "})).unwrap()["record"], 2);
    // Past either end: the last or first record, as the step buttons do.
    assert_eq!(s.run("mailings.goToRecord", &json!({"record": 1141})).unwrap()["record"], 4);
    assert_eq!(s.run("mailings.goToRecord", &json!({"record": -5})).unwrap()["record"], 1);
    for bad in [json!({}), json!({"record": "two"}), json!({"record": 2.5})] {
        assert!(matches!(s.run("mailings.goToRecord", &bad), Err(CmdError::Params(_))), "{bad}");
    }

    s.run("mailings.goToRecord", &json!({"record": 3})).unwrap();
    assert_eq!(s.run("mailings.finish", &json!({"records": "current"})).unwrap()["records"], 1);
    assert_eq!(body(&s), "Gamma");
    let mut s = fresh();
    assert_eq!(s.run("mailings.finish", &json!({"from": 2, "to": 3})).unwrap()["records"], 2);
    assert_eq!(body(&s), "Beta\nGamma");
    let mut s = fresh();
    assert_eq!(s.run("mailings.finish", &json!({"records": "all", "from": 3, "to": 99})).unwrap()["records"], 2);
    assert_eq!(body(&s), "Gamma\nDelta");
    // An empty range is refused and the document is kept, not replaced by an empty one.
    let mut s = fresh();
    let before = body(&s);
    for bad in [json!({"from": 3, "to": 2}), json!({"from": 5}), json!({"records": "some"})] {
        assert!(s.run("mailings.finish", &bad).is_err(), "{bad}");
        assert_eq!(body(&s), before, "{bad}");
    }
    let e = s.run("mailings.finish", &json!({"from": 5})).unwrap_err().to_string();
    assert_eq!(e, "no records from 5 to 4 (the list has 4)", "a plain message for the dialog");

    // Print Documents merges the same way, then asks the interface for Print.
    let mut s = fresh();
    s.ui_requests.clear();
    assert_eq!(s.run("mailings.printDocuments", &json!({"from": 4, "path": "ignored.docx"})).unwrap()["records"], 1);
    assert_eq!(body(&s), "Delta");
    assert!(s.ui_requests.contains(&json!({"open": "print"})));
    let mut s = fresh();
    s.ui_requests.clear();
    assert!(s.run("mailings.printDocuments", &json!({"from": 9})).is_err());
    assert!(s.ui_requests.is_empty(), "nothing to print, no Print dialog");
}

#[test]
fn malformed_merge_bounds_do_not_expand_the_job() {
    let mut s = people();
    let id = s.document_id();
    for command in ["mailings.finish", "mailings.printDocuments"] {
        for bad in [
            json!({"from": "2"}),
            json!({"from": 0}),
            json!({"to": -1}),
            json!({"to": 1.5}),
            json!({"records": false}),
            json!({"from": 4_294_967_297_u64}),
        ] {
            assert!(s.run(command, &bad).is_err(), "{command} accepted {bad}");
            assert_eq!(s.document_id(), id);
            assert!(s.ui_requests.is_empty());
        }
    }
}

#[test]
fn null_merge_parameters_count_as_not_given() {
    let names = ["Alpha", "Beta", "Gamma", "Delta"];
    let fresh = || {
        let mut s = Session::new(Document::new());
        s.run("mailings.recipients", &json!({"rows": names.map(|n| json!({"Name": n}))})).unwrap();
        s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
        s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
        s
    };
    for command in ["mailings.finish", "mailings.printDocuments"] {
        let mut s = fresh();
        let all = s.run(command, &json!({"records": "all", "from": null, "to": null})).unwrap();
        assert_eq!(all["records"], 4, "{command}");
        let mut s = fresh();
        let range = s.run(command, &json!({"records": null, "from": 2, "to": 3})).unwrap();
        assert_eq!(range["records"], 2, "{command}");
    }
}

/// #429: an IF rule shows its true / false text in Preview Results, as Finish & Merge does.
#[test]
fn if_rule_previews_its_result() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Alpha", "Flag": "yes"}, {"Name": "Beta", "Flag": "no"}]})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    s.run("mailings.rules", &json!({"rule": "IF", "field": "Flag", "value": "yes", "then": "Selected", "else": "Other"})).unwrap();
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Selected");
    s.run("mailings.next", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Other");
    s.run("mailings.previous", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Selected");
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Selected\nOther");
}

/// #3681: quotes and backslashes in a rule's texts and field name stay in them.
#[test]
fn rule_texts_keep_their_quotes() {
    let mut s = Session::new(Document::new());
    let rows = json!([{"Say \"hi\"": "a\\b", "Name": "O\"Neil"}, {"Say \"hi\"": "no", "Name": "Plain"}]);
    s.run("mailings.recipients", &json!({"rows": rows})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    let rule = json!({"rule": "IF", "field": "Say \"hi\"", "value": "a\\b", "then": "Dear \"friend\"", "else": "C:\\dir\\"});
    s.run("mailings.rules", &rule).unwrap();
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Dear \"friend\"");
    s.run("mailings.next", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "C:\\dir\\");
    // SKIPIF compares with the value as typed.
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": rows})).unwrap();
    s.run("mailings.start", &json!({"kind": "directory"})).unwrap();
    s.run("mailings.rules", &json!({"rule": "SKIPIF", "field": "Name", "value": "O\"Neil"})).unwrap();
    s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Plain");
}

/// #430: merge fields in headers and footers are previewed and merged; each letter gets its
/// own header.
#[test]
fn header_and_footer_fields_merge() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Alpha"}, {"Name": "Beta"}]})).unwrap();
    let hdr = s.run("insert.header", &json!({"text": "Recipient: "})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Body: "})).unwrap();
    s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
    let header = |s: &Session, id: u32| s.doc.plain_text(StoryRef::Part(id));
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert_eq!(header(&s, hdr), "Recipient: Alpha");
    s.run("mailings.preview", &json!({"value": false})).unwrap();
    assert_eq!(header(&s, hdr), "Recipient: «Name»");
    s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Body: Alpha\nBody: Beta");
    let secs = s.doc.sections();
    assert_eq!(secs.len(), 2, "one section per letter");
    let texts: Vec<String> = secs.iter().map(|(_, sp)| header(&s, sp.headers.default.unwrap())).collect();
    assert_eq!(texts, ["Recipient: Alpha", "Recipient: Beta"]);
    assert!(!s.doc.parts.contains_key(&hdr), "the template header is replaced by the letters' copies");
}

#[test]
fn label_and_envelope_text_is_capped() {
    let mut s = Session::new(Document::new());
    let long = "x".repeat(2001);
    assert!(matches!(s.run("mailings.labels", &json!({"text": long})), Err(CmdError::Params(_))));
    assert!(matches!(s.run("mailings.envelopes", &json!({"delivery": long})), Err(CmdError::Params(_))));
    assert!(matches!(s.run("mailings.envelopes", &json!({"return": long})), Err(CmdError::Params(_))));
    s.run("mailings.labels", &json!({"text": "x".repeat(2000), "rows": 40, "cols": 10})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).chars().count() <= 400 * 2000 + 400 * 20);
}

#[test]
fn envelopes_and_labels() {
    let mut s = Session::new(Document::new());
    s.run("mailings.envelopes", &json!({"delivery": "Jo Doe\n1 Main St"})).unwrap();
    assert!(s.doc.last_section.page_w > s.doc.last_section.page_h);
    s.run("mailings.labels", &json!({"text": "Hello"})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).matches("Hello").count() == 30);
}

/// #407: Envelopes adds an envelope section of the chosen size before the letter; Labels
/// lays out a sheet of the chosen product, or a single label at a row and column.
#[test]
fn envelope_sizes_add_to_document_and_label_products() {
    let mut s = Session::new(Document::from_text("Dear Jo,"));
    let r = s.run("mailings.envelopes", &json!({"delivery": "Jo Doe\n1 Main St", "return": "Me", "size": "C5", "add": true})).unwrap();
    assert_eq!((r["width"].as_f64().map(|w| w.round()), r["height"].as_f64().map(|h| h.round())), (Some(649.0), Some(459.0)));
    let secs = s.doc.sections();
    assert_eq!(secs.len(), 2, "an envelope section of its own");
    assert!(secs[0].1.landscape && (secs[0].1.page_w - 649.1).abs() < 0.1);
    let text = s.doc.plain_text(StoryRef::Body);
    assert!(text.starts_with("Me") && text.contains("1 Main St") && text.trim_end().ends_with("Dear Jo,"), "{text}");
    assert!(s.run("mailings.envelopes", &json!({"size": "Envelope X"})).is_err());

    let r = s.run("mailings.labels", &json!({"text": "Ada", "product": "a4-2x7"})).unwrap();
    assert_eq!(r["labels"], 14);
    assert!((s.doc.last_section.page_w - 595.3).abs() < 0.1, "A4 sheet");
    let Some(Block::Table(t)) = s.doc.body.first().map(|b| &**b) else { panic!("no table") };
    assert_eq!((t.rows.len(), t.grid.len()), (7, 3), "two label columns and the gap between");
    assert_eq!(s.doc.plain_text(StoryRef::Body).matches("Ada").count(), 14);
    let r = s.run("mailings.labels", &json!({"text": "Bo", "product": "letter-3x10", "single": {"row": 2, "col": 3}})).unwrap();
    assert_eq!(r["filled"], 1);
    let Some(Block::Table(t)) = s.doc.body.first().map(|b| &**b) else { panic!("no table") };
    // Row 2, column 3 (grid column 5: label, gap, label, gap, label).
    let cell = t.rows.get(1).and_then(|r| r.cells.get(4)).and_then(|c| c.blocks.first());
    assert!(matches!(cell.map(|b| &**b), Some(Block::Para(p)) if p.text == "Bo"));
    assert!(s.run("mailings.labels", &json!({"product": "nope"})).is_err());
}

/// #4880: every selected recipient gets a label, including those beyond the first sheet.
#[test]
fn recipient_labels_continue_on_product_sheets() {
    for product in LABEL_PRODUCTS {
        let per_sheet = product.rows * product.cols;
        for count in [1, per_sheet, per_sheet + 1, per_sheet * 2, per_sheet * 2 + 5] {
            let mut s = Session::new(Document::from_text("Original letter"));
            let rows: Vec<Value> = (0..count).map(|i| json!({"FirstName": format!("Recipient{i:03}"), "Address": "Original Street"})).collect();
            s.run("mailings.recipients", &json!({"rows": rows})).unwrap();
            let r = s.run("mailings.labels", &json!({"product": product.id, "fromRecipients": true})).unwrap();
            let sheets = count.div_ceil(per_sheet);
            assert_eq!(r["filled"], count, "{}: {count} recipients", product.id);
            assert_eq!(r["labels"], sheets * per_sheet);
            assert_eq!(s.doc.sections().len(), sheets);
            let tables: Vec<_> = s
                .doc
                .body
                .iter()
                .filter_map(|b| match &**b {
                    Block::Table(t) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(tables.len(), sheets);
            let label_text: Vec<_> = tables
                .iter()
                .flat_map(|t| t.rows.iter())
                .flat_map(|r| &r.cells)
                .flat_map(|c| &c.blocks)
                .filter_map(|b| match &**b {
                    Block::Para(p) if !p.text.is_empty() => Some(p.text.clone()),
                    _ => None,
                })
                .collect();
            let expected: Vec<_> = (0..count).flat_map(|i| [format!("Recipient{i:03}"), "Original Street".to_string()]).collect();
            assert_eq!(label_text, expected);
            assert!(tables.windows(2).all(|t| t[0].grid == t[1].grid && t[0].props == t[1].props));
        }
    }
}

#[test]
fn recipient_label_sheets_keep_the_source_and_selected_order() {
    let mut s = Session::new(Document::from_text("Original letter"));
    s.run("text.insert", &json!({"text": "Draft "})).unwrap();
    let original = s.doc.clone();
    let id = s.document_id();
    let rows: Vec<Value> = (0..65).map(|i| json!({"FirstName": format!("Recipient{i:03}")})).collect();
    s.run("mailings.recipients", &json!({"rows": rows})).unwrap();
    s.run(
        "mailings.filterRecipients",
        &json!({"rules": [{"field": "FirstName", "op": "notEqual", "value": "Recipient003"}],
        "sort": [{"field": "FirstName", "descending": true}]}),
    )
    .unwrap();
    let selected = s.run("mailings.editRecipients", &json!({})).unwrap();
    let r = s.run("mailings.labels", &json!({"fromRecipients": true})).unwrap();
    assert_eq!(r["filled"], 64);
    assert_eq!(r["labels"], 90);
    assert_eq!(s.undo_depth(), 0, "labels are a new document");
    let text = s.doc.plain_text(StoryRef::Body);
    let names: Vec<_> = text.split_whitespace().filter(|l| l.starts_with("Recipient")).collect();
    assert_eq!(names, (0..65).rev().filter(|i| *i != 3).map(|i| format!("Recipient{i:03}")).collect::<Vec<_>>());
    s.run("view.switchWindows", &json!({"id": id})).unwrap();
    assert_eq!(s.doc, original, "the original letter stays open and unchanged");
    assert_eq!(s.run("mailings.editRecipients", &json!({})).unwrap(), selected);
    assert_eq!(s.undo_depth(), 1, "the source keeps its edit history");
}

fn b64(b: &[u8]) -> String {
    super::super::insert::base64_encode(b)
}

/// #778: a CSV saved by a Chinese-locale spreadsheet is GBK, not UTF-8; one saved as
/// "Unicode text" is UTF-16 with tabs. Both read as the characters they hold.
#[test]
fn recipient_lists_in_legacy_and_utf16_encodings() {
    let text = "物料编号,送检日期,检验日期,批号,数量\nPLND0119,2024/4/16,2024/4/16,4164001,12\nE655,2024/4/17,2024/4/17,4174001,1\n";
    let (gbk, _, bad) = encoding_rs::GBK.encode(text);
    assert!(!bad && std::str::from_utf8(&gbk).is_err());
    let mut s = Session::new(Document::new());
    let r = s.run("mailings.recipients", &json!({"path": "list.csv", "data": b64(&gbk)})).unwrap();
    assert_eq!(r["fields"], json!(["物料编号", "送检日期", "检验日期", "批号", "数量"]));
    assert_eq!(s.merge.rows[1], ["E655", "2024/4/17", "2024/4/17", "4174001", "1"]);
    // Big5 (Traditional Chinese) and Shift_JIS too.
    for (enc, t) in
        [(encoding_rs::BIG5, "姓名,城市\n陳大文,臺北市\n林小明,高雄市\n"), (encoding_rs::SHIFT_JIS, "氏名,住所\n山田太郎,東京都\n鈴木花子,大阪府\n")]
    {
        let (b, _, _) = enc.encode(t);
        s.run("mailings.recipients", &json!({"data": b64(&b)})).unwrap();
        assert_eq!(s.merge.headers.join(","), t.lines().next().unwrap(), "{}", enc.name());
        assert_eq!(s.merge.rows[0].join(","), t.lines().nth(1).unwrap(), "{}", enc.name());
    }
    // UTF-16 LE with BOM, tab-separated.
    let mut u16le = vec![0xFF, 0xFE];
    for u in "姓名\t城市\r\n张三\t北京\r\n".encode_utf16() {
        u16le.extend_from_slice(&u.to_le_bytes());
    }
    s.run("mailings.recipients", &json!({"path": "list.txt", "data": b64(&u16le)})).unwrap();
    assert_eq!(s.merge.headers, ["姓名", "城市"]);
    assert_eq!(s.merge.rows, [["张三", "北京"]]);
    // An explicit encoding wins over detection; an unknown one is a params error.
    let (sj, _, _) = encoding_rs::SHIFT_JIS.encode("名前\n田中\n");
    s.run("mailings.recipients", &json!({"data": b64(&sj), "encoding": "shift_jis"})).unwrap();
    assert_eq!(s.merge.rows, [["田中"]]);
    assert!(matches!(s.run("mailings.recipients", &json!({"data": b64(&sj), "encoding": "klingon"})), Err(CmdError::Params(_))));
    // Plain UTF-8 and Windows-1252 still read as before.
    s.run("mailings.recipients", &json!({"data": b64(b"Name\nJos\xE9\n")})).unwrap();
    assert_eq!(s.merge.rows, [["José"]]);
}

#[test]
fn recipient_list_with_generic_utf32_uses_its_big_endian_bom() {
    let mut data = vec![0x00, 0x00, 0xFE, 0xFF];
    for c in "Name,City\nAda,A🌍\n".chars() {
        data.extend_from_slice(&(c as u32).to_be_bytes());
    }
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"path": "list.csv", "data": b64(&data), "encoding": "utf-32"})).unwrap();
    assert_eq!(s.merge.headers, ["Name", "City"]);
    assert_eq!(s.merge.rows, [["Ada", "A🌍"]]);
}

/// #778: legacy Excel 97–2003 workbooks are recipient lists; a CSV named .xls reads as text.
#[test]
fn recipients_from_an_xls_workbook() {
    let row = |r: &[&str]| r.iter().map(|c| c.to_string()).collect::<Vec<_>>();
    let book = wordcraft_formats::sheet::xls_fixture(&[(
        "收件人",
        vec![row(&["姓名", "城市", "数量"]), row(&["张三", "北京", "12"]), row(&["李四", "上海", "2"])],
    )])
    .unwrap();
    let mut s = Session::new(Document::new());
    let r = s.run("mailings.recipients", &json!({"path": "名单.xls", "data": b64(&book)})).unwrap();
    assert_eq!(r, json!({"fields": ["姓名", "城市", "数量"], "records": 2, "sheet": "收件人"}));
    assert_eq!(s.merge.rows[1], ["李四", "上海", "2"]);
    // Detected by content without a name.
    assert_eq!(s.run("mailings.recipients", &json!({"data": b64(&book)})).unwrap()["records"], 2);
    let r = s.run("mailings.recipients", &json!({"path": "export.xls", "data": b64(b"Name\tCity\nAda\tLondon\n")})).unwrap();
    assert_eq!(r["fields"], json!(["Name", "City"]));
    let e = s.run("mailings.recipients", &json!({"path": "export.xls", "data": b64(b"<html><table><tr><td>x</td></tr></table></html>")}));
    assert!(matches!(e, Err(CmdError::Failed(m)) if m.contains("web page")));
    // #1287: an Excel 2003 XML spreadsheet named .xls says what it is.
    let xml = b"<?xml version=\"1.0\"?>\n<Workbook xmlns=\"urn:schemas-microsoft-com:office:spreadsheet\"></Workbook>";
    let e = s.run("mailings.recipients", &json!({"path": "export.xls", "data": b64(xml)}));
    assert!(matches!(e, Err(CmdError::Failed(m)) if m.contains("XML spreadsheet")));
    assert!(
        s.run("mailings.recipients", &json!({"path": "junk.xls", "data": b64(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0, 1])})).is_err()
    );
    assert!(super::is_spreadsheet_name("a.XLS") && super::is_spreadsheet_name("b.ods") && !super::is_spreadsheet_name("c.csv"));
    assert!(super::RECIPIENT_EXTENSIONS.contains(&"xls"));
}

fn people() -> Session {
    let mut s = Session::new(Document::new());
    s.run(
        "mailings.recipients",
        &json!({"csv": "Name,City,Age,Email\nAda,London,36,ada@x.org\nAlan,Wilmslow,41,\nGrace,New York,85,grace@navy.mil\nKatherine,Hampton,101,\nLinus,Helsinki,9,linus@kernel.org"}),
    )
    .unwrap();
    s
}

fn names(s: &Session) -> Vec<String> {
    s.merge.rows.iter().map(|r| r[0].clone()).collect()
}

fn filter(s: &mut Session, rules: Value) -> Vec<String> {
    s.run("mailings.filterRecipients", &json!({"rules": rules})).unwrap();
    names(s)
}

/// #778: Edit Recipient List › Filter: every comparison, numbers as numbers, And / Or.
#[test]
fn filter_recipients_comparisons_and_joins() {
    let mut s = people();
    assert_eq!(filter(&mut s, json!([{"field": "city", "op": "equal", "value": "london"}])), ["Ada"]);
    assert_eq!(filter(&mut s, json!([{"field": "City", "op": "<>", "value": "London"}])), ["Alan", "Grace", "Katherine", "Linus"]);
    // 9 < 36 as numbers, though "9" > "36" as text.
    assert_eq!(filter(&mut s, json!([{"field": "Age", "op": "less", "value": "36"}])), ["Linus"]);
    assert_eq!(filter(&mut s, json!([{"field": "Age", "op": "greater", "value": "41"}])), ["Grace", "Katherine"]);
    assert_eq!(filter(&mut s, json!([{"field": "Age", "op": "lessOrEqual", "value": 36}])), ["Ada", "Linus"]);
    assert_eq!(filter(&mut s, json!([{"field": "Age", "op": ">=", "value": "85"}])), ["Grace", "Katherine"]);
    assert_eq!(filter(&mut s, json!([{"field": "Email", "op": "blank"}])), ["Alan", "Katherine"]);
    assert_eq!(filter(&mut s, json!([{"field": "Email", "op": "isNotBlank"}])), ["Ada", "Grace", "Linus"]);
    assert_eq!(filter(&mut s, json!([{"field": "Email", "op": "contains", "value": ".ORG"}])), ["Ada", "Linus"]);
    assert_eq!(filter(&mut s, json!([{"field": "Email", "op": "doesNotContain", "value": "org"}])), ["Alan", "Grace", "Katherine"]);
    // And binds tighter than Or: (Email blank And Age > 50) Or City = London.
    let r = json!([
        {"field": "Email", "op": "blank"},
        {"field": "Age", "op": "greater", "value": "50", "join": "and"},
        {"field": "City", "op": "equal", "value": "London", "join": "or"}
    ]);
    assert_eq!(filter(&mut s, r), ["Ada", "Katherine"]);
    let r = s
        .run(
            "mailings.filterRecipients",
            &json!({"rules": [{"field": "Age", "op": "less", "value": 50}, {"field": "City", "op": "contains", "value": "on", "join": "and"}]}),
        )
        .unwrap();
    assert_eq!(r["records"], 1);
    assert_eq!(r["of"], 5);
    assert_eq!(r["rules"][1], json!({"field": "City", "op": "contains", "value": "on", "join": "and"}));
    // {} clears.
    assert_eq!(s.run("mailings.filterRecipients", &json!({})).unwrap()["records"], 5);
    // Bad rules are params errors and leave the filter alone.
    filter(&mut s, json!([{"field": "City", "op": "equal", "value": "Hampton"}]));
    for bad in [
        json!({"rules": [{"field": "Nope", "op": "equal", "value": "x"}]}),
        json!({"rules": [{"field": "City", "op": "resembles", "value": "x"}]}),
        json!({"rules": [{"field": "City", "join": "xor"}]}),
        json!({"rules": [{"op": "equal"}]}),
        json!({"rules": "City = London"}),
        json!({"rules": [], "sort": [{"field": "Nope"}]}),
    ] {
        assert!(matches!(s.run("mailings.filterRecipients", &bad), Err(CmdError::Params(_))), "{bad}");
    }
    assert_eq!(names(&s), ["Katherine"]);
    // Loading another list clears the filter.
    s.run("mailings.recipients", &json!({"csv": "Name\nA\nB"})).unwrap();
    assert_eq!(names(&s), ["A", "B"]);
    assert!(s.merge.filter.is_empty());
}

#[test]
fn recipient_filters_and_sort_treat_signed_zero_as_a_tie() {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"csv": "Name,Balance\nAna,0\nBo,-0.00\nCy,-1"})).unwrap();
    s.run("mailings.sortRecipients", &json!({"field": "Balance"})).unwrap();
    assert_eq!(names(&s), ["Cy", "Ana", "Bo"]);
    assert_eq!(filter(&mut s, json!([{"field": "Balance", "value": 0}])), ["Ana", "Bo"]);
    assert_eq!(filter(&mut s, json!([{"field": "Balance", "op": "<", "value": 0}])), ["Cy"]);
}

/// #778: Sort Recipients: by one or more columns, numbers as numbers, ties in list order.
#[test]
fn sort_recipients() {
    let mut s = people();
    s.run("mailings.sortRecipients", &json!({"field": "Age", "descending": true})).unwrap();
    assert_eq!(names(&s), ["Katherine", "Grace", "Alan", "Ada", "Linus"]);
    s.run("mailings.sortRecipients", &json!({"sort": [{"field": "Email"}, {"field": "Name", "descending": true}]})).unwrap();
    assert_eq!(names(&s), ["Katherine", "Alan", "Ada", "Grace", "Linus"]);
    // Filter and sort together; a filter call without `sort` keeps the sort.
    s.run("mailings.filterRecipients", &json!({"rules": [{"field": "Age", "op": "greater", "value": 20}], "sort": [{"field": "City"}]})).unwrap();
    assert_eq!(names(&s), ["Katherine", "Ada", "Grace", "Alan"]);
    s.run("mailings.filterRecipients", &json!({"rules": [{"field": "Age", "op": "less", "value": 90}]})).unwrap();
    assert_eq!(names(&s), ["Linus", "Ada", "Grace", "Alan"]);
    s.run("mailings.sortRecipients", &json!({})).unwrap();
    assert_eq!(names(&s), ["Ada", "Alan", "Grace", "Linus"]);
    // Edit Recipient List shows every record, and editing keeps the filter.
    let r = s.run("mailings.editRecipients", &json!({})).unwrap();
    assert_eq!(r["rows"].as_array().unwrap().len(), 5);
    assert_eq!(r["records"], 4);
    let mut rows: Vec<Value> = r["rows"].as_array().unwrap().clone();
    rows.push(json!(["Margaret", "Boston", "88", ""]));
    s.run("mailings.editRecipients", &json!({"fields": ["Name", "City", "Age", "Email"], "rows": rows})).unwrap();
    assert_eq!(names(&s), ["Ada", "Alan", "Grace", "Linus", "Margaret"]);
    assert_eq!(s.merge.filter.len(), 1);
    // Removing the filtered field drops its rule.
    s.run("mailings.editRecipients", &json!({"fields": ["Name"], "rows": [["X"], ["Y"]]})).unwrap();
    assert!(s.merge.filter.is_empty());
    assert_eq!(names(&s), ["X", "Y"]);
}

/// #1287: an Edit Recipient List that fails to load keeps the list's filter and sort.
#[test]
fn failed_edit_recipients_keeps_filter_and_sort() {
    let mut s = people();
    s.run("mailings.filterRecipients", &json!({"rules": [{"field": "Age", "op": "greater", "value": 20}], "sort": [{"field": "City"}]})).unwrap();
    let before = names(&s);
    // Array rows without `fields` fail to load.
    let e = s.run("mailings.editRecipients", &json!({"rows": [["X", "Y"]]}));
    assert!(matches!(e, Err(CmdError::Params(_))));
    assert_eq!(s.merge.filter.len(), 1);
    assert_eq!(s.merge.sort.len(), 1);
    assert_eq!(names(&s), before);
    assert_eq!(s.run("mailings.editRecipients", &json!({})).unwrap()["rules"].as_array().map(Vec::len), Some(1));
}

/// Review fix for #885: sorting a column that mixes numbers and text is a total order
/// (numbers first, numerically; then text; ties keep list order) and never panics.
#[test]
fn sort_mixed_number_and_text_column() {
    let headers = vec!["Id".to_string()];
    let rows = |vals: &[&str]| vals.iter().map(|v| vec![v.to_string()]).collect::<Vec<_>>();
    let sorted = |rows: &[Vec<String>], desc: bool| {
        let order = select_records(&headers, rows, &[], &[SortKey { field: "Id".into(), descending: desc }]);
        order.iter().map(|&i| rows[i][0].clone()).collect::<Vec<_>>()
    };
    let r = rows(&["1a", "9", "10", "b", "2"]);
    assert_eq!(sorted(&r, false), ["2", "9", "10", "1a", "b"]);
    assert_eq!(sorted(&r, true), ["b", "1a", "10", "9", "2"]);
    // Equal keys stay in list order.
    let r = rows(&["x", "1", "X", "1.0", ""]);
    assert_eq!(sorted(&r, false), ["1", "1.0", "", "x", "X"]);
    // A long mixed column (where an inconsistent comparator makes `sort_by` panic).
    let vals: Vec<String> = (0..400)
        .map(|i| match i % 4 {
            0 => format!("{}", (i * 37) % 101),
            1 => format!("{}a", (i * 13) % 17),
            2 => format!("{}", (i * 7) % 23),
            _ => format!("Z{}", i % 11),
        })
        .collect();
    let r: Vec<Vec<String>> = vals.iter().map(|v| vec![v.clone()]).collect();
    let out = sorted(&r, false);
    assert!(out.windows(2).all(|w| compare_cells(&w[0], &w[1]) != std::cmp::Ordering::Greater));
}

/// #778: preview, Finish & Merge and labels use only the filtered records, in sort order; a
/// filter matching nothing leaves nothing to merge.
#[test]
fn merge_uses_only_filtered_records_in_sort_order() {
    let mut s = people();
    s.run("mailings.insertField", &json!({"field": "Name"})).unwrap();
    s.run("mailings.filterRecipients", &json!({"rules": [{"field": "Email", "op": "notBlank"}], "sort": [{"field": "Age", "descending": true}]}))
        .unwrap();
    s.run("mailings.preview", &json!({"value": true})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).contains("Grace"));
    s.run("mailings.next", &json!({})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).contains("Ada"));
    assert_eq!(s.run("mailings.next", &json!({})).unwrap()["of"], 3);
    assert!(s.run("mailings.findRecipient", &json!({"text": "Alan"})).is_err());
    let r = s.run("mailings.finish", &json!({})).unwrap();
    assert_eq!(r["records"], 3);
    let t = s.doc.plain_text(StoryRef::Body);
    let (g, a, l) = (t.find("Grace").unwrap(), t.find("Ada").unwrap(), t.find("Linus").unwrap());
    assert!(g < a && a < l, "{t}");
    assert!(!t.contains("Alan") && !t.contains("Katherine"), "{t}");
    let mut s = people();
    s.run("mailings.filterRecipients", &json!({"rules": [{"field": "City", "op": "equal", "value": "Atlantis"}]})).unwrap();
    assert!(s.merge.rows.is_empty());
    assert!(s.run("mailings.finish", &json!({})).is_err());
    assert!(s.run("mailings.editRecipients", &json!({})).is_ok());
}
