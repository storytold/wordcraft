use craft::behavior::{ColumnWidth, IconId};
use craft::menu::ribbon::{RibbonGroup, RibbonRow};
use craft::theme::ControlSize;
use craft::ui::buttons::{Arrangement, Button};
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Divider, Text};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::menu::MenuItem;
use craft::ui::primitives::FacePaint;
use craft::ui::runtime::commands::CommandRef;
use craft::ui::runtime::env::UnitKind;
use craft::ui::style::TypeRole;
use craft::ui::text::NumberField;

use super::arrange::{align_menu, group_menu, rotate_menu, wrap_menu};
use super::common::{menu_button, page_sample, size_menu};
use super::{Ui, WordApp, json};
use crate::undo_marks::apply_edits;

/// The columns of each half of the Paragraph group: a label and its field.
const PARAGRAPH_GRID: [ColumnWidth; 2] = [ColumnWidth::Content; 2];

/// Shows `heading` at the top of the first of the ribbon's three small rows and keeps the rest of that row and the gap
/// under it, so what follows takes the second and third rows and lines up with the small buttons beside it. The room
/// left is measured by how far the heading moved the cursor, not by its response's rect, which isn't the heading's
/// height in every layout pass: sized from the rect, the column measured a caption line taller than the three rows
/// in one pass, and the group, and so the whole ribbon, grew to match.
fn heading_row(ui: &mut Ui, heading: Text) {
    let top = ui.cursor().top();
    heading.show(ui);
    let used = ui.cursor().top() - top;
    ui.add_space((f32::from(super::RIBBON_LOOK.row) + Gap::Tight.points(ui) - used).max(0.0));
}

// Layout › Margins, Orientation, Size and Columns: the caret section's setting is marked, as
// Text Direction's is (#1206).
pub(super) fn margins_items(ui: &mut Ui, app: &mut WordApp) {
    let current = wordcraft_engine::cmd::page::margins_preset_at(&app.session);
    let section = wordcraft_engine::cmd::page::sect(&app.session);
    let (w, h) = (section.page_w, section.page_h);
    for (k, [top, bottom, left, right]) in wordcraft_engine::cmd::page::MARGIN_PRESETS {
        let vertical = app.session.format_length(top);
        let label = match k {
            "normal" => crate::i18n::fmt(tl!("Normal  {size} all"), &[("size", &vertical)]),
            "narrow" => crate::i18n::fmt(tl!("Narrow  {size} all"), &[("size", &vertical)]),
            "moderate" => tl!("Moderate").to_string(),
            "wide" => tl!("Wide").to_string(),
            "mirrored" => tl!("Mirrored").to_string(),
            "office2003" => tl!("Office 2003 Default").to_string(),
            _ => tl!(k).to_string(),
        };
        // Mirrored margins come from the document as well as from the preset (#1181).
        let on = current == Some(k) || (k == "mirrored" && app.session.doc.settings.mirror_margins);
        let mut row = MenuItem::command(CommandRef::with_params("layout.margins", json!({"preset": k})))
            .label(label)
            .radio_mark(on)
            .sample(ThumbAspect::new(2, 1), page_sample(w, h, w.max(h), Some([top, bottom, left + section.gutter, right])));
        if !matches!(k, "normal" | "narrow") {
            let detail = if k == "mirrored" {
                crate::i18n::fmt(
                    tl!("Top and bottom {vertical}, inside {inside}, outside {outside}"),
                    &[("vertical", &vertical), ("inside", &app.session.format_length(left)), ("outside", &app.session.format_length(right))],
                )
            } else {
                crate::i18n::fmt(
                    tl!("Top and bottom {vertical}, left and right {horizontal}"),
                    &[("vertical", &vertical), ("horizontal", &app.session.format_length(left))],
                )
            };
            row = row.detail(detail.clone()).description(detail);
        }
        row.show(ui);
    }
    MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "pageSetup"}))).label(tl!("Custom Margins…")).show(ui);
}

