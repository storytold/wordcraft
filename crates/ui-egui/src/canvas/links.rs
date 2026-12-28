use super::{DocLayout, Pos, WordApp};

/// The simple field at or just before `pos` when it shows its code (View › Field Codes, or its
/// own toggle): where it is.
pub(super) fn field_showing_code(app: &WordApp, pos: &wordcraft_doc::Pos) -> Option<wordcraft_doc::Pos> {
    let para = app.session.doc.para_at(pos)?;
    let width = wordcraft_doc::para::OBJ.len_utf8();
    [Some(pos.off), pos.off.checked_sub(width)].into_iter().flatten().find_map(|off| match para.object_at(off) {
        Some(wordcraft_doc::para::InlineObject::Field { code, .. }) if *code != app.session.view.field_codes => {
            Some(wordcraft_doc::Pos { off, ..pos.clone() })
        }
        _ => None,
    })
}

/// The hyperlink under the pointer at (x, y) on `page`, where `pos` is the caret position the
/// point hits. The hit snaps to the nearest text, so the link only counts when the point is on
/// the linked character itself, not beside, above or below it (issue #413).
pub(super) fn link_under(app: &WordApp, layout: &DocLayout, page: usize, x: f32, y: f32, pos: &Pos) -> Option<String> {
    let doc = &app.session.doc;
    let para = doc.para_at(pos)?;
    let at = wordcraft_geom::Point::new(x, y);
    // The caret falls between characters: the one under the point is on either side of it.
    [(pos.off, para.next_boundary(pos.off)), (para.prev_boundary(pos.off), pos.off)].into_iter().filter(|(a, b)| a < b).find_map(|(a, b)| {
        let link = para.props_of_char(a).link.clone().filter(|l| !l.is_empty()).or_else(|| field_link(para.object_at(a)?))?;
        let (from, to) = (Pos { off: a, ..pos.clone() }, Pos { off: b, ..pos.clone() });
        layout.selection_rects(doc, &from, &to, page).into_iter().any(|(pi, r)| pi == page && r.contains(at)).then_some(link)
    })
}

/// The link a cross-reference field makes: `REF name \h` and `PAGEREF name \h` lead to the
/// bookmark `name` (`#name`), as in Word; without `\h` the result is plain text (#2945).
pub(super) fn field_link(obj: &wordcraft_doc::InlineObject) -> Option<String> {
    let wordcraft_doc::InlineObject::Field { instr, .. } = obj else { return None };
    let code = wordcraft_engine::cmd::references::FieldCode::parse(instr);
    let name = code.args.first().filter(|n| !n.is_empty())?;
    (matches!(code.name.as_str(), "REF" | "PAGEREF") && code.has('h')).then(|| format!("#{name}"))
}

/// A link to a hidden bookmark (`#_Toc…`, `#_Ref…`): a name the program made, which nobody
/// chose or sees, so the hover tip says where it goes instead of showing it (#2177).
pub(super) fn is_generated_bookmark_link(link: &str) -> bool {
    link.strip_prefix("#_").is_some()
}

/// Ctrl/⌘+click on `link` (in the text or on a picture): a place in this document takes the caret
/// to its bookmark; a web or email address opens in the browser; any other is not followed.
pub(crate) fn follow_link(app: &mut WordApp, link: String) {
    if let Some(name) = link.strip_prefix('#') {
        // The caret goes to the bookmark's start, as in Word (Go To selects its text).
        if app.run("edit.goto", serde_json::json!({"bookmark": name})).is_ok() {
            let _ = app.run("select.collapse", serde_json::json!({}));
        }
    } else if let Some(url) = followable_link(&link) {
        // window.open accepts the parsed URL directly. Encoding parentheses would
        // change literal routes such as #/doc(1) in the browser.
        app.canvas.open_url = Some(if cfg!(target_arch = "wasm32") { url } else { for_launcher(&url) });
    } else if wordcraft_doc::link::has_followable_scheme(&link) {
        app.status(tl!("This link is not a valid web or email address"));
    } else {
        app.status(tl!("Only web (http, https) and email (mailto) links can be followed"));
    }
}

/// The URL Ctrl/⌘+click may hand to the system, parsed: web and email links only, so a document
/// can't launch `file:` paths, programs or custom-scheme handlers.
pub(super) fn followable_link(url: &str) -> Option<String> {
    wordcraft_doc::link::followable_url(url)
}

/// `url` as it is handed to the system to open: the characters a Windows command line acts on
/// (`|`, `<`, `>`, `(`, `)`, `^`, `"`, spaces and control characters) percent-encoded, which
/// protects the desktop launcher. Under WSL the browser crate starts the link through `cmd.exe /c start`, escaping only
/// `^` and `&`, so `https://x/a|calc` would run `calc`. `&` is left alone: it separates a query's
/// fields, and that launcher escapes it. `!` is left alone too: `cmd /c` only expands it with
/// delayed expansion on, and a hashbang route (`#!/inbox`) needs it literal.
pub(super) fn for_launcher(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for c in url.chars() {
        match c {
            '|' | '<' | '>' | '(' | ')' | '^' | '"' | ' ' | '\0'..='\x1f' | '\x7f' => out.push_str(&format!("%{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
