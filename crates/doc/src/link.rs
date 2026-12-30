//! Hyperlink targets: where a `HYPERLINK` field code points, and which targets may leave the
//! document: followed by the OS, or written into an exported HTML/Markdown file where a browser
//! would run them.

/// The scheme a web address written without one gets (`www.example.com`): the same for an address
/// typed in the text (AutoFormat As You Type) and one given to Insert › Link.
pub const WWW_SCHEME: &str = "http://";

/// `address` as a link stores it when the user gave it as a link's address: an address that
/// starts with `www.` (in any case) has no scheme, so it would be read as a file beside the
/// document, and gets `WWW_SCHEME`. Every other address is returned as it is, because nothing in
/// it says it is a web address: one with a scheme, a place in the document (`#name`), and a file
/// path (`report.docx`, `example.com/a`, `..\x`, `C:\x`, `/x`, `\\server\share`).
pub fn with_www_scheme(address: &str) -> std::borrow::Cow<'_, str> {
    match address.get(..4) {
        Some(www) if www.eq_ignore_ascii_case("www.") && address.len() > 4 => format!("{WWW_SCHEME}{address}").into(),
        _ => address.into(),
    }
}

/// Whether `url` starts with a scheme Ctrl/⌘+click may follow (`http`, `https` or `mailto`). Exact:
/// a leading space or a control character makes it not a link. Says nothing about whether the
/// rest of the link is well formed (see `followable_url`).
pub fn has_followable_scheme(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| ["http", "https", "mailto"].iter().any(|s| scheme.eq_ignore_ascii_case(s)))
}

/// The URL Ctrl/⌘+click may hand to the system, if any: a web or email link, so a document can't
/// launch `file:` paths, programs or custom-scheme handlers. Exact: a leading space or a control
/// character makes it not a link. Returns what must be opened (see `opened_form`). On the desktop
/// the link must also parse as a URL, and a web link must have a host; on the web build only the
/// scheme is checked, so `https://` or `http:` come back unchanged.
pub fn followable_url(url: &str) -> Option<String> {
    if !has_followable_scheme(url) {
        return None;
    }
    opened_form(url)
}

/// Web build: the browser's `window.open` reads the link itself and never opens a local file.
#[cfg(target_arch = "wasm32")]
fn opened_form(url: &str) -> Option<String> {
    Some(url.to_string())
}

/// Desktop: the parsed, normalised URL, with a host for http/https. The opener (`webbrowser`)
/// reads any string `url` can't parse, such as `https://host:99999/`, as a local file path (#3732).
#[cfg(not(target_arch = "wasm32"))]
fn opened_form(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let ok = parsed.scheme() == "mailto" || parsed.host_str().is_some_and(|h| !h.is_empty());
    // Defence in depth: older `webbrowser` versions on WSL ran `cmd.exe /c start <url>`, escaping
    // only `^` and `&`, and `url` leaves `|` as it is: a raw `|` would pipe into another command
    // there. The locked version (1.2.6) opens links differently, but `%7C` reads the same.
    ok.then(|| parsed.as_str().replace('|', "%7C"))
}

/// Whether a hyperlink may be written as an `href` (or Markdown destination, RTF `HYPERLINK`
/// field, ODT `xlink:href`, LaTeX `\href`) in an exported file: a web or email link, a bookmark
/// (`#name`) or a relative path. Scripts (`javascript:`, `vbscript:`), `data:`, `file:` and every
/// other scheme are refused, read the way a browser reads a URL: ASCII control characters and
/// spaces are dropped first, so `java\nscript:` is a script. A protocol-relative reference
/// (`//host/…`) or a UNC path (`\\host\…`, or `//host` once backslashes are read as separators)
/// names another machine — following it on Windows leaks the user's NTLM credentials — so it is
/// refused too.
pub fn is_safe_href(url: &str) -> bool {
    // Exporters drop other control characters and noncharacters when they write the link
    // (`file\u{85}:` comes out `file:`), so a link holding one is refused, not judged as it
    // stands and written as something else.
    if url.chars().any(|c| (c.is_control() && !c.is_ascii_control()) || matches!(c, '\u{FFFE}' | '\u{FFFF}')) {
        return false;
    }
    let cleaned: String = url.chars().filter(|c| !c.is_ascii_control() && *c != ' ').collect();
    // `//host` (protocol-relative) and `\\host` (UNC), with `\` read as `/` the way Windows does.
    if cleaned.replace('\\', "/").starts_with("//") {
        return false;
    }
    match scheme(url) {
        Some(s) => matches!(s.as_str(), "http" | "https" | "mailto"),
        None => !cleaned.is_empty(),
    }
}

