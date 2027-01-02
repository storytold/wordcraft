use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Props, Show, ShowContainer};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::sections::GroupBox;
use egui::Ui;
use serde_json::{Value, json};

use super::WordApp;

/// Style Inspector: the paragraph and character levels at the caret, each with its style and the
/// direct formatting on top, and a button to clear each level.
pub(super) fn inspector(app: &mut WordApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    // Read-only, so call it directly: running the command every frame would pay for the command
    // machinery and consume per-command state (a pending `join_next_undo`) just to draw the pane.
    let r = wordcraft_engine::cmd::inspector::inspect(&app.session);
    let none = tl!("None").to_string();
    let para = &r["paragraph"];
    let chr = &r["character"];
    let pstyle = para["styleName"].as_str().unwrap_or("Normal").to_string();
    let cstyle = chr["styleName"].as_str().map(str::to_string);
    // Built-in style names show in the interface language; the document keeps the English ones.
    let shown = |id: &Value, name: &str| {
        id.as_str().and_then(|id| app.session.doc.styles.get(id)).map(crate::i18n::style_name).unwrap_or_else(|| name.to_string())
    };
    let pstyle_shown = shown(&para["style"], &pstyle);
    let cstyle_shown = cstyle.as_deref().map(|n| shown(&chr["style"], n));
    let pdirect = direct_list(&para["direct"]);
    let cdirect = direct_list(&chr["direct"]);
    let mut clear: Option<&str> = None;
    Stack::new().fill_width().show(ui, |ui, _| {
        GroupBox::new(tl!("Paragraph").to_owned(), None).show(ui, |ui, _| {
            if level_row(ui, "Style", &pstyle_shown, false, "Reset to Normal", pstyle == "Normal" && para["style"] == "Normal") {
                clear = Some("paragraphStyle");
            }
            let (txt, empty) = if pdirect.is_empty() { (none.clone(), true) } else { (pdirect.join(", "), false) };
            if level_row(ui, "Direct formatting", &txt, empty, "Clear Paragraph Formatting", empty) {
                clear = Some("paragraphFormatting");
            }
        });
        list_details(ui, &para["list"]);
        GroupBox::new(tl!("Characters").to_owned(), None).show(ui, |ui, _| {
            let (txt, empty) = match &cstyle_shown {
                Some(n) => (n.clone(), false),
                None => (none.clone(), true),
            };
            if level_row(ui, "Style", &txt, empty, "Clear Character Style", empty) {
                clear = Some("characterStyle");
            }
            let (txt, empty) = if cdirect.is_empty() { (none.clone(), true) } else { (cdirect.join(", "), false) };
            if level_row(ui, "Direct formatting", &txt, empty, "Clear Character Formatting", empty) {
                clear = Some("characterFormatting");
            }
        });
        Row::new().wrap(true).show(ui, |ui, _| {
            // PLAN: assumed `Props::tooltip(impl Into<Label>)` on the common props.
            if Button::new(tl!("Clear All").to_owned()).tooltip(tl!("Clear All Formatting").to_owned()).show(ui).clicked() {
                let _ = app.run("format.clear", json!({}));
                app.canvas.focus_page(&ctx);
            }
            if Button::new(tl!("Styles Pane").to_owned()).show(ui).clicked() {
                let _ = app.run("view.stylesPane", json!({"value": true}));
            }
        });
    });
    if let Some(level) = clear {
        let _ = app.run("styles.inspectorClear", json!({"level": level}));
        app.canvas.focus_page(&ctx);
    }
}

