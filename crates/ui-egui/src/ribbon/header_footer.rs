use craft::behavior::{ColumnWidth, IconId};
use craft::keymap::CommandRef;
use craft::menu::ribbon::{RibbonGroup, RibbonRow};
use craft::theme::ControlSize;
use craft::ui::buttons::{Arrangement, Button, ToggleButton};
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Divider, Text};
use craft::ui::layout_components::{Grid, Stack};
use craft::ui::menu::MenuItem;
use craft::ui::style::TypeRole;
use craft::ui::text::NumberField;

use super::common::menu_button;
use super::insert::{header_footer_menus, quick_parts_items};
use super::{WordApp, json};
use crate::undo_marks::apply_edits;

/// The columns of the Position group: a label and its distance field.
const POSITION_GRID: [ColumnWidth; 2] = [ColumnWidth::Content; 2];

/// Whether the caret's page shows an earlier section's header (footer): the section has none
/// of its own in the slot the page uses, and the shown story is not one of this section's own
/// parts (e.g. an even page falling back to this section's own default header/footer).
fn hf_linked(app: &mut WordApp, footer: bool) -> bool {
    use wordcraft_layout::HfSlot;
    let layout = app.session.layout();
    let s = &app.session;
    let Some(pg) = wordcraft_engine::cmd::page::hf_page(s).and_then(|page| layout.pages.get(page)) else {
        return false;
    };
    if pg.section == 0 {
        return false;
    }
    let Some((_, sp)) = s.doc.sections().get(pg.section).copied() else { return false };
    let set = if footer { sp.footers } else { sp.headers };
    let own = match pg.hf_slot {
        HfSlot::Default => set.default,
        HfSlot::First => set.first,
        HfSlot::Even => set.even,
    };
    if own.is_some() {
        return false;
    }
    let shown = if footer { pg.footer_story } else { pg.header_story };
    !shown.is_some_and(|id| [set.default, set.first, set.even].contains(&Some(id)))
}