pub(super) fn orientation_items(ui: &mut Ui, app: &mut WordApp) {
    let section = wordcraft_engine::cmd::page::sect(&app.session);
    let (w, h) = (section.page_w, section.page_h);
    for (label, value, landscape) in [("Portrait", "portrait", false), ("Landscape", "landscape", true)] {
        let on = section.landscape == landscape;
        let (w, h) = if on { (w, h) } else { (h, w) };
        MenuItem::command(CommandRef::with_params("layout.orientation", json!({"value": value})))
            .label(tl!(label))
            .radio_mark(on)
            .sample(ThumbAspect::new(2, 1), page_sample(w, h, w.max(h), None))
            .show(ui);
    }
}

pub(super) fn columns_items(ui: &mut Ui, app: &mut WordApp) {
    let current = wordcraft_engine::cmd::page::columns_preset_at(&app.session);
    let rtl = wordcraft_engine::cmd::page::sect(&app.session).rtl;
    for (label, k, widths) in
        [("One", "one", &[1_u8][..]), ("Two", "two", &[1, 1]), ("Three", "three", &[1, 1, 1]), ("Left", "left", &[1, 2]), ("Right", "right", &[2, 1])]
    {
        let params = if matches!(k, "left" | "right") { json!({"preset": k}) } else { json!({"count": widths.len()}) };
        let sample = FacePaint::new(crate::previews::picture_key(&(widths, rtl)), move |cx, slot| {
            let gap = slot.width() / 10.0;
            let unit = (slot.width() - gap * (widths.len() - 1) as f32) / f32::from(widths.iter().sum::<u8>());
            // The first column stands at the right edge of a right-to-left section, as in `column_boxes`.
            let mut start = slot.min;
            for &weight in widths {
                let w = unit * f32::from(weight);
                let x = if rtl { slot.min.x + slot.max.x - start.x - w } else { start.x };
                cx.painter.rect_filled(egui::Rect::from_min_size(egui::pos2(x, start.y), egui::vec2(w, slot.height())), 0.0, cx.ink());
                start.x += w + gap;
            }
        });
        MenuItem::command(CommandRef::with_params("layout.columns", params))
            .label(tl!(label))
            .radio_mark(current == Some(k))
            .sample(ThumbAspect::new(3, 2), sample)
            .show(ui);
    }
    Divider::horizontal().show(ui);
    MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "columns"}))).label(tl!("More Columns…")).show(ui);
}