/// These are list settings. Neither the defined start nor a list-wide override is the
/// running number of this particular item.
fn list_details(ui: &mut Ui, list: &Value) {
    use crate::i18n::fmt;
    let (Some(num), Some(level)) = (list["num"].as_u64(), list["level"].as_u64()) else { return };
    GroupBox::new(tl!("List numbering").to_owned(), None).show(ui, |ui, _| {
        let line = |ui: &mut Ui, text: String| {
            Text::new(text).show(ui);
        };
        line(ui, fmt(tl!("List {id} · Level {n}"), &[("id", &num.to_string()), ("n", &(level + 1).to_string())]));
        line(ui, if list["source"] == "style" { tl!("From paragraph style") } else { tl!("Direct numbering") }.to_string());
        if let Some(id) = list["abstractId"].as_u64() {
            line(ui, fmt(tl!("Definition {id}"), &[("id", &id.to_string())]));
        }
        let def = &list["definition"];
        if def.is_null() {
            line(ui, tl!("List definition unavailable").to_string());
            return;
        }
        if def["format"] != "bullet" {
            if let Some(start) = def["start"].as_u64() {
                line(ui, fmt(tl!("Defined start {n}"), &[("n", &start.to_string())]));
            }
            if let Some(start) = list["startOverride"].as_u64() {
                line(ui, fmt(tl!("Start override {n}"), &[("n", &start.to_string())]));
            }
            if level > 0 {
                let after = def["restartAfter"].as_u64().unwrap_or(level);
                line(
                    ui,
                    if after == 0 {
                        tl!("Never restart after a level").to_string()
                    } else {
                        fmt(tl!("Restart after level {n}"), &[("n", &after.to_string())])
                    },
                );
            }
            if list["restartAfterSectionBreak"] == true {
                line(ui, tl!("Restart after section break").to_string());
            }
        }
        if let (Some(indent), Some(aligned)) = (def["indentAt"].as_f64(), def["alignedAt"].as_f64()) {
            line(ui, fmt(tl!("Text indent {n} pt"), &[("n", &trim_num(indent))]));
            line(ui, fmt(tl!("Hanging indent {n} pt"), &[("n", &trim_num(indent - aligned))]));
        }
    });
}

/// One level: a muted caption, its value (faint when `none`, which stands for no value), and a clear button
/// (disabled when there's nothing to clear). Returns true when the button was clicked.
fn level_row(ui: &mut Ui, caption: &str, value: &str, none: bool, tip: &str, nothing_to_clear: bool) -> bool {
    let mut clicked = false;
    Stack::new().fill_width().show(ui, |ui, _| {
        Text::new(tl!(caption).to_owned()).shade(Shade::Muted).show(ui);
        Row::new().show(ui, |ui, _| {
            Text::new(value.to_owned()).shade(if none { Shade::Faint } else { Shade::Normal }).show(ui);
            let clear = IconButton::new(crate::icons::spec("clear")).label(tl!(tip).to_owned()).enabled(!nothing_to_clear).show(ui);
            clicked = clear.clicked();
        });
    });
    clicked
}

/// Readable descriptions of the inspector's `direct` entries (`[{"prop", "value"}]`).
fn direct_list(v: &Value) -> Vec<String> {
    v.as_array().map(|a| describe_props(a)).unwrap_or_default()
}

/// Each `{"prop", "value"}` of a list (the Style Inspector's, or a formatting change's) as text.
pub(crate) fn describe_props(list: &[Value]) -> Vec<String> {
    let has = |key: &str| list.iter().any(|d| d["prop"].as_str() == Some(key));
    // Setting a point indent also zeroes the matching character-based one (to cancel an inherited value);
    // that zero is bookkeeping, not something the user set, so it is left out next to its point indent.
    let accompanies_point_indent = |d: &Value| {
        let point = match d["prop"].as_str() {
            Some("indentLeftChars") => "indentLeft",
            Some("indentRightChars") => "indentRight",
            Some("indentFirstChars") => "indentFirst",
            _ => return false,
        };
        d["value"].as_f64() == Some(0.0) && has(point)
    };
    list.iter().filter(|d| !accompanies_point_indent(d)).take(64).map(|d| describe(d["prop"].as_str().unwrap_or(""), &d["value"])).collect()
}