/// The Header & Footer contextual tab, shown while the caret is in a header or footer (or a text
/// box anchored in one): Header & Footer, Insert, Navigation, Options, Position and Close groups.
pub(super) fn header_footer(row: &mut RibbonRow<'_>, app: &mut WordApp) {
    let _ = app.session.layout();
    let sect = wordcraft_engine::cmd::page::sect(&app.session);
    let footer = wordcraft_engine::cmd::page::hf_part(&app.session).is_some_and(|(_, header)| !header);
    let linked = hf_linked(app, footer);
    let even_odd = app.session.doc.settings.even_odd_headers;

    row.group(RibbonGroup::new("hf.headerFooter", tl!("Header & Footer").to_string(), IconId::new("header").into()), |ui| {
        header_footer_menus(ui, app);
    });

    row.group(RibbonGroup::new("hf.insert", tl!("Insert").to_string(), IconId::new("dateTime").into()), |ui| {
        Button::command(CommandRef::with_params("ui.dialog", json!({"name": "dateTime"})))
            .label(tl!("Date & Time").to_string())
            .icon(IconId::new("dateTime"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
        menu_button(
            ui,
            Button::new(tl!("Document Information").to_string())
                .icon(IconId::new("wordcraft.file"))
                .tooltip(tl!("Document Information").to_string())
                .arrangement(Arrangement::Stacked),
            tl!("Document Information"),
            Some("insert.docProperty"),
            |ui, _| {
                for (label, name) in [
                    ("Author", "author"),
                    ("Title", "title"),
                    ("Subject", "subject"),
                    ("Keywords", "keywords"),
                    ("Comments", "comments"),
                    ("Category", "category"),
                ] {
                    MenuItem::command(CommandRef::with_params("insert.docProperty", json!({"name": name}))).label(tl!(label)).show(ui);
                }
                Divider::horizontal().show(ui);
                MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "field"}))).label(tl!("Field…")).show(ui);
            },
        );
        menu_button(
            ui,
            Button::new(tl!("Quick Parts").to_string())
                .icon(IconId::new("quickParts"))
                .tooltip(tl!("Quick Parts").to_string())
                .arrangement(Arrangement::Stacked),
            tl!("Quick Parts"),
            Some("insert.quickParts"),
            |ui, _| quick_parts_items(ui, app),
        );
        Button::command(CommandRef::with_params("insert.picture", json!({})))
            .label(tl!("Pictures").to_string())
            .icon(IconId::new("picture"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });

    row.group(RibbonGroup::new("hf.navigation", tl!("Navigation").to_string(), IconId::new("header").into()), |ui| {
        Button::command(CommandRef::new("insert.editHeader"))
            .label(tl!("Edit Header").to_string())
            .icon(IconId::new("header"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
        Button::command(CommandRef::new("insert.editFooter"))
            .label(tl!("Edit Footer").to_string())
            .icon(IconId::new("footer"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            Button::command(CommandRef::new("hf.previous"))
                .label(tl!("Previous").to_string())
                .icon(IconId::new("chevronUp"))
                .tooltip(tl!("Previous Section").to_string())
                .show(ui);
            Button::command(CommandRef::new("hf.next"))
                .label(tl!("Next").to_string())
                .icon(IconId::new("chevronDown"))
                .tooltip(tl!("Next Section").to_string())
                .show(ui);
            ToggleButton::command(CommandRef::with_params("layout.linkToPrevious", json!({ "value": !linked })))
                .label(tl!("Link to Previous").to_string())
                .icon(IconId::new("wordcraft.link"))
                .selected(linked)
                .show(ui);
        });
    });

    row.group(RibbonGroup::new("hf.options", tl!("Options").to_string(), IconId::new("margins").into()), |ui| {
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            let out = Checkbox::new(Bind::given(sect.title_page)).label(tl!("Different First Page").to_string()).show(ui);
            if let Some(&value) = out.events.committed() {
                let _ = app.run("layout.differentFirstPage", json!({ "value": value }));
            }
            let out = Checkbox::new(Bind::given(even_odd)).label(tl!("Different Odd & Even Pages").to_string()).show(ui);
            if let Some(&value) = out.events.committed() {
                let _ = app.run("layout.differentOddEven", json!({ "value": value }));
            }
        });
    });

    row.group(RibbonGroup::new("hf.position", tl!("Position").to_string(), IconId::new("margins").into()), |ui| {
        let lengths = crate::options::lengths(app.session.units());
        let max_pos = f64::from((sect.page_h * 0.5).max(0.0));
        let mut header_dist = Some(f64::from(sect.header));
        let mut footer_dist = Some(f64::from(sect.footer));
        let caption = |label: &'static str| Text::new(tl!(label)).role(TypeRole::Caption);
        Grid::new(&POSITION_GRID).gap(Gap::Tight).show(ui, |ui, _| {
            caption("Top:").show(ui);
            let out = NumberField::length(tl!("Top").to_string(), Bind::bound(&mut header_dist), lengths)
                .range(0.0..=max_pos)
                .fixed_decimals(2)
                .size(ControlSize::Md)
                .show(ui);
            apply_edits(app, out.edit.events, |app, v: Option<f64>| {
                if let Some(pt) = v {
                    let _ = app.run("hf.position", json!({ "header": pt }));
                }
            });
            caption("Bottom:").show(ui);
            let out = NumberField::length(tl!("Bottom").to_string(), Bind::bound(&mut footer_dist), lengths)
                .range(0.0..=max_pos)
                .fixed_decimals(2)
                .size(ControlSize::Md)
                .show(ui);
            apply_edits(app, out.edit.events, |app, v: Option<f64>| {
                if let Some(pt) = v {
                    let _ = app.run("hf.position", json!({ "footer": pt }));
                }
            });
        });
    });

    row.group(RibbonGroup::new("hf.close", tl!("Close").to_string(), IconId::new("wordcraft.close").into()), |ui| {
        Button::command(CommandRef::new("insert.closeHeader"))
            .label(tl!("Close Header and Footer").to_string())
            .icon(IconId::new("wordcraft.close"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });
}
