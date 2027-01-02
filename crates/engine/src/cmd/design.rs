//! Design tab: themes, style sets, colours, fonts, paragraph spacing, watermark, page colour, borders.

use serde_json::{Value, json};
use std::sync::Arc;
use wordcraft_doc::props::{Border, BorderStyle, Borders, CharProps, LineSpacing, Rgb, TextColor};
use wordcraft_doc::{StyleKind, Watermark, styles};

use super::sel_result;
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

/// Our own themes: (name, heading font, body font, accent colours).
pub const THEMES: &[(&str, &str, &str, [Rgb; 6])] = &[
    (
        "Craft",
        styles::HEADING_FONT,
        styles::BODY_FONT,
        [Rgb(0x15, 0x60, 0x82), Rgb(0xE9, 0x71, 0x32), Rgb(0x19, 0x6B, 0x24), Rgb(0x0F, 0x9E, 0xD5), Rgb(0xA0, 0x2B, 0x93), Rgb(0x4E, 0xA7, 0x2E)],
    ),
    (
        "Studio",
        "Georgia",
        "Georgia",
        [Rgb(0x8C, 0x2F, 0x39), Rgb(0xC9, 0x8B, 0x2E), Rgb(0x3E, 0x5C, 0x76), Rgb(0x6B, 0x8F, 0x71), Rgb(0x9A, 0x6F, 0xB0), Rgb(0x4A, 0x4A, 0x4A)],
    ),
    (
        "Gallery",
        "Helvetica Neue",
        "Helvetica Neue",
        [Rgb(0x22, 0x22, 0x22), Rgb(0xE6, 0x39, 0x46), Rgb(0x45, 0x7B, 0x9D), Rgb(0x1D, 0x35, 0x57), Rgb(0xA8, 0xDA, 0xDC), Rgb(0xF4, 0xA2, 0x61)],
    ),
    (
        "Atelier",
        "Palatino",
        "Palatino",
        [Rgb(0x6D, 0x59, 0x7A), Rgb(0xB5, 0x65, 0x76), Rgb(0xE5, 0x6B, 0x6F), Rgb(0xEA, 0xAC, 0x8B), Rgb(0x35, 0x50, 0x70), Rgb(0x8E, 0x9A, 0xAF)],
    ),
    (
        "Darkroom",
        "Futura",
        "Avenir Next",
        [Rgb(0x26, 0x46, 0x53), Rgb(0x2A, 0x9D, 0x8F), Rgb(0xE9, 0xC4, 0x6A), Rgb(0xF4, 0xA2, 0x61), Rgb(0xE7, 0x6F, 0x51), Rgb(0x5E, 0x54, 0x8E)],
    ),
    (
        "Sketchbook",
        "Gill Sans",
        "Gill Sans",
        [Rgb(0x58, 0x81, 0x57), Rgb(0x3A, 0x5A, 0x40), Rgb(0xA3, 0xB1, 0x8A), Rgb(0xDA, 0xD7, 0xCD), Rgb(0x34, 0x4E, 0x41), Rgb(0xBC, 0x6C, 0x25)],
    ),
];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("design.theme", "Themes", "Design › Document Formatting", theme).params(r#"{"name": string}"#),
        CommandSpec::new("design.themeFonts", "Fonts", "Design › Document Formatting", |s, v| {
            let heading = p::req_str(v, "heading")?.to_string();
            let body = p::str(v, "body").unwrap_or(&heading).to_string();
            set_fonts(s, &heading, &body);
            sel_result(s)
        })
        .params(r#"{"heading": string, "body"?: string}"#),
        CommandSpec::new("design.themeColors", "Colors", "Design › Document Formatting", |s, v| {
            let name = p::req_str(v, "name")?;
            let t = THEMES.iter().find(|t| t.0.eq_ignore_ascii_case(name)).ok_or_else(|| CmdError::Params(format!("unknown colours `{name}`")))?;
            set_accent(s, t.3[0]);
            sel_result(s)
        })
        .params(r#"{"name": string (see design.themes)}"#),
        CommandSpec::new("design.styleSet", "Style Set", "Design › Document Formatting", style_set)
            .params(r#"{"name": "default|basic|lines|shaded|casual|centered|minimalist|title"}"#),
        CommandSpec::new("design.paragraphSpacing", "Paragraph Spacing", "Design › Document Formatting", para_spacing)
            .params(r#"{"value": "default|none|compact|tight|open|relaxed|double"}"#),
        CommandSpec::new("design.scaleFontSizes", "Scale Font Sizes", "Design › Document Formatting", scale_font_sizes)
            .params(r#"{"delta": pt (-1638..1638, not 0) | "percent": number (-99..1000, not 0; 10 = +10%)} (exactly one)"#),
        CommandSpec::new("design.watermark", "Watermark", "Design › Page Background", watermark)
            .params(r#"{"text"?: string, "remove"?: bool, "diagonal"?: bool, "color"?: "RRGGBB"}"#),
        CommandSpec::new("design.pageColor", "Page Color", "Design › Page Background", |s, v| {
            s.doc.settings.page_color = p::str(v, "color").and_then(Rgb::parse);
            s.doc.settings.page_picture = None;
            sel_result(s)
        })
        .params(r#"{"color": "RRGGBB" | null}"#),
        CommandSpec::new("design.pageBorders", "Page Borders", "Design › Page Background", page_borders).params(
            r#"{"kind"?: "box|none", "width"?: pt, "color"?: "RRGGBB", "style"?: "single|double|dotted|dashed|thick|triple|dotDash|wave", "sides"?: {"top"|"left"|"bottom"|"right": {"style"?, "width"?: pt, "color"?: "RRGGBB"} | null} (exactly these sides, instead of `kind`), "applyTo"?: "section|document"}"#,
        ),
        CommandSpec::new("design.setDefault", "Set as Default", "Design › Document Formatting", super::defaults::design_default)
            .params(r#"{"scope"?: "document" (changes nothing) | "new" (the default)} — the document's style set, document defaults, theme fonts and colours and paragraph spacing, saved in the Normal template for new documents"#)
            .pure(),
        CommandSpec::new("design.themes", "Theme List", "Design › Document Formatting", |_, _| {
            Ok(json!(THEMES.iter().map(|t| t.0).collect::<Vec<_>>()))
        })
        .pure(),
    ]
}

fn set_fonts(s: &mut Session, heading: &str, body: &str) {
    // A style on the old heading font is a heading style, unless heading and body font are the same family.
    let old_heading = (s.doc.settings.major_font != s.doc.settings.minor_font).then(|| s.doc.settings.major_font.clone());
    s.doc.settings.major_font = heading.into();
    s.doc.settings.minor_font = body.into();
    Arc::make_mut(&mut s.doc.styles).default_chr.font = Some(body.into());
    for st in &mut Arc::make_mut(&mut s.doc.styles).styles {
        if let Some(f) = &st.chr.font
            && (old_heading.as_deref() == Some(f.as_str()) || st.id.starts_with("Heading") || st.id == "Title")
        {
            st.chr.font = Some(heading.into());
        } else if st.chr.font.is_some() && st.chr.font.as_deref() != Some(heading) {
            st.chr.font = Some(body.into());
        }
    }
}

fn set_accent(s: &mut Session, accent: Rgb) {
    for st in &mut Arc::make_mut(&mut s.doc.styles).styles {
        if st.id.starts_with("Heading") && st.id.len() == 8 && st.id.as_bytes().get(7).is_some_and(|d| *d <= b'5')
            || st.id == "IntenseQuote"
            || st.id == "IntenseEmphasis"
            || st.id == "IntenseReference"
        {
            st.chr.color = Some(TextColor::Rgb(accent));
            if let Some(b) = st.para.borders.as_mut() {
                for e in [&mut b.top, &mut b.bottom].into_iter().flatten() {
                    e.color = Some(accent);
                }
            }
        }
    }
    if let Some(c) = s.doc.settings.theme_colors.get_mut(4) {
        *c = accent;
    }
}

fn theme(s: &mut Session, v: &Value) -> CmdResult {
    let name = p::req_str(v, "name")?;
    let t = THEMES.iter().find(|t| t.0.eq_ignore_ascii_case(name)).ok_or_else(|| CmdError::Params(format!("unknown theme `{name}`")))?;
    set_fonts(s, t.1, t.2);
    set_accent(s, t.3[0]);
    s.doc.settings.theme_name = t.0.into();
    let mut colors = s.doc.settings.theme_colors.clone();
    for (i, c) in t.3.iter().enumerate() {
        if let Some(x) = colors.get_mut(4 + i) {
            *x = *c;
        }
    }
    s.doc.settings.theme_colors = colors;
    sel_result(s)
}

fn style_set(s: &mut Session, v: &Value) -> CmdResult {
    let name = p::req_str(v, "name")?;
    let accent = s.doc.settings.theme_colors.get(4).copied().unwrap_or(styles::HEADING_BLUE);
    let mut fresh = wordcraft_doc::StyleSheet::builtin();
    let line = Border { style: BorderStyle::Single, width: 0.75, color: Some(accent), space: 1.0 };
    for st in &mut fresh.styles {
        let heading = st.id.starts_with("Heading") || st.id == "Title";
        match name {
            "basic" if heading => {
                st.chr.color = Some(TextColor::Rgb(Rgb(0x26, 0x26, 0x26)));
                // Both scripts, as Word's own heading styles carry `w:b` with `w:bCs`: a Thai
                // heading in a run marked `w:cs` is drawn bold too.
                st.chr.bold = Some(true);
                st.chr.bold_cs = Some(true);
            }
            "lines" if st.id == "Heading1" || st.id == "Title" => st.para.borders = Some(Borders { bottom: Some(line), ..Default::default() }),
            "shaded" if st.id == "Heading1" => {
                st.para.shading = Some(accent);
                st.chr.color = Some(TextColor::Rgb(Rgb::WHITE));
            }
            "casual" if heading => {
                st.chr.italic = Some(true);
                st.chr.italic_cs = Some(true);
            }
            "centered" if heading => st.para.align = Some(wordcraft_doc::Align::Center),
            "minimalist" if heading => {
                st.chr.caps = Some(true);
                st.chr.spacing = Some(1.0);
                st.chr.color = Some(TextColor::Rgb(Rgb(0x40, 0x40, 0x40)));
            }
            "title" if st.id == "Title" => st.chr.size = Some(36.0),
            _ => {}
        }
    }
    // Overlay the set onto the document's sheet: every other style, the latent styles and the
    // document defaults stay as they are (no set defines its own defaults).
    let sheet = Arc::make_mut(&mut s.doc.styles);
    for mut st in fresh.styles {
        match sheet.styles.iter_mut().find(|x| x.id == st.id) {
            Some(old) => {
                st.default = old.default;
                st.locked = old.locked;
                st.builtin = old.builtin;
                *old = st;
            }
            None => sheet.styles.push(st),
        }
    }
    let (h, b) = (s.doc.settings.major_font.clone(), s.doc.settings.minor_font.clone());
    set_fonts(s, &h, &b);
    set_accent(s, accent);
    sel_result(s)
}

/// Space before and after in points and the line spacing multiplier, shared by
/// the Design menu previews and the command that applies the preset.
pub fn paragraph_spacing(value: &str) -> (f32, f32, f32) {
    match value {
        "none" => (0.0, 0.0, 1.0),
        "compact" => (0.0, 4.0, 1.0),
        "tight" => (0.0, 6.0, 1.15),
        "open" => (0.0, 10.0, 1.15),
        "relaxed" => (0.0, 6.0, 1.5),
        "double" => (0.0, 8.0, 2.0),
        _ => (0.0, 8.0, 1.15),
    }
}

/// Design › Paragraph Spacing: a named preset sets the space before, space after and line spacing
/// on the document defaults and built-in paragraph styles, clearing or cancelling any spacing in
/// lines so the preset's points win.
fn para_spacing(s: &mut Session, v: &Value) -> CmdResult {
    let (before, after, line) = paragraph_spacing(p::req_str(v, "value")?);
    let st = Arc::make_mut(&mut s.doc.styles);
    let apply = |p: &mut wordcraft_doc::props::ParaProps| {
        p.space_before = Some(before);
        p.space_after = Some(after);
        (p.space_before_lines, p.space_after_lines) = (None, None);
        p.line_spacing = Some(LineSpacing::Multiple(line));
    };
    apply(&mut st.default_para);
    for style in st.styles.iter_mut().filter(|style| style.builtin && style.kind == StyleKind::Paragraph) {
        apply(&mut style.para);
    }
    // A built-in style based on a custom style still inherits that custom style's spacing in lines
    // when cleared with `None`; cancel any remaining inherited lines with `Some(0.0)` so the
    // preset's points win.
    let has_lines = |l: Option<f32>| l.is_some_and(|l| l.is_finite() && l > 0.0);
    let cancel: Vec<(usize, bool, bool)> = st
        .styles
        .iter()
        .enumerate()
        .filter(|(_, style)| style.builtin && style.kind == StyleKind::Paragraph)
        .filter_map(|(i, style)| {
            let p = st.para_style_props(&style.id).0;
            let (b, a) = (has_lines(p.space_before_lines), has_lines(p.space_after_lines));
            (b || a).then_some((i, b, a))
        })
        .collect();
    for (i, cancel_before, cancel_after) in cancel {
        let p = &mut st.styles[i].para;
        if cancel_before {
            p.space_before_lines = Some(0.0);
        }
        if cancel_after {
            p.space_after_lines = Some(0.0);
        }
    }
    sel_result(s)
}

/// Grow or shrink every style's font size at once. Only explicit style sizes change (including
/// table style parts); styles that inherit one (via `based_on` or the defaults) follow, and runs
/// keep their own direct formatting.
fn scale_font_sizes(s: &mut Session, v: &Value) -> CmdResult {
    let (delta, percent) = (p::f32(v, "delta"), p::f32(v, "percent"));
    // A field that is present but not a number is an error, not "absent".
    if (v.get("delta").is_some() && delta.is_none()) || (v.get("percent").is_some() && percent.is_none()) {
        return Err(CmdError::Params("`delta` and `percent` must be numbers".into()));
    }
    if delta.is_some() == percent.is_some() {
        return Err(CmdError::Params("give exactly one of `delta` (points) or `percent`".into()));
    }
    if delta.is_some_and(|d| !(-1638.0..=1638.0).contains(&d) || d == 0.0) || percent.is_some_and(|x| !(-99.0..=1000.0).contains(&x) || x == 0.0) {
        return Err(CmdError::Params("`delta` must be non-zero within ±1638 pt and `percent` non-zero within -99..1000".into()));
    }
    let factor = 1.0 + percent.unwrap_or(0.0) / 100.0;
    let scale = |size: f32| ((size * factor + delta.unwrap_or(0.0)).clamp(1.0, 1638.0) * 2.0).round() / 2.0;
    let scale_chr = |c: &mut CharProps| {
        c.size = c.size.map(scale);
        c.size_cs = c.size_cs.map(scale);
    };
    let st = Arc::make_mut(&mut s.doc.styles);
    // An unset document default resolves to the fallback size; make it explicit so inheriting styles follow.
    st.default_chr.size = Some(scale(st.default_chr.size.unwrap_or(wordcraft_doc::props::DEFAULT_FONT_SIZE)));
    st.default_chr.size_cs = st.default_chr.size_cs.map(scale);
    for style in &mut st.styles {
        scale_chr(&mut style.chr);
        if let Some(t) = style.table.as_mut() {
            for c in [&mut t.header_chr, &mut t.band_chr, &mut t.first_col_chr, &mut t.last_col_chr, &mut t.total_chr, &mut t.col_band_chr] {
                scale_chr(c);
            }
            for part in t.regions.values_mut() {
                scale_chr(&mut part.chr);
            }
        }
    }
    sel_result(s)
}

fn watermark(s: &mut Session, v: &Value) -> CmdResult {
    if p::bool(v, "remove").unwrap_or(false) {
        s.doc.settings.watermark = None;
        return sel_result(s);
    }
    let mut wm = s.doc.settings.watermark.clone().unwrap_or_default();
    if let Some(t) = p::str(v, "text") {
        wm.text = t.chars().take(200).collect();
    }
    if let Some(d) = p::bool(v, "diagonal") {
        wm.diagonal = d;
    }
    if let Some(c) = p::str(v, "color").and_then(Rgb::parse) {
        wm.color = c;
    }
    s.doc.settings.watermark = Some(Watermark { ..wm });
    sel_result(s)
}

/// Page borders of the caret's section (or every section with `applyTo: "document"`).
fn page_borders(s: &mut Session, v: &Value) -> CmdResult {
    let borders = match v.get("sides") {
        Some(sides) => Some(super::para::border_sides(sides, 24.0, 24.0)?).filter(Borders::any_visible),
        None => {
            let kind = p::str(v, "kind").unwrap_or("box");
            let width = p::f32(v, "width").unwrap_or(1.0).clamp(0.25, 6.0);
            let color = p::str(v, "color").and_then(Rgb::parse);
            let style = p::str(v, "style").map(BorderStyle::from_ooxml).unwrap_or(BorderStyle::Single);
            (kind != "none").then(|| Borders::box_(Border { style, width, color, space: 24.0 }))
        }
    };
    let blocks: Vec<usize> = match p::str(v, "applyTo") {
        Some("document") => s.doc.sections().iter().map(|(end, _)| *end).collect(),
        Some("section") | None => vec![super::page::section_end_of_focus(s)],
        Some(x) => return Err(CmdError::Params(format!("unknown `applyTo` `{x}`"))),
    };
    for block in blocks {
        s.doc.section_mut(block).page_borders = borders;
    }
    sel_result(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wordcraft_doc::{Document, Style};

    #[test]
    fn paragraph_spacing_preset_updates_builtin_styles_and_keeps_custom_styles() {
        let mut s = Session::new(Document::new());
        Arc::make_mut(&mut s.doc.styles).styles.push(Style {
            id: "CustomSpacing".into(),
            name: "Custom Spacing".into(),
            kind: StyleKind::Paragraph,
            builtin: false,
            para: wordcraft_doc::props::ParaProps { space_after: Some(24.0), ..Default::default() },
            ..Default::default()
        });

        s.run("design.paragraphSpacing", &json!({"value": "double"})).unwrap();

        let normal = s.doc.styles.get("Normal").unwrap();
        assert_eq!(normal.para.line_spacing, Some(LineSpacing::Multiple(2.0)));
        let heading = s.doc.styles.get("Heading1").unwrap();
        assert_eq!((heading.para.space_before, heading.para.space_after), (Some(0.0), Some(8.0)));
        assert_eq!(heading.para.line_spacing, Some(LineSpacing::Multiple(2.0)));
        let custom = s.doc.styles.get("CustomSpacing").unwrap();
        assert_eq!(custom.para.space_after, Some(24.0));
        assert_eq!(custom.para.line_spacing, None);
    }

    #[test]
    fn paragraph_spacing_preset_cancels_lines_inherited_from_custom_base_style() {
        use wordcraft_doc::props::ParaProps;

        let mut s = Session::new(Document::new());
        {
            let sheet = Arc::make_mut(&mut s.doc.styles);
            sheet.default_para.space_before_lines = Some(2.0);
            sheet.get_mut("Normal").unwrap().para.space_after_lines = Some(1.5);
            sheet.styles.push(Style {
                id: "CustomBase".into(),
                name: "Custom Base".into(),
                kind: StyleKind::Paragraph,
                builtin: false,
                para: ParaProps { space_before_lines: Some(1.0), space_after_lines: Some(0.5), ..Default::default() },
                ..Default::default()
            });
            sheet.styles.push(Style {
                id: "CustomBeforeOnly".into(),
                name: "Custom Before Only".into(),
                kind: StyleKind::Paragraph,
                builtin: false,
                para: ParaProps { space_before_lines: Some(1.0), ..Default::default() },
                ..Default::default()
            });
            sheet.get_mut("Heading1").unwrap().based_on = Some("CustomBase".into());
            sheet.get_mut("Heading2").unwrap().based_on = Some("Heading1".into());
            sheet.get_mut("Subtitle").unwrap().based_on = Some("CustomBeforeOnly".into());
        }

        let resolve = |s: &Session, style: &str| {
            let rp = s.doc.styles.resolve_para(&ParaProps { style: Some(style.into()), ..Default::default() });
            (rp.space_before, rp.space_after)
        };
        assert_eq!(resolve(&s, "Heading1"), (12.0, 6.0));
        assert_eq!(resolve(&s, "Heading2"), (12.0, 6.0));
        assert_eq!(resolve(&s, "Subtitle"), (12.0, 8.0));

        s.run("design.paragraphSpacing", &json!({"value": "open"})).unwrap();

        // Defaults and plain built-in styles have no custom-inherited lines, so they stay `None`.
        assert_eq!((s.doc.styles.default_para.space_before_lines, s.doc.styles.default_para.space_after_lines), (None, None));
        let normal = s.doc.styles.get("Normal").unwrap();
        assert_eq!((normal.para.space_before_lines, normal.para.space_after_lines), (None, None));
        assert_eq!(resolve(&s, "Normal"), (0.0, 10.0));

        // Built-in styles inheriting lines from a custom base cancel them with `Some(0.0)`.
        let h1 = s.doc.styles.get("Heading1").unwrap();
        assert_eq!((h1.para.space_before_lines, h1.para.space_after_lines), (Some(0.0), Some(0.0)));
        assert_eq!(resolve(&s, "Heading1"), (0.0, 10.0));
        assert_eq!(resolve(&s, "Heading2"), (0.0, 10.0));

        let subtitle = s.doc.styles.get("Subtitle").unwrap();
        assert_eq!((subtitle.para.space_before_lines, subtitle.para.space_after_lines), (Some(0.0), None));
        assert_eq!(resolve(&s, "Subtitle"), (0.0, 10.0));

        // Custom base styles themselves are left untouched.
        let custom = s.doc.styles.get("CustomBase").unwrap();
        assert_eq!((custom.para.space_before_lines, custom.para.space_after_lines), (Some(1.0), Some(0.5)));
        assert_eq!(resolve(&s, "CustomBase"), (12.0, 6.0));

        // Applying another preset remains idempotent and still cancels the inherited lines.
        s.run("design.paragraphSpacing", &json!({"value": "none"})).unwrap();
        assert_eq!(resolve(&s, "Heading1"), (0.0, 0.0));
        assert_eq!(resolve(&s, "Heading2"), (0.0, 0.0));
        assert_eq!(resolve(&s, "Subtitle"), (0.0, 0.0));
    }
}