/// The scheme a browser would see in `url` (RFC 3986 §3.1: a letter, then letters, digits, `+`,
/// `-` or `.`, up to the first `:`), lower-cased; `None` for a relative reference.
fn scheme(url: &str) -> Option<String> {
    let cleaned: String = url.chars().filter(|c| !c.is_ascii_control() && *c != ' ').collect();
    let (s, _) = cleaned.split_once(':')?;
    let mut chars = s.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))).then(|| s.to_ascii_lowercase())
}

/// Where a `HYPERLINK` field code points, as a `w:hyperlink` reads: `url`, `url#bookmark` (`\l`)
/// or `#bookmark`. None for any other field, or one with no target.
pub fn hyperlink_target(instr: &str) -> Option<String> {
    // Only a `HYPERLINK` code is split up (a field's code may run to megabytes).
    if !instr.trim_start().get(..9).is_some_and(|k| k.eq_ignore_ascii_case("HYPERLINK")) {
        return None;
    }
    let args = field_args(instr);
    let mut args = args.iter().peekable();
    if !args.next().is_some_and(|(k, quoted)| !quoted && k.eq_ignore_ascii_case("HYPERLINK")) {
        return None;
    }
    let is_switch = |(a, quoted): &&(String, bool)| !quoted && a.starts_with('\\');
    let (mut url, mut anchor) = (None, None);
    while let Some(arg @ (a, _)) = args.next() {
        if !is_switch(&arg) {
            url = url.or(Some(a.as_str()));
            continue;
        }
        // `\l` names a bookmark, `\o` a tooltip, `\t` a frame, `\*` `\#` `\@` a format; `\m` and `\n` take none.
        let takes = matches!(a.to_ascii_lowercase().as_str(), "\\l" | "\\o" | "\\t" | "\\*" | "\\#" | "\\@");
        let value = takes.then(|| args.next_if(|v| !is_switch(v))).flatten();
        if a.eq_ignore_ascii_case("\\l")
            && let Some((v, _)) = value
        {
            anchor = Some(v.as_str());
        }
    }
    let url = url.map(str::trim).filter(|u| !u.is_empty());
    let anchor = anchor.map(|a| a.trim().trim_start_matches('#')).filter(|a| !a.is_empty());
    match (url, anchor) {
        // `\l` replaces a fragment the address already has, as in Word.
        (Some(u), Some(a)) => Some(format!("{}#{a}", u.split_once('#').map_or(u, |(base, _)| base))),
        (Some(u), None) => Some(u.to_string()),
        (None, Some(a)) => Some(format!("#{a}")),
        (None, None) => None,
    }
}

