//! Paragraph formatting, lists and styles (Home › Paragraph, Home › Styles).

use serde_json::{Value, json};
use std::sync::Arc;
use wordcraft_doc::collate::{SortKey, sort_key};
use wordcraft_doc::numbering::ListKind;
use wordcraft_doc::props::{Align, Border, BorderStyle, Borders, LineSpacing, NumRef, ParaProps, Rgb, TabAlign, TabLeader, TabStop};
use wordcraft_doc::styles::{Style, StyleKind};
use wordcraft_doc::{Block, CharProps, Pos};

use super::sel_result;
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

mod format;
mod lists;
mod outline;
pub(crate) mod styles;
mod tabs_borders;
mod tools;

pub(super) use format::drop_direct_indents;
use format::{align, asian_typography, cancel_line_spacing, cur, direction, line_spacing, ls, set_align, set_props, tog};
pub use format::{cur as selection_para, fmt, indent, outdent};

/// Crate-wide access to the character-format lock preflight (the column character formatter in
/// `cmd::format` calls this before writing any range).
pub(crate) fn check_ranges_unlocked(s: &Session, write_mark: bool) -> Result<(), CmdError> {
    format::check_ranges_unlocked(s, write_mark)
}
/// Crate-wide access to the paragraph-property lock preflight. `format.clear` resets paragraph
/// props as well as character props, so the style-column dispatcher must validate both before
/// `per_row` takes the column (#10123 R11 review, styles.rs:708).
pub(crate) fn check_fmt_unlocked(s: &Session, targets: &[Pos]) -> Result<(), CmdError> {
    format::check_fmt_unlocked(s, targets)
}
pub use lists::{ListButtons, list_buttons, manage_list, touch_all};
use lists::{list, restart_numbering};
pub(crate) use outline::{ensure_builtin_style, ensure_heading_style, set_heading};
use outline::{move_paras, outline_step, sort};
use styles::{apply_paragraph_style, apply_style, apply_styles, create_style, delete_style, modify_style, reapply_style, select_all_of_style, set_visibility, style_id, update_to_match};
pub use tabs_borders::border_sides;
use tabs_borders::{borders, tabs};
use tools::{
    blank_between, convert_breaks, indent_to_spaces, remove_blank, remove_extra_spaces, remove_line_breaks, separate_paragraphs, spaces_to_indent,
    trim_leading,
};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("para.alignLeft", "Align Left", "Home › Paragraph", |s, _| align(s, Align::Left)).key("Mod+L"),
        CommandSpec::new("para.alignCenter", "Center", "Home › Paragraph", |s, _| align(s, Align::Center)).key("Mod+E"),
        CommandSpec::new("para.alignRight", "Align Right", "Home › Paragraph", |s, _| align(s, Align::Right)).key("Mod+R"),
        CommandSpec::new("para.justify", "Justify", "Home › Paragraph", |s, _| align(s, Align::Justify)).key("Mod+J"),
        CommandSpec::new("para.distribute", "Distributed", "Home › Paragraph", |s, _| align(s, Align::Distribute)).key("Mod+Shift+J"),
        CommandSpec::new("para.align", "Alignment", "Home › Paragraph", |s, v| {
            let a = match p::req_str(v, "value")? {
                "left" => Align::Left,
                "center" => Align::Center,
                "right" => Align::Right,
                "justify" | "both" => Align::Justify,
                "distribute" => Align::Distribute,
                // Logical edges, whatever the paragraph's direction.
                "start" => return fmt(s, &|p| p.align = Some(Align::Left)),
                "end" => return fmt(s, &|p| p.align = Some(Align::Right)),
                x => return Err(CmdError::Params(format!("unknown alignment `{x}`"))),
            };
            // An explicit value sets it (no toggling back to the start edge like the buttons).
            set_align(s, a)
        })
        .params(r#"{"value": "left|center|right|justify|distribute (as seen on the page) | start|end (reading direction)"}"#),
        CommandSpec::new("para.rtl", "Right-to-Left Text Direction", "Home › Paragraph", |s, v| direction(s, v, true))
            .params(r#"{"value"?: bool (false = left to right)}"#),
        CommandSpec::new("para.ltr", "Left-to-Right Text Direction", "Home › Paragraph", |s, v| direction(s, v, false))
            .params(r#"{"value"?: bool (false = right to left)}"#),
        CommandSpec::new("para.indent", "Increase Indent", "Home › Paragraph", indent).key("Mod+M"),
        CommandSpec::new("para.outdent", "Decrease Indent", "Home › Paragraph", outdent).key("Mod+Shift+M"),
        CommandSpec::new("para.hangingIndent", "Hanging Indent", "Home › Paragraph › Paragraph", |s, _| {
            fmt(s, &|p| {
                let l = p.indent_left.unwrap_or(0.0) + 36.0;
                p.indent_left = Some(l);
                p.indent_first = Some(-36.0);
                p.cancel_char_indents(true, false, true);
            })
        })
        .key("Mod+T"),
        CommandSpec::new("para.removeHanging", "Reduce Hanging Indent", "Home › Paragraph › Paragraph", |s, _| {
            fmt(s, &|p| {
                p.indent_left = Some((p.indent_left.unwrap_or(0.0) - 36.0).max(0.0));
                p.indent_first = Some(0.0);
                p.cancel_char_indents(true, false, true);
            })
        })
        .key("Mod+Shift+T"),
        CommandSpec::new("para.indents", "Indents", "Layout › Paragraph", |s, v| {
            let (l, r, f) = (p::f32(v, "left"), p::f32(v, "right"), p::f32(v, "firstLine"));
            fmt(s, &|p| {
                if let Some(x) = l {
                    p.indent_left = Some(x.clamp(-1584.0, 1584.0));
                }
                if let Some(x) = r {
                    p.indent_right = Some(x.clamp(-1584.0, 1584.0));
                }
                if let Some(x) = f {
                    p.indent_first = Some(x.clamp(-1584.0, 1584.0));
                }
                p.cancel_char_indents(l.is_some(), r.is_some(), f.is_some());
            })
        })
        .params(r#"{"left"?: pt, "right"?: pt, "firstLine"?: pt (negative = hanging)}"#),
        CommandSpec::new("para.lineSpacing", "Line and Paragraph Spacing", "Home › Paragraph", line_spacing)
            .params(r#"{"value": number (multiple) } | {"atLeast": pt} | {"exactly": pt}"#),
        CommandSpec::new("para.single", "Single Spacing", "Home › Paragraph › Line Spacing", |s, _| ls(s, LineSpacing::Multiple(1.0))).key("Mod+1"),
        CommandSpec::new("para.double", "Double Spacing", "Home › Paragraph › Line Spacing", |s, _| ls(s, LineSpacing::Multiple(2.0))).key("Mod+2"),
        CommandSpec::new("para.oneAndHalf", "1.5 Line Spacing", "Home › Paragraph › Line Spacing", |s, _| ls(s, LineSpacing::Multiple(1.5))).key("Mod+5"),
        CommandSpec::new("para.spacing", "Paragraph Spacing", "Layout › Paragraph", |s, v| {
            let (b, a) = (p::f32(v, "before"), p::f32(v, "after"));
            let (b_auto, a_auto) = (p::bool(v, "beforeAuto"), p::bool(v, "afterAuto"));
            // A number replaces automatic spacing, as typing one in Word's Paragraph dialog does.
            // Clear the auto flag on *every* target, not just the primary paragraph: a style column
            // can mix manual and automatic paragraphs across stories, and the primary's flag does
            // not describe the others (#10123 round-5 review, para.rs:107 auto spacing). Unless the
            // caller explicitly supplies the flag, a numeric value always turns its auto off.
            let b_auto = b_auto.or(b.is_some().then_some(false));
            let a_auto = a_auto.or(a.is_some().then_some(false));
            fmt(s, &|p| {
                if let Some(x) = b {
                    p.space_before = Some(x.clamp(0.0, 1584.0));
                }
                if let Some(x) = a {
                    p.space_after = Some(x.clamp(0.0, 1584.0));
                }
                if let Some(on) = b_auto {
                    p.space_before_auto = Some(on);
                }
                if let Some(on) = a_auto {
                    p.space_after_auto = Some(on);
                }
            })?;
            cancel_line_spacing(s, b.is_some(), a.is_some())
        })
        .params(r#"{"before"?: pt, "after"?: pt, "beforeAuto"?: bool, "afterAuto"?: bool (automatic, HTML-style spacing: 14 pt)}"#),
        CommandSpec::new("para.addSpaceBefore", "Add Space Before Paragraph", "Home › Paragraph › Line Spacing", |s, _| {
            let rp = cur(s);
            let has = rp.space_before > 0.0;
            fmt(s, &|p| {
                p.space_before = Some(if has { 0.0 } else { 12.0 });
                if rp.before_auto {
                    p.space_before_auto = Some(false);
                }
            })?;
            cancel_line_spacing(s, true, false)
        })
        .key("Mod+0"),
        CommandSpec::new("para.removeSpaceAfter", "Remove Space After Paragraph", "Home › Paragraph › Line Spacing", |s, _| {
            let rp = cur(s);
            let has = rp.space_after > 0.0;
            fmt(s, &|p| {
                p.space_after = Some(if has { 0.0 } else { 8.0 });
                if rp.after_auto {
                    p.space_after_auto = Some(false);
                }
            })?;
            cancel_line_spacing(s, false, true)
        }),
        // Back to the paragraph style: direct indents, spacing, alignment… go; the style, list
        // membership and drop cap stay. ⌘Q quits on macOS, so Word for Mac uses ⌃Q.
        CommandSpec::new("para.reset", "Reset Paragraph Formatting", "Home › Paragraph", |s, _| {
            fmt(s, &|p| {
                *p = ParaProps {
                    style: p.style.take(),
                    numbering: p.numbering.take(),
                    drop_cap: p.drop_cap.take(),
                    drop_cap_margin: p.drop_cap_margin.take(),
                    drop_cap_distance: p.drop_cap_distance.take(),
                    drop_cap_font: p.drop_cap_font.take(),
                    ..Default::default()
                }
            })
        })
        .key(super::mac_or("Ctrl+Q", "Mod+Q")),
        CommandSpec::new("para.style", "Apply Style", "Home › Styles", apply_style).params(r#"{"style": string (name or id)}"#),
        CommandSpec::new("para.normal", "Normal Style", "Home › Styles", |s, _| apply_paragraph_style(s, "Normal")).key("Mod+Shift+N"),
        CommandSpec::new("para.heading1", "Heading 1", "Home › Styles", |s, _| apply_paragraph_style(s, "Heading1")).key("Mod+Alt+1"),
        CommandSpec::new("para.heading2", "Heading 2", "Home › Styles", |s, _| apply_paragraph_style(s, "Heading2")).key("Mod+Alt+2"),
        CommandSpec::new("para.heading3", "Heading 3", "Home › Styles", |s, _| apply_paragraph_style(s, "Heading3")).key("Mod+Alt+3"),
        CommandSpec::new("para.bullets", "Bullets", "Home › Paragraph", |s, v| list(s, v, ListKind::Bullet)).params(r#"{"kind"?: "bullet" | single char, "off"?: bool}"#).key("Mod+Shift+L"),
        CommandSpec::new("para.numbering", "Numbering", "Home › Paragraph", |s, v| list(s, v, ListKind::Numbered))
            .params(r#"{"kind"?: "numbered|numberedParen|outline|upperLetter|lowerLetter|lowerLetterDot|lowerRoman", "off"?: bool}"#),
        CommandSpec::new("para.multilevel", "Multilevel List", "Home › Paragraph", |s, v| list(s, v, ListKind::Legal)).params(r#"{"kind"?: "legal|outline"}"#),
        CommandSpec::new("para.listLevel", "Change List Level", "Home › Paragraph › Bullets", |s, v| {
            let lvl = p::u64(v, "level").unwrap_or(0).min(8) as u8;
            fmt(s, &|p| {
                if let Some(n) = p.numbering.as_mut() {
                    let moved = n.level != lvl;
                    n.level = lvl;
                    if moved {
                        format::drop_direct_indents(p);
                    }
                }
            })
        })
        .params(r#"{"level": 0-8}"#),
        CommandSpec::new("para.restartNumbering", "Restart at 1", "Home › Paragraph › Numbering", restart_numbering),
        CommandSpec::new("para.moveUp", "Move Paragraph Up", "Home › Paragraph", |s, _| move_paras(s, true))
            .key(if cfg!(target_os = "macos") { "Ctrl+Shift+Up" } else { "Alt+Shift+Up" }),
        CommandSpec::new("para.moveDown", "Move Paragraph Down", "Home › Paragraph", |s, _| move_paras(s, false))
            .key(if cfg!(target_os = "macos") { "Ctrl+Shift+Down" } else { "Alt+Shift+Down" }),
        CommandSpec::new("para.promote", "Promote", "Home › Paragraph", |s, _| outline_step(s, true))
            .key(if cfg!(target_os = "macos") { "Ctrl+Shift+Left" } else { "Alt+Shift+Left" }),
        CommandSpec::new("para.demote", "Demote", "Home › Paragraph", |s, _| outline_step(s, false))
            .key(if cfg!(target_os = "macos") { "Ctrl+Shift+Right" } else { "Alt+Shift+Right" }),
        CommandSpec::new("para.shading", "Shading", "Home › Paragraph", |s, v| {
            let c = p::str(v, "color").and_then(Rgb::parse);
            // Text selected within one paragraph is shaded itself, as in Word, so No Color takes
            // off a shading a file gave the text (#4685); a caret or paragraphs shade paragraphs.
            // `paragraph` (Borders and Shading › Apply to: Paragraph) shades the paragraphs anyway.
            if p::bool(v, "paragraph") != Some(true) {
                if shades_text(s) {
                    // A text-only style column can match runs inside content-locked controls.
                    // The character formatter writes each column range without a lock check, so
                    // preflight every range before applying the colour (#10123 round-4 review).
                    format::check_ranges_unlocked(s, false)?;
                    // #10123 review: only an exact text-only style-column selection uses the
                    // text-only writer (it can cover every character without selecting the
                    // mark). Ordinary selections keep the shared formatter, which handles the
                    // paragraph mark as before (Shading › No Color clears both).
                    let text_only_column = styles::is_style_column(s)
                        && s.column_segments().is_some_and(|segs| {
                            !segs.iter().any(|(_, b)| s.doc.para(b.story, &b.path).is_some_and(|p| b.off > p.len()))
                                && segs.iter().any(|(from, to)| {
                                    from.story == to.story
                                        && from.path == to.path
                                        && from.off < to.off
                                        && s.doc.para(from.story, &from.path).is_some_and(|p| to.off <= p.len())
                                })
                        });
                    if text_only_column {
                        return super::format::apply_text_only(s, &|x| x.shading = c);
                    }
                    return super::format::apply(s, &|x| x.shading = c);
                }
                // In a table the cells are shaded, to their edges, as in Word: a paragraph's shading stops at the
                // cell's margins (#7873). No Color also takes off what the paragraphs carry.
                if shades_cells(s) {
                    // Cell shading writes the selection's cell rectangle, not the paragraph
                    // stream: preflight exactly those cells (#10123 round-8 review, para.rs:223).
                    // No Color additionally clears paragraph shading, so preflight the paragraph
                    // targets too before either write. paragraph:true already refuses via fmt.
                    format::check_shade_cells_unlocked(s)?;
                    if c.is_none() {
                        let targets = crate::cmd::selected_positions(s);
                        format::check_fmt_unlocked(s, &targets)?;
                    }
                    super::table::shade_cells(s, c)?;
                    return if c.is_none() { fmt(s, &|p| p.shading = None) } else { sel_result(s) };
                }
            }
            fmt(s, &|p| p.shading = c)
        })
        .params(
            r#"{"color": "RRGGBB" | null, "paragraph"?: bool} (text selected inside one paragraph is shaded itself, as in Word; otherwise in a table the selected cells are shaded; `paragraph: true` shades the paragraphs instead, as Borders and Shading › Apply to: Paragraph)"#,
        ),
        CommandSpec::new("para.borders", "Borders", "Home › Paragraph", borders).params(
            r#"{"kind": "bottom|top|left|right|none|all|outside|inside|horizontalLine", "width"?: pt, "color"?: "RRGGBB", "style"?: "single|double|dotted|dashed|thick|triple|dotDash|wave", "sides"?: Sides} where Sides = {"top"|"left"|"bottom"|"right"|"between": {"style"?, "width"?: pt, "color"?: "RRGGBB"} | null}: exactly these sides (others off), instead of `kind` (with whole table cells selected, `kind` borders the cells as a block instead of their paragraphs)"#,
        ),
        CommandSpec::new("para.sort", "Sort", "Home › Paragraph", sort).params(r#"{"descending"?: bool}"#),
        CommandSpec::new("para.keepNext", "Keep with Next", "Home › Paragraph › Line and Page Breaks", |s, v| tog(s, v, |p| p.keep_next, |p, b| p.keep_next = Some(b)))
            .params(r#"{"value"?: bool}"#),
        CommandSpec::new("para.keepLines", "Keep Lines Together", "Home › Paragraph › Line and Page Breaks", |s, v| tog(s, v, |p| p.keep_lines, |p, b| p.keep_lines = Some(b)))
            .params(r#"{"value"?: bool}"#),
        CommandSpec::new("para.pageBreakBefore", "Page Break Before", "Home › Paragraph › Line and Page Breaks", |s, v| {
            tog(s, v, |p| p.page_break_before, |p, b| p.page_break_before = Some(b))
        })
        .params(r#"{"value"?: bool}"#),
        CommandSpec::new("para.widowControl", "Widow/Orphan Control", "Home › Paragraph › Line and Page Breaks", |s, v| {
            tog(s, v, |p| p.widow_control, |p, b| p.widow_control = Some(b))
        })
        .params(r#"{"value"?: bool}"#),
        CommandSpec::new("para.asianTypography", "Asian Typography", "Home › Paragraph › Asian Typography", asian_typography).params(
            r#"{"kinsoku"?: bool (East Asian line-breaking rules), "wordWrap"?: bool (false: Latin words may break at any character), "overflowPunct"?: bool (hanging punctuation), "topLinePunct"?: bool (compress punctuation at the start of a line), "autoSpaceDE"?: bool (space between Asian and Latin text), "autoSpaceDN"?: bool (space between Asian text and numbers)} — flags left out stay as they are; returns the flags at the caret"#,
        ),
        CommandSpec::new("para.tabs", "Tabs", "Home › Paragraph › Paragraph", tabs).params(
            r#"{"tabs"?: [TabStop] (replace the direct stops), "set"?: [TabStop], "clear"?: [pt], "clearAll"?: bool, "default"?: pt} where TabStop = {"pos": pt, "align"?: "left|center|right|decimal|bar", "leader"?: "none|dot|hyphen|underscore|middleDot"}"#,
        ),
        CommandSpec::new("para.outlineLevel", "Outline Level", "Home › Paragraph › Paragraph", |s, v| {
            let l = p::u64(v, "level").map(|x| x.min(9) as u8);
            fmt(s, &|p| p.outline_level = l)
        }),
        CommandSpec::new("para.set", "Set Paragraph Formatting", "Home › Paragraph › Paragraph", set_props).params(
            r#"{"props": ParaProps, "onPage"?: {"align"?: "left|center|right|justify|distribute", "left"?: pt, "right"?: pt} (alignment and indents as seen on the page: each paragraph's own direction, after `props`, says which edge is its start)}"#,
        ),
        CommandSpec::new("para.dialog", "Paragraph Settings", "Home › Paragraph", |s, _| {
            s.push_ui_request(json!({"open": "paragraph"}));
            sel_result(s)
        })
        .pure(),
        CommandSpec::new("styles.create", "Create a Style", "Home › Styles", create_style).params(r#"{"name": string, "basedOn"?: string, "fromSelection"?: bool}"#),
        CommandSpec::new("styles.modify", "Modify Style", "Home › Styles", modify_style).params(r#"{"style": string, "chr"?: CharProps, "para"?: ParaProps (camelCase fields, e.g. "spaceBefore" in points and "pageBreakBefore"), "name"?: string, "next"?: string}"#),
        CommandSpec::new("styles.updateToMatch", "Update Style to Match Selection", "Home › Styles", update_to_match).params(r#"{"style"?: string}"#),
        CommandSpec::new("styles.selectAll", "Select All Instances", "Home › Styles", select_all_of_style)
            .params(r#"{"style": string (name or id)} → {"count": number}"#)
            .pure(),
        CommandSpec::new("styles.reapply", "Reapply Style", "Home › Styles", reapply_style)
            .params(r#"{"style": string (name or id)} → {"count": number}"#),
        CommandSpec::new("styles.delete", "Delete Style", "Home › Styles", delete_style).params(r#"{"style": string (name or id; custom styles only)}"#),
        CommandSpec::new("styles.manage", "Manage Styles", "Home › Styles", |s, v| {
            let sort = p::str(v, "sort").unwrap_or("recommended");
            if !matches!(sort, "recommended" | "alphabetical") {
                return Err(CmdError::Params(format!("unknown sort `{sort}` (recommended|alphabetical)")));
            }
            let list = manage_list(s, sort == "alphabetical");
            s.push_ui_request(json!({"open": "manageStyles"}));
            Ok(list)
        })
        .params(r#"{"sort"?: "recommended|alphabetical"} → [{id, name, type: "paragraph|character|linked|table", builtIn, inUse, useCount, custom, inGallery, hidden, basedOn, priority, format}]"#)
        .pure(),
        CommandSpec::new("styles.setVisibility", "Show or Hide Style", "Home › Styles", set_visibility)
            .params(r#"{"style": string, "gallery"?: bool (Styles gallery, w:qFormat), "hidden"?: bool (hidden from style lists, w:semiHidden)}"#),
        CommandSpec::new("styles.list", "Styles", "Home › Styles", |s, _| {
            Ok(Value::Array(
                s.doc.styles.styles.iter().map(|st| json!({"id": st.id, "name": st.name, "kind": st.kind, "quick": st.quick, "basedOn": st.based_on})).collect(),
            ))
        })
        .pure(),
        CommandSpec::new("styles.pane", "Styles Pane", "Home › Styles", |s, _| {
            s.view.styles_pane = !s.view.styles_pane;
            sel_result(s)
        })
        .key("Mod+Alt+Shift+S")
        .pure(),
        CommandSpec::new("styles.apply", "Apply Styles", "Home › Styles", apply_styles)
            .params(r#"{"style"?: string (name or id)}"#)
            // On macOS ⌘⇧S is Save As, as in Word for Mac.
            .key(super::non_mac("Mod+Shift+S"))
            .pure(),
        CommandSpec::new("styles.addToGallery", "Add to Style Gallery", "Home › Styles", |s, v| {
            let id = style_id(s, p::req_str(v, "style")?)?;
            let on = p::bool(v, "value").unwrap_or(true);
            if let Some(st) = Arc::make_mut(&mut s.doc.styles).get_mut(&id) {
                st.quick = on;
            }
            sel_result(s)
        })
        .params(r#"{"style": string (name or id), "value"?: bool (default true)}"#),
        // Advanced paragraph tools (#5043, as in WPS Office): conversions and cleanup over the
        // selection, or the whole document with `scope: "all"`. One undo step per command.
        CommandSpec::new("para.convertBreaks", "Convert Line Breaks to Paragraphs", "Home › Paragraph › Paragraph Tools", convert_breaks)
            .params(r#"{"scope"?: "selection|all"}"#),
        CommandSpec::new("para.blankBetween", "Insert Blank Paragraphs Between", "Home › Paragraph › Paragraph Tools", blank_between)
            .params(r#"{"scope"?: "selection|all", "after"?: bool (also after the last paragraph)}"#),
        CommandSpec::new("para.separateParagraphs", "Separate Paragraphs", "Home › Paragraph › Paragraph Tools", separate_paragraphs)
            .params(r#"{"scope"?: "selection|all"}"#),
        CommandSpec::new("para.removeBlank", "Delete Blank Paragraphs", "Home › Paragraph › Paragraph Tools", remove_blank)
            .params(r#"{"scope"?: "selection|all"}"#),
        CommandSpec::new("para.trimLeadingSpaces", "Remove Leading Spaces", "Home › Paragraph › Paragraph Tools", trim_leading)
            .params(r#"{"scope"?: "selection|all"}"#),
        CommandSpec::new("para.removeExtraSpaces", "Remove Extra Spaces", "Home › Paragraph › Paragraph Tools", remove_extra_spaces)
            .params(r#"{"scope"?: "selection|all"}"#),
        CommandSpec::new("para.spacesToIndent", "Convert Spaces to Indentation", "Home › Paragraph › Paragraph Tools", spaces_to_indent)
            .params(r#"{"scope"?: "selection|all"}"#),
        CommandSpec::new("para.indentToSpaces", "Convert Indents to Spaces", "Home › Paragraph › Paragraph Tools", indent_to_spaces)
            .params(r#"{"scope"?: "selection|all"}"#),
        CommandSpec::new("para.removeLineBreaks", "Remove Line Breaks", "Home › Paragraph › Paragraph Tools", remove_line_breaks)
            .params(r#"{"scope"?: "selection|all"}"#),
    ]
}

/// Whether Shading applies to the selected text rather than to paragraphs: a selection inside one
/// paragraph, short of its mark. A selection reaching past the mark ends at the next paragraph's
/// start, so all of a paragraph's text is still text, except in the last paragraph of its story,
/// cell or box, where it stands for the paragraph with its mark. A selected picture, shape or text
/// box is its object character, not text (a field's object character is).
pub fn shades_text(s: &Session) -> bool {
    // Classify an active style column *before* looking at the primary caret. A fixed-height box
    // can clip the line after a selected soft break, collapsing both primary endpoints onto the
    // break's start while the column still holds a nonempty text segment; the caret rules below
    // would then shade the whole paragraph instead of the selected characters (#10123 round-4).
    // Ordinary selections keep the caret and object rules unchanged.
    if styles::is_style_column(s)
        && let Some(segs) = s.column_segments()
    {
        // A mark-bearing instance is a whole-paragraph selection: shade the paragraph.
        if segs.iter().any(|(_, b)| s.doc.para(b.story, &b.path).is_some_and(|p| b.off > p.len())) {
            return false;
        }
        // A text-only column shades its characters, even when the primary selection covers all
        // the text of a story's last paragraph. The paragraph fallback below cannot see that
        // the column carries an exact run with no mark, so it would shade the whole paragraph
        // (#10123 round-3 review). Keep ordinary (non-column) selections on that heuristic.
        if segs.iter().any(|(from, to)| {
            from.story == to.story
                && from.path == to.path
                && from.off < to.off
                && s.doc.para(from.story, &from.path).is_some_and(|p| to.off <= p.len())
        }) {
            return true;
        }
    }
    let (a, b) = s.sel.ordered();
    if a == b || a.story != b.story || a.path != b.path {
        return false;
    }
    let Some(p) = s.doc.para_at(&a) else { return false };
    if super::objects::object_selection(s).is_some() {
        return false;
    }
    let last = s.doc.next_para(a.story, &a.path).is_none_or(|q| q.parent() != a.path.parent());
    !(last && a.off == 0 && b.off >= p.len())
}

/// Whether Shading (`para.shading` without `paragraph: true`) shades table cells: the selection is inside one
/// table and is not text within one paragraph ([`shades_text`]). What reads the colour in effect asks this too.
pub fn shades_cells(s: &Session) -> bool {
    if shades_text(s) {
        return false;
    }
    if styles::is_style_column(s) {
        // Styles › Select All Instances installs a disjoint column. `sel` still points at the
        // first instance, so `in_one_table` would classify the whole command by that one cell and
        // shade it while paragraphs outside the table never reach the formatter. Classify the
        // active column instead: only a column wholly inside one table shades its cells (#10123
        // review). A mixed selection of whole paragraphs uses paragraph shading.
        // Identity includes the story and the cell coordinates: a body table and a header table
        // can share a path, and two instances in different cells of one table still cannot be
        // written by the primary-only cell writer. Only a column wholly inside one cell/table of
        // one story can use cell shading (#10123 round-2 review).
        let cells: Vec<_> = crate::cmd::selected_positions(s)
            .into_iter()
            .map(|p| p.path.cell().map(|(table, row, col)| (p.story, table, row, col)))
            .collect();
        let Some(Some(first)) = cells.first() else { return false };
        return cells.iter().all(|c| c.as_ref() == Some(first));
    }
    super::table::in_one_table(s)
}