/// Describes tracked formatting, expanding the nested paragraph and character properties of a style change.
pub(crate) fn describe_format_change(list: &[Value], style_name: Option<&str>) -> Vec<String> {
    let mut descriptions = Vec::new();
    for change in list.iter().take(64) {
        if descriptions.len() == 64 {
            break;
        }
        let section = match change["prop"].as_str() {
            Some("chr") => Some(tl!("Character")),
            Some("para") => Some(tl!("Paragraph")),
            _ => None,
        };
        if let (Some(section), Some(properties)) = (section, change["value"].as_array()) {
            let prefix = style_name.map(|name| format!("{name} — ")).unwrap_or_default();
            let remaining = 64 - descriptions.len();
            descriptions.extend(describe_props(properties).into_iter().take(remaining).map(|property| format!("{prefix}{section}: {property}")));
        } else {
            let remaining = 64 - descriptions.len();
            descriptions.extend(describe_props(std::slice::from_ref(change)).into_iter().take(remaining));
        }
    }
    descriptions
}

/// The English label (the translation key) of a serialized character or paragraph property.
fn label_for(prop: &str) -> Option<&'static str> {
    Some(match prop {
        "font" => "Font",
        "fontCs" => "Complex-script font",
        "fontEa" => "East Asian font",
        "size" => "Size",
        "sizeCs" => "Complex-script size",
        "bold" => "Bold",
        "boldCs" => "Complex-script bold",
        "italic" => "Italic",
        "italicCs" => "Complex-script italic",
        "underline" => "Underline",
        "underlineColor" => "Underline color",
        "strike" => "Strikethrough",
        "doubleStrike" => "Double strikethrough",
        "color" => "Font color",
        "highlight" => "Highlight",
        "shading" => "Shading",
        "vertAlign" => "Position",
        "caps" => "All caps",
        "smallCaps" => "Small caps",
        "hidden" => "Hidden",
        "spacing" => "Character spacing",
        "scale" => "Scale",
        "position" => "Raised/lowered",
        "outline" => "Outline",
        "shadow" => "Shadow",
        "emboss" => "Emboss",
        "engrave" => "Engrave",
        "kern" => "Kerning for fonts",
        "emphasis" => "Emphasis mark",
        "ligatures" => "Ligatures",
        "snapToGrid" => "Snap to grid",
        "symFont" => "Symbol font",
        "border" => "Character border",
        "webHidden" => "Hidden in web view",
        "noProof" => "Don't check spelling or grammar",
        "rtl" => "Right-to-left text",
        "cs" => "Complex script",
        "langBidi" => "Complex-script language",
        "langEa" => "East Asian language",
        "fontEaTheme" => "East Asian theme font",
        "eastAsianLayout" => "East Asian typography",
        "textEffects" => "Text effects",
        "link" => "Linked style",
        "align" => "Alignment",
        "indentLeft" => "Left indent",
        "indentRight" => "Right indent",
        "indentFirst" => "First line",
        "indentLeftChars" => "Left indent (characters)",
        "indentRightChars" => "Right indent (characters)",
        "indentFirstChars" => "First line (characters)",
        "spaceBeforeLines" => "Space before (lines)",
        "spaceAfterLines" => "Space after (lines)",
        "spaceBeforeAuto" => "Automatic space before",
        "spaceAfterAuto" => "Automatic space after",
        "adjustRightIndent" => "Adjust right indent for document grid",
        "textDirection" => "Text direction",
        "textAlignment" => "Text alignment",
        "frame" => "Frame",
        "kinsoku" => "Kinsoku line breaking",
        "wordWrap" => "Break Latin words at line end",
        "overflowPunct" => "Hanging punctuation",
        "topLinePunct" => "Compress punctuation at line start",
        "autoSpaceDE" => "Space between East Asian and Latin text",
        "autoSpaceDN" => "Space between East Asian text and numbers",
        "listItem" => "List item level",
        "spaceBefore" => "Space before",
        "spaceAfter" => "Space after",
        "lineSpacing" => "Line spacing",
        "contextualSpacing" => "Don't add space between paragraphs of the same style",
        "mirrorIndents" => "Mirror indents",
        "keepNext" => "Keep with next",
        "keepLines" => "Keep lines together",
        "pageBreakBefore" => "Page break before",
        "widowControl" => "Widow/Orphan control",
        "outlineLevel" => "Outline level",
        "tabs" => "Tabs",
        "borders" => "Borders",
        "suppressHyphens" => "Don't hyphenate",
        "suppressLineNumbers" => "Suppress line numbers",
        "bidi" => "Right-to-left",
        "dropCap" => "Drop cap",
        "dropCapMargin" => "In margin",
        "dropCapDistance" => "Distance from text",
        "dropCapFont" => "Font",
        "style" => "Style",
        "numbering" => "Numbering",
        "lang" => "Language",
        _ => return None,
    })
}