/// A field code's words: the field's name, its switches and its arguments, each with whether
/// it was quoted. In quotes a backslash escapes the next character, as in Word.
fn field_args(instr: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut chars = instr.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        let mut word = String::new();
        if c == '"' {
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => word.extend(chars.next()),
                    _ => word.push(c),
                }
            }
            out.push((word, true));
        } else {
            word.push(c);
            while let Some(c) = chars.next_if(|c| !c.is_whitespace() && *c != '"') {
                word.push(c);
            }
            out.push((word, false));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every reader's `HYPERLINK` cases: switches with and without values, quotes, escapes, spelling.
    #[test]
    fn hyperlink_field_codes_name_their_targets() {
        for (code, want) in [
            (r#"HYPERLINK "http://example.com" \l "heading""#, Some("http://example.com#heading")),
            (r#"HYPERLINK \l "heading""#, Some("#heading")),
            (r#"HYPERLINK  \l  "_Toc1" "#, Some("#_Toc1")),
            (r#"Hyperlink "http://example.com/a path""#, Some("http://example.com/a path")),
            ("HYPERLINK https://example.org/b", Some("https://example.org/b")),
            ("HYPERLINK\t\"http://example.com\"", Some("http://example.com")),
            (r#"HYPERLINK"http://example.com""#, Some("http://example.com")),
            (r#"HYPERLINK "http://example.com/path\latest""#, Some("http://example.com/pathlatest")),
            (r#"HYPERLINK "x \* Upper""#, Some("x * Upper")),
            (r#"HYPERLINK "C:\\Docs\\My file.docx""#, Some(r"C:\Docs\My file.docx")),
            (r#"HYPERLINK "say \"hi\"""#, Some(r#"say "hi""#)),
            (r#"HYPERLINK " http://example.com ""#, Some("http://example.com")),
            // Switches that take a value, before or after the address, and those that take none.
            (r#"HYPERLINK "http://example.com" \o "Help text""#, Some("http://example.com")),
            (r#"hyperlink \o "A tip" \t "_blank" "https://example.org/""#, Some("https://example.org/")),
            (r#"HYPERLINK \l "bm" \o "tip""#, Some("#bm")),
            (r#"HYPERLINK \l "Sec" \m"#, Some("#Sec")),
            (r#"HYPERLINK \n "http://example.com""#, Some("http://example.com")),
            (r#"HYPERLINK \l "x" \* MERGEFORMAT"#, Some("#x")),
            (r#"HYPERLINK "http://example.com" \l \o "tip""#, Some("http://example.com")),
            (r#"HYPERLINK \l "bm" \l"#, Some("#bm")),
            // A bookmark's own `#`, an address that has a fragment, and an empty address.
            (r##"HYPERLINK "http://example.com" \l "#top""##, Some("http://example.com#top")),
            (r#"HYPERLINK "http://example.com/#a" \l "b""#, Some("http://example.com/#b")),
            (r#"HYPERLINK "" \l "x""#, Some("#x")),
            // No target, or not a `HYPERLINK` field.
            ("HYPERLINK", None),
            (r#"HYPERLINK "" \o "tip""#, None),
            (r#"HYPERLINKS "https://example.org/""#, None),
            (r#"HYPERLINKX "http://example.com""#, None),
            (r#"HYPERLINK\l "x""#, None),
            ("PAGEREF _Toc1 \\h", None),
            ("ab日本語", None),
            ("", None),
        ] {
            assert_eq!(hyperlink_target(code).as_deref(), want, "{code:?}");
        }
    }

    /// A `www.` address gets a scheme; nothing else is touched, least of all a file path.
    #[test]
    fn only_a_www_address_gets_a_scheme() {
        for (typed, stored) in [
            ("www.example.com", "http://www.example.com"),
            ("WWW.Example.com/a b?q=1#top", "http://WWW.Example.com/a b?q=1#top"),
            ("www.example.com:8080/x", "http://www.example.com:8080/x"),
        ] {
            assert_eq!(with_www_scheme(typed), stored);
            assert!(followable_url(stored).is_some(), "{stored}");
        }
        for same in [
            "",
            "www.",
            "https://www.example.com",
            "http://example.com",
            "HTTP://www.example.com",
            "mailto:a@example.com",
            "ftp://www.example.com",
            "file:///www.example.com",
            "#www.bookmark",
            "#top",
            "example.com/path",
            "a@example.com",
            "report.docx",
            "wwwexample.com",
            "docs/www.example.com",
            " www.example.com",
            "..\\x",
            "../www.html",
            "C:\\Users\\a\\www.docx",
            "/Users/a/report.docx",
            "\\\\server\\share",
            "wwé.x",
        ] {
            assert_eq!(with_www_scheme(same), same);
        }
    }

    #[test]
    fn only_web_and_mail_links_are_followable() {
        for ok in ["https://example.com/a?b#c", "http://example.com", "HTTPS://EXAMPLE.COM", "mailto:someone@example.com"] {
            assert!(followable_url(ok).is_some(), "{ok}");
        }
        for bad in [
            "file:///etc/passwd",
            "C:\\Windows\\System32\\calc.exe",
            "/usr/bin/xterm",
            "javascript:alert(1)",
            "ms-msdt:/id",
            " https://example.com",
            "https\u{0}://example.com",
            "",
            "example.com",
            "#top",
        ] {
            assert!(followable_url(bad).is_none(), "{bad:?}");
        }
    }

    /// Desktop: what gets opened is the parsed URL, not the document's string (#3732).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn followed_links_are_parsed_first() {
        for (ok, opened) in [
            ("https://example.com/a?b#c", "https://example.com/a?b#c"),
            ("http://example.com", "http://example.com/"),
            ("HTTPS://EXAMPLE.COM", "https://example.com/"),
            ("mailto:someone@example.com", "mailto:someone@example.com"),
            ("MAILTO:a@b.c?subject=hi there", "mailto:a@b.c?subject=hi%20there"),
            ("https:\\\\example.com\\a\\b", "https://example.com/a/b"),
            ("https://us er:p@ss@example.com/", "https://us%20er:p%40ss@example.com/"),
            // A `|` could pipe into another command where an opener runs `cmd.exe /c start`.
            ("https://x.test/a|calc?q=|#|", "https://x.test/a%7Ccalc?q=%7C#%7C"),
            ("mailto:a|b@c.d", "mailto:a%7Cb@c.d"),
        ] {
            assert_eq!(followable_url(ok).as_deref(), Some(opened), "{ok}");
        }
        for bad in [
            // An allowed scheme `url` can't parse: the opener would read it as a file path.
            "https://example.com:99999/",
            "https://",
            "http:",
            "https://exa mple.com/",
            "http://[::1/",
        ] {
            assert!(followable_url(bad).is_none(), "{bad:?}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    proptest::proptest! {
        /// What gets opened is itself a followable URL: same scheme, no `|`, unchanged when
        /// checked again.
        #[test]
        fn followable_urls_are_stable(url in "(https?|HTTPS|mailto):[\\\\/]{0,2}[ -~]{0,30}") {
            if let Some(u) = followable_url(&url) {
                let parsed = url::Url::parse(&u);
                proptest::prop_assert!(parsed.is_ok(), "{u}");
                let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase());
                proptest::prop_assert_eq!(parsed.ok().map(|p| p.scheme().to_string()), scheme);
                proptest::prop_assert!(!u.contains('|'), "{u}");
                proptest::prop_assert_eq!(followable_url(&u), Some(u.clone()));
            }
        }
    }

    /// An exported `href` may be a web/mail link, a bookmark or a relative path: never a script
    /// or another scheme, however a browser would normalise it.
    #[test]
    fn exported_hrefs_allow_bookmarks_and_relative_paths_but_no_scripts() {
        for ok in ["https://example.com/x", "mailto:a@b.c", "#top", "other.html", "docs/guide.html#s2", "../up.html", "?q=1"] {
            assert!(is_safe_href(ok), "{ok}");
        }
        for bad in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "java\nscript:alert(1)",
            "\tjavascript:alert(1)",
            " javascript:alert(1)",
            "java\u{0}script:alert(1)",
            "vbscript:MsgBox(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///etc/passwd",
            "ms-msdt:/id",
            // Protocol-relative and UNC references name another machine (NTLM leak on Windows).
            "//attacker.example/share/x",
            "\\\\attacker.example\\share\\x",
            "/\\attacker.example\\x",
            " //attacker.example/x",
            // Characters the exporters drop on writing don't hide a scheme.
            "file\u{85}:///etc/passwd",
            "java\u{9F}script:alert(1)",
            "/\u{FFFE}/attacker.example/x",
            "",
        ] {
            assert!(!is_safe_href(bad), "{bad:?}");
        }
    }
}