/// Fills the Layout ribbon tab (Page Setup, Paragraph, Arrange).
pub(super) fn layout(row: &mut RibbonRow<'_>, app: &mut WordApp) {
    row.group(
        RibbonGroup::new("layout.pageSetup", tl!("Page Setup"), IconId::new("wordcraft.more").into()).launcher(CommandRef::new("layout.pageSetup")),
        |ui| {
            // Text Direction works on what the caret is in: table cells, a text box, else the section.
            let dir = wordcraft_engine::cmd::page::text_direction_at(&app.session);
            let stacked =
                |label: &'static str, icon: &'static str| Button::new(tl!(label)).icon(crate::icons::spec(icon)).arrangement(Arrangement::Stacked);
            menu_button(ui, stacked("Text\nDirection", "textDirection"), tl!("Text Direction"), Some("layout.textDirection"), |ui, _| {
                use wordcraft_doc::props::TextDirection;
                for (label, d) in [
                    ("Horizontal", TextDirection::Horizontal),
                    ("Rotate all text 90°", TextDirection::Down),
                    ("Rotate all text 270°", TextDirection::Up),
                ] {
                    MenuItem::command(CommandRef::with_params("layout.textDirection", json!({"value": d.ooxml()})))
                        .label(tl!(label))
                        .radio_mark(dir == d)
                        .show(ui);
                }
            });
            menu_button(ui, stacked("Margins", "margins"), tl!("Margins"), Some("layout.margins"), |ui, _| margins_items(ui, app));
            menu_button(ui, stacked("Orientation", "orientation"), tl!("Orientation"), Some("layout.orientation"), |ui, _| {
                orientation_items(ui, app)
            });
            menu_button(ui, stacked("Size", "size"), tl!("Size"), Some("layout.size"), |ui, _| size_menu(ui, app));
            menu_button(ui, stacked("Columns", "columns"), tl!("Columns"), Some("layout.columns"), |ui, _| columns_items(ui, app));
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                let inline = |label: &'static str, icon: &'static str| Button::new(tl!(label)).icon(crate::icons::spec(icon));
                menu_button(ui, inline("Breaks", "breaks"), tl!("Breaks"), Some("layout.break"), |ui, _| {
                    MenuItem::heading(tl!("Page Breaks")).show(ui);
                    for (l, k) in [("Page", "page"), ("Column", "column"), ("Text Wrapping", "textWrapping")] {
                        MenuItem::command(CommandRef::with_params("layout.break", json!({"kind": k}))).label(tl!(l)).show(ui);
                    }
                    MenuItem::heading(tl!("Section Breaks")).show(ui);
                    for (l, k) in [("Next Page", "nextPage"), ("Continuous", "continuous"), ("Even Page", "evenPage"), ("Odd Page", "oddPage")] {
                        MenuItem::command(CommandRef::with_params("layout.break", json!({"kind": k}))).label(tl!(l)).show(ui);
                    }
                });
                menu_button(ui, inline("Line Numbers", "lineNumbers"), tl!("Line Numbers"), Some("layout.lineNumbers"), |ui, _| {
                    for (l, v) in [
                        ("None", "none"),
                        ("Continuous", "continuous"),
                        ("Restart Each Page", "restartPage"),
                        ("Restart Each Section", "restartSection"),
                    ] {
                        MenuItem::command(CommandRef::with_params("layout.lineNumbers", json!({"value": v}))).label(tl!(l)).show(ui);
                    }
                    Divider::horizontal().show(ui);
                    MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "lineNumbers"})))
                        .label(tl!("Line Numbering Options…"))
                        .show(ui);
                });
                let hy = app.session.doc.settings.auto_hyphenation;
                menu_button(ui, inline("Hyphenation", "hyphenation"), tl!("Hyphenation"), Some("layout.hyphenation"), |ui, _| {
                    MenuItem::command(CommandRef::with_params("layout.hyphenation", json!({"value": true})))
                        .label(tl!("Automatic"))
                        .radio_mark(hy)
                        .show(ui);
                    MenuItem::command(CommandRef::with_params("layout.hyphenation", json!({"value": false})))
                        .label(tl!("None"))
                        .radio_mark(!hy)
                        .show(ui);
                    MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "manualHyphenation"}))).label(tl!("Manual…")).show(ui);
                    Divider::horizontal().show(ui);
                    MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "hyphenation"})))
                        .label(tl!("Hyphenation Options…"))
                        .show(ui);
                });
            });
            Button::command(CommandRef::new("layout.fitOnePage"))
                .label(tl!("Fit\nOne Page"))
                .icon(IconId::new("fitOnePage"))
                .arrangement(Arrangement::Stacked)
                .show(ui);
        },
    );
    row.group(
        RibbonGroup::new("layout.paragraph", tl!("Paragraph"), IconId::new("alignLeft").into()).launcher(CommandRef::new("para.dialog")),
        |ui| {
            if app.session.doc.para_at(&app.session.sel.focus).is_none() {
                return;
            }
            let rp = wordcraft_engine::cmd::para::selection_para(&app.session);
            let lengths = crate::options::lengths(app.session.units());
            let mut left = Some(f64::from(rp.indent_left));
            let mut right = Some(f64::from(rp.indent_right));
            let mut before = Some(f64::from(rp.space_before));
            let mut after = Some(f64::from(rp.space_after));
            let caption = |label: &'static str| Text::new(tl!(label)).role(TypeRole::Caption);
            // `clamp_display(false)`: a value outside a field's range is shown as it is, not clamped and applied, so
            // switching to this tab edits nothing (#3943). A typed or stepped value is still range-limited.
            // As the old ribbon: two columns of small fields (a header over each label column), labels close to their
            // fields, rows close together, and a wider gap before the Spacing column. Indents show two decimals ("0.00").
            // Each header takes the first of the ribbon's three small rows and the fields, as tall as the small
            // buttons, the other two, so they line up with the small buttons beside them (`heading_row`).
            Row::new().gap(Gap::Section).show(ui, |ui, _| {
                Stack::new().gap(Gap::None).show(ui, |ui, _| {
                    heading_row(ui, caption("Indent"));
                    Grid::new(&PARAGRAPH_GRID).gap(Gap::Tight).show(ui, |ui, _| {
                        caption("Left:").show(ui);
                        let field = NumberField::length(tl!("Left"), Bind::bound(&mut left), lengths)
                            .range(-792.0..=1584.0)
                            .clamp_display(false)
                            .fixed_decimals(2);
                        let out = field.size(ControlSize::Md).show(ui);
                        apply_edits(app, out.edit.events, |app, v: Option<f64>| {
                            if let Some(pt) = v {
                                let _ = app.run("para.indents", json!({"left": pt}));
                            }
                        });
                        caption("Right:").show(ui);
                        let field = NumberField::length(tl!("Right"), Bind::bound(&mut right), lengths)
                            .range(-792.0..=1584.0)
                            .clamp_display(false)
                            .fixed_decimals(2);
                        let out = field.size(ControlSize::Md).show(ui);
                        apply_edits(app, out.edit.events, |app, v: Option<f64>| {
                            if let Some(pt) = v {
                                let _ = app.run("para.indents", json!({"right": pt}));
                            }
                        });
                    });
                });
                Stack::new().gap(Gap::None).show(ui, |ui, _| {
                    heading_row(ui, caption("Spacing"));
                    Grid::new(&PARAGRAPH_GRID).gap(Gap::Tight).show(ui, |ui, _| {
                        caption("Before:").show(ui);
                        let field = NumberField::new(tl!("Before"), Bind::bound(&mut before))
                            .unit_kind(UnitKind::Points)
                            .range(0.0..=1584.0)
                            .clamp_display(false);
                        let out = field.size(ControlSize::Md).show(ui);
                        apply_edits(app, out.edit.events, |app, v: Option<f64>| {
                            if let Some(pt) = v {
                                let _ = app.run("para.spacing", json!({"before": pt}));
                            }
                        });
                        caption("After:").show(ui);
                        let field = NumberField::new(tl!("After"), Bind::bound(&mut after))
                            .unit_kind(UnitKind::Points)
                            .range(0.0..=1584.0)
                            .clamp_display(false);
                        let out = field.size(ControlSize::Md).show(ui);
                        apply_edits(app, out.edit.events, |app, v: Option<f64>| {
                            if let Some(pt) = v {
                                let _ = app.run("para.spacing", json!({"after": pt}));
                            }
                        });
                    });
                });
            });
        },
    );
    row.group(RibbonGroup::new("layout.arrange", tl!("Arrange"), IconId::new("wordcraft.more").into()), |ui| {
        Button::command(CommandRef::new("arrange.position")).icon(IconId::new("position")).arrangement(Arrangement::Stacked).show(ui);
        wrap_menu(ui, app);
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            Button::command(CommandRef::new("arrange.bringForward")).icon(IconId::new("bringForward")).show(ui);
            Button::command(CommandRef::new("arrange.sendBackward")).icon(IconId::new("sendBackward")).show(ui);
            Button::command(CommandRef::new("arrange.selectionPane")).icon(IconId::new("selectionPane")).show(ui);
        });
        // Align, Group and Rotate show their icons alone, as the old ribbon showed them.
        super::common::icon_only(ui, |ui| {
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                align_menu(ui);
                group_menu(ui, app);
                rotate_menu(ui);
            });
        });
    });
}