/// "Bold", "Not Italic", "Font: Arial", "Size: 14 pt"…
fn describe(prop: &str, v: &Value) -> String {
    let label = tl!(label_for(prop).unwrap_or(prop));
    let pt = |x: f64| crate::i18n::fmt(tl!("{n} pt"), &[("n", &trim_num(x))]);
    let hex = |c: &Value| -> Option<String> {
        let a = c.as_array()?;
        let ch = |i: usize| a.get(i).and_then(Value::as_u64).unwrap_or(0).min(255);
        Some(format!("#{:02X}{:02X}{:02X}", ch(0), ch(1), ch(2)))
    };
    let value = match (prop, v) {
        (_, Value::Bool(true)) => return label.to_string(),
        (_, Value::Bool(false)) => return crate::i18n::fmt(tl!("Not {name}"), &[("name", label)]),
        ("scale", Value::Number(n)) => format!("{}%", trim_num(n.as_f64().unwrap_or(100.0))),
        ("outlineLevel", Value::Number(n)) => match n.as_u64().unwrap_or(9) {
            l @ 0..=8 => crate::i18n::fmt(tl!("Level {n}"), &[("n", &(l + 1).to_string())]),
            _ => tl!("Body Text").to_string(),
        },
        ("font" | "fontCs" | "fontEa" | "symFont" | "langEa" | "langBidi", Value::String(s)) => s.chars().take(64).collect(),
        ("dropCapFont", Value::String(s)) => s.clone(),
        ("kern", Value::Number(n)) => match n.as_f64().unwrap_or(0.0) {
            x if x > 0.0 => crate::i18n::fmt(tl!("{n} pt and above"), &[("n", &trim_num(x))]),
            _ => tl!("Off").to_string(),
        },
        ("indentLeftChars" | "indentRightChars" | "indentFirstChars", Value::Number(n)) => {
            crate::i18n::fmt(tl!("{n} characters"), &[("n", &trim_num(n.as_f64().unwrap_or(0.0)))])
        }
        ("spaceBeforeLines" | "spaceAfterLines", Value::Number(n)) => {
            crate::i18n::fmt(tl!("{n} lines"), &[("n", &trim_num(n.as_f64().unwrap_or(0.0)))])
        }
        ("listItem", Value::Number(n)) => crate::i18n::fmt(tl!("Level {n}"), &[("n", &(n.as_u64().unwrap_or(0) + 1).to_string())]),
        ("emphasis", Value::String(s)) => tl!(match s.as_str() {
            "dot" => "Dot above",
            "comma" => "Comma above",
            "circle" => "Circle above",
            "underDot" => "Dot below",
            _ => "None",
        })
        .to_string(),
        ("ligatures", Value::Object(o)) => {
            let on = |k: &str| o.get(k).and_then(Value::as_bool).unwrap_or(false);
            let names: Vec<&str> = [
                ("standard", tl!("Standard")),
                ("contextual", tl!("Contextual")),
                ("historical", tl!("Historical")),
                ("discretional", tl!("Discretionary")),
            ]
            .into_iter()
            .filter_map(|(k, name)| on(k).then_some(name))
            .collect();
            if names.is_empty() { tl!("None").to_string() } else { names.join(", ") }
        }
        ("dropCap", Value::Number(n)) => crate::i18n::fmt(tl!("{n} lines"), &[("n", &n.to_string())]),
        (_, Value::Number(n)) => pt(n.as_f64().unwrap_or(0.0)),
        ("align", Value::String(s)) => tl!(match s.as_str() {
            "center" => "Centered",
            "right" => "Right",
            "justify" => "Justified",
            "distribute" => "Distributed",
            _ => "Left",
        })
        .to_string(),
        ("color", Value::String(_)) => tl!("Automatic").to_string(),
        ("color", Value::Object(o)) => o.get("Rgb").and_then(hex).unwrap_or_default(),
        (_, Value::Array(_)) if prop != "tabs" => hex(v).unwrap_or_default(),
        ("lineSpacing", Value::Object(o)) => {
            let x = o.get("value").and_then(Value::as_f64).unwrap_or(1.0);
            match o.get("rule").and_then(Value::as_str) {
                Some("atLeast") => crate::i18n::fmt(tl!("At least {n}"), &[("n", &pt(x))]),
                Some("exactly") => crate::i18n::fmt(tl!("Exactly {n}"), &[("n", &pt(x))]),
                _ => crate::i18n::fmt(tl!("{n} lines"), &[("n", &trim_num(x))]),
            }
        }
        (_, Value::String(s)) => tl!(&camel_words(s)).to_string(),
        _ => return label.to_string(),
    };
    format!("{label}: {value}")
}

