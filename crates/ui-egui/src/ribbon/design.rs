use super::common::menu_button;
use super::{WordApp, json};
use crate::colors::Target;
use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::menu::{RibbonGroup, RibbonRow};
use craft::ui::buttons::{Arrangement, Button};
use craft::ui::contract::{Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::Divider;
use craft::ui::layout_components::Stack;
use craft::ui::menu::MenuItem;

pub(super) fn design(row: &mut RibbonRow<'_>, app: &mut WordApp) {
    row.group(RibbonGroup::new("Themes", crate::tl!("Themes"), IconId::new("themes").into()), |ui| {
        menu_button(
            ui,
            Button::new(crate::tl!("Themes")).icon(IconId::new("themes")).tooltip(crate::tl!("Themes")).arrangement(Arrangement::Stacked),
            crate::tl!("Themes"),
            Some("design.theme"),
            |ui, _| {
                for (name, ..) in wordcraft_engine::cmd::design::THEMES {
                    MenuItem::command(CommandRef::with_params("design.theme", json!({"name": name}))).label(crate::tl!(name)).show(ui);
                }
            },
        );
    });
    row.group(RibbonGroup::new("Document Formatting", crate::tl!("Document Formatting"), IconId::new("colors").into()), |ui| {
        super::galleries::style_sets(ui, app);
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            menu_button(
                ui,
                Button::new(crate::tl!("Colors")).icon(IconId::new("colors")).tooltip(crate::tl!("Theme Colors")),
                crate::tl!("Theme Colors"),
                Some("design.themeColors"),
                |ui, _| {
                    for (name, ..) in wordcraft_engine::cmd::design::THEMES {
                        MenuItem::command(CommandRef::with_params("design.themeColors", json!({"name": name}))).label(crate::tl!(name)).show(ui);
                    }
                },
            );
            menu_button(
                ui,
                Button::new(crate::tl!("Fonts")).icon(crate::icons::spec("fonts")).tooltip(crate::tl!("Theme Fonts")),
                crate::tl!("Theme Fonts"),
                Some("design.themeFonts"),
                |ui, _| {
                    for (name, h, b, _) in wordcraft_engine::cmd::design::THEMES {
                        let label = format!("{}: {h} / {b}", crate::tl!(name));
                        MenuItem::command(CommandRef::with_params("design.themeFonts", json!({"heading": h, "body": b}))).label(label).show(ui);
                    }
                },
            );
        });
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            menu_button(
                ui,
                Button::new(crate::tl!("Paragraph Spacing")).icon(IconId::new("paraSpacing")).tooltip(crate::tl!("Paragraph Spacing")),
                crate::tl!("Paragraph Spacing"),
                Some("design.paragraphSpacing"),
                |ui, _| {
                    MenuItem::heading(crate::tl!("Built-in Presets")).show(ui);
                    for (l, v) in [
                        ("Default", "default"),
                        ("No Paragraph Space", "none"),
                        ("Compact", "compact"),
                        ("Tight", "tight"),
                        ("Open", "open"),
                        ("Relaxed", "relaxed"),
                        ("Double", "double"),
                    ] {
                        // "Open" here is roomy spacing, not the file verb: only a `spacing` row
                        // translates it, else it stays English.
                        let label = if l == "Open" { crate::i18n::get("spacing", l).unwrap_or(l) } else { crate::tl!(l) };
                        spacing_preset(ui, label, v);
                    }
                },
            );
            Button::command(CommandRef::with_params("design.effects", json!({})))
                .label(crate::tl!("Effects"))
                .icon(IconId::new("effectsDesign"))
                .show(ui);
            // Asks first, as Word does; `design.setDefault` itself never asks (#4237).
            Button::command(CommandRef::with_params("ui.dialog", json!({"name": "designSetDefault"})))
                .label(crate::tl!("Set as Default"))
                .icon(IconId::new("setDefault"))
                .show(ui);
        });
    });
    row.group(RibbonGroup::new("Page Background", crate::tl!("Page Background"), IconId::new("pageColor").into()), |ui| {
        menu_button(
            ui,
            Button::new(crate::tl!("Watermark"))
                .icon(crate::icons::spec("watermark"))
                .tooltip(crate::tl!("Watermark"))
                .arrangement(Arrangement::Stacked),
            crate::tl!("Watermark"),
            Some("design.watermark"),
            |ui, _| {
                for w in ["DRAFT", "CONFIDENTIAL", "DO NOT COPY", "SAMPLE", "ASAP", "URGENT"] {
                    MenuItem::command(CommandRef::with_params("design.watermark", json!({"text": w}))).label(crate::tl!(w)).show(ui);
                }
                Divider::horizontal().show(ui);
                MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "watermark"}))).label(crate::tl!("Custom Watermark…")).show(ui);
                MenuItem::command(CommandRef::with_params("design.watermark", json!({"remove": true})))
                    .label(crate::tl!("Remove Watermark"))
                    .show(ui);
            },
        );
        menu_button(
            ui,
            Button::new(crate::tl!("Page\nColor")).icon(IconId::new("pageColor")).tooltip(crate::tl!("Page Color")).arrangement(Arrangement::Stacked),
            crate::tl!("Page Color"),
            Some("design.pageColor"),
            |ui, _| {
                MenuItem::command(CommandRef::with_params("design.pageColor", json!({"color": null}))).label(crate::tl!("No Color")).show(ui);
                let _ = crate::colors::menu(ui, app, Target::cmd("design.pageColor"));
            },
        );
        Button::command(CommandRef::with_params("design.pageBorders", json!({})))
            .label(crate::tl!("Page\nBorders"))
            .icon(IconId::new("pageBorders"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });
}

fn spacing_preset(ui: &mut egui::Ui, label: &'static str, value: &str) {
    use craft::ui::list::ThumbAspect;
    use craft::ui::primitives::FacePaint;

    let (_, after, line) = wordcraft_engine::cmd::design::paragraph_spacing(value);
    let detail =
        crate::i18n::fmt(crate::tl!("{line}× line spacing, {after} pt after"), &[("line", &line.to_string()), ("after", &after.to_string())]);

    // Draw two two-line paragraphs on a common scale. At a nominal 10 pt line height,
    // even Double (three double advances and 8 pt after) fits in eight advances.
    let key = (u64::from(after.to_bits()) << 32) | u64::from(line.to_bits());
    let sample = FacePaint::new(key, move |cx, rect| {
        let single = rect.height() / 8.0;
        let step = line * single;
        let gap = after * single / 10.0;
        let top = rect.center().y - (3.0 * step + gap) / 2.0;
        let pixel = 1.0 / cx.painter.ctx().pixels_per_point();
        let stroke = egui::Stroke::new((single * 0.5).max(pixel), cx.ink());
        for y in [top, top + 2.0 * step + gap] {
            cx.painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)], stroke);
            let end = rect.left() + rect.width() * 0.65;
            cx.painter.line_segment([egui::pos2(rect.left(), y + step), egui::pos2(end, y + step)], stroke);
        }
    });
    MenuItem::command(CommandRef::with_params("design.paragraphSpacing", json!({"value": value})))
        .label(label)
        .detail(detail.clone())
        .description(detail.clone())
        .tooltip(detail)
        .sample(ThumbAspect::new(2, 1), sample)
        .show(ui);
}