/// `1.50` → `1.5`, `12.0` → `12`.
fn trim_num(x: f64) -> String {
    let s = format!("{:.2}", if x.is_finite() { x } else { 0.0 });
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// `dotDash` → `Dot dash` (enum values from the document model).
fn camel_words(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for (i, c) in s.chars().take(64).enumerate() {
        if i == 0 {
            out.extend(c.to_uppercase());
        } else if c.is_uppercase() {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_direct_formatting_preserves_script_specific_font_names() {
        let labels = direct_list(&json!([
            {"prop": "font", "value": "Georgia"},
            {"prop": "fontCs", "value": "Noto Sans Arabic"},
            {"prop": "fontEa", "value": "Noto Sans CJK JP"}
        ]));
        assert_eq!(labels, ["Font: Georgia", "Complex-script font: Noto Sans Arabic", "East Asian font: Noto Sans CJK JP"]);
    }

    #[test]
    fn tracked_style_formatting_balloon_expands_character_and_paragraph_properties() {
        let labels = describe_format_change(
            &[
                json!({"prop": "chr", "value": [{"prop": "bold", "value": true}, {"prop": "font", "value": "Georgia"}]}),
                json!({"prop": "para", "value": [{"prop": "align", "value": "center"}]}),
            ],
            Some("Heading 1"),
        );
        assert_eq!(labels, ["Heading 1 — Character: Bold", "Heading 1 — Character: Font: Georgia", "Heading 1 — Paragraph: Alignment: Centered",]);
    }

    #[test]
    fn tracked_style_formatting_expands_without_a_resolved_style_name_and_keeps_the_cap() {
        let properties: Vec<_> = (0..65).map(|_| json!({"prop": "bold", "value": true})).collect();
        let labels = describe_format_change(&[json!({"prop": "chr", "value": properties})], None);
        assert_eq!(labels.len(), 64);
        assert!(labels.iter().all(|label| label == "Character: Bold"));
    }

    #[test]
    fn ordinary_formatting_balloon_keeps_direct_colour_and_tabs_descriptions() {
        let props = [json!({"prop": "color", "value": [255, 0, 128]}), json!({"prop": "tabs", "value": [{"pos": 36.0, "kind": "left"}]})];
        assert_eq!(describe_format_change(&props, None), ["Font color: #FF0080", "Tabs"]);
    }

    #[test]
    fn symbol_fonts_and_language_tags_are_shown_as_they_are() {
        assert_eq!(one("symFont", json!("Segoe UI Symbol")), "Symbol font: Segoe UI Symbol");
        assert_eq!(one("langEa", json!("ja-JP")), "East Asian language: ja-JP");
        assert_eq!(one("langBidi", json!("ar-SA")), "Complex-script language: ar-SA");
    }

    fn one(prop: &str, value: Value) -> String {
        describe_props(&[json!({"prop": prop, "value": value})]).remove(0)
    }

    #[test]
    fn kerning_has_a_label_and_a_unit_and_never_the_raw_key() {
        let on = one("kern", json!(12.0));
        assert!(on.contains("12") && on.contains("pt") && !on.contains("kern"), "{on}");
        assert_ne!(one("kern", json!(0.0)), on);
    }

    #[test]
    fn character_indents_are_not_shown_in_points() {
        for key in ["indentLeftChars", "indentRightChars", "indentFirstChars"] {
            let s = one(key, json!(1.5));
            assert!(s.contains("1.5") && !s.contains(" pt") && !s.contains("Chars"), "{s}");
        }
    }

    #[test]
    fn emphasis_ligatures_and_snap_to_grid_have_labels() {
        assert_eq!(one("emphasis", json!("underDot")), "Emphasis mark: Dot below");
        assert_eq!(
            one("ligatures", json!({"standard": true, "contextual": false, "historical": false, "discretional": true})),
            "Ligatures: Standard, Discretionary"
        );
        assert_eq!(one("ligatures", json!({})), "Ligatures: None");
        assert_eq!(one("snapToGrid", json!(true)), "Snap to grid");
        assert_eq!(one("snapToGrid", json!(false)), "Not Snap to grid");
    }

    /// The names a type's derived `Deserialize` knows its fields by, which are the keys its serialized form uses.
    fn serialized_field_names<T: serde::de::DeserializeOwned>() -> &'static [&'static str] {
        struct Fields(&'static [&'static str]);
        #[derive(Debug)]
        struct Found;
        impl std::fmt::Display for Found {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("found")
            }
        }
        impl std::error::Error for Found {}
        impl serde::de::Error for Found {
            fn custom<M: std::fmt::Display>(_: M) -> Self {
                Found
            }
        }
        struct Probe<'a>(&'a mut Fields);
        impl<'de> serde::Deserializer<'de> for Probe<'_> {
            type Error = Found;
            fn deserialize_any<V: serde::de::Visitor<'de>>(self, _: V) -> Result<V::Value, Found> {
                Err(Found)
            }
            fn deserialize_struct<V: serde::de::Visitor<'de>>(
                self,
                _: &'static str,
                fields: &'static [&'static str],
                _: V,
            ) -> Result<V::Value, Found> {
                self.0.0 = fields;
                Err(Found)
            }
            serde::forward_to_deserialize_any! {
                bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option unit
                unit_struct newtype_struct seq tuple tuple_struct map enum identifier ignored_any
            }
        }
        let mut fields = Fields(&[]);
        let _ = T::deserialize(Probe(&mut fields));
        fields.0
    }

    #[test]
    fn every_shown_character_and_paragraph_property_has_a_label() {
        use wordcraft_doc::{CharProps, ParaProps};
        // Tracked-change bookkeeping, never listed as a property.
        let never_shown = ["ins", "del", "fmtChange", "numChange"];
        let chr = serialized_field_names::<CharProps>();
        let para = serialized_field_names::<ParaProps>();
        assert!(!chr.is_empty() && !para.is_empty());
        let unlabelled: Vec<_> = chr.iter().chain(para).filter(|k| !never_shown.contains(k) && label_for(k).is_none()).collect();
        assert!(unlabelled.is_empty(), "properties shown under their raw key: {unlabelled:?}");
    }

    #[test]
    fn a_zeroed_character_indent_is_left_out_beside_its_point_indent_only() {
        let list = |items: &[(&str, f64)]| describe_props(&items.iter().map(|(k, v)| json!({"prop": k, "value": v})).collect::<Vec<_>>());
        let both = list(&[("indentLeft", 36.0), ("indentLeftChars", 0.0), ("indentFirst", 18.0), ("indentFirstChars", 0.0)]);
        assert_eq!(both.len(), 2, "{both:?}");
        assert!(both.iter().all(|s| !s.contains("characters")), "{both:?}");
        // Alone, non-zero, or next to a different point indent: it stays.
        assert_eq!(list(&[("indentLeftChars", 0.0)]).len(), 1);
        assert_eq!(list(&[("indentLeft", 36.0), ("indentLeftChars", 2.0)]).len(), 2);
        assert_eq!(list(&[("indentRight", 36.0), ("indentLeftChars", 0.0)]).len(), 2);
    }
}
