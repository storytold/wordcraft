use craft::behavior::{Codec, ColumnWidth, EditEvent, EditEvents, IconId, Mixed, NumberCodec};
use craft::keymap::CommandRef;
use craft::menu::ribbon::{RibbonGroup, RibbonRow};
use craft::theme::ControlSize;
use craft::ui::buttons::{Arrangement, Button, IconButton, ToggleButton};
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::Text;
use craft::ui::layout::{GridFit, empty_cell};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::menu::MenuItem;
use craft::ui::runtime::env::{Env, LengthUnits};
use craft::ui::style::TypeRole;
use craft::ui::text::NumberField;

use super::common::menu_button;
use super::{Ui, WordApp, json};
use crate::colors::{Remember, Target};
use crate::table_pen::TableTool;
use crate::undo_marks::apply_edits;

/// The row height and column width a Cell Size field accepts, in points (0.02 to 22 inches).
const CELL_SIZE_RANGE: std::ops::RangeInclusive<f64> = 1.44..=1584.0;

/// Two checkbox columns separated by two empty gutter cells: `Grid::gap` sets both axes, so the
/// empty gutter widens the column gap to `3 * Gap::Tight` (at least `Gap::Stack`) while keeping
/// rows `Gap::Tight` apart inside the ribbon group.
const TABLE_STYLE_OPTION_COLUMNS: [ColumnWidth; 4] = [ColumnWidth::Content; 4];

pub(super) fn table_design(row: &mut RibbonRow<'_>, app: &mut WordApp) {
    let look = app.session.sel.focus.path.cell().and_then(|(tp, _, _)| app.session.doc.table(app.session.sel.focus.story, &tp).map(|t| t.props.look));
    if let Some(l) = look {
        // Row-major pairs, so Tab runs Header Row, First Column, Total Row, Last Column, Banded Rows, Banded Columns.
        let options = [
            ("Header Row", "headerRow", l.header_row),
            ("First Column", "firstColumn", l.first_column),
            ("Total Row", "totalRow", l.total_row),
            ("Last Column", "lastColumn", l.last_column),
            ("Banded Rows", "bandedRows", l.banded_rows),
            ("Banded Columns", "bandedColumns", l.banded_columns),
        ];
        row.group(RibbonGroup::new("tableStyleOptions", tl!("Table Style Options").to_string(), IconId::new("tableStyleOptions").into()), |ui| {
            Grid::new(&TABLE_STYLE_OPTION_COLUMNS).fit(GridFit::Fixed).gap(Gap::Tight).show(ui, |ui, _| {
                for (index, (label, key, value)) in options.into_iter().enumerate() {
                    if index % 2 == 1 {
                        empty_cell(ui);
                        empty_cell(ui);
                    }
                    let out = Checkbox::new(Bind::given(value)).label(tl!(label).to_string()).show(ui);
                    apply_edits(app, out.events, |app, v| {
                        let _ = app.run("table.look", json!({ key: v }));
                    });
                }
            });
        });
    }
    let current = look.and_then(|_| {
        let (tp, _, _) = app.session.sel.focus.path.cell()?;
        let id = app.session.doc.table(app.session.sel.focus.story, &tp)?.props.style.clone()?;
        app.session
            .doc
            .styles
            .get(&id)
            .filter(|st| st.kind == wordcraft_doc::StyleKind::Table)
            .map(wordcraft_engine::cmd::table_style::is_builtin_table_style)
    });
    let can_modify = current.is_some();
    // Built-in table styles can't be deleted.
    let can_delete = current == Some(false);
    row.group(RibbonGroup::new("tableStyles", tl!("Table Styles").to_string(), IconId::new("tableStyles").into()), |ui| {
        super::galleries::table_styles(ui, app);
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            let _ = menu_button(
                ui,
                Button::new(tl!("Styles").to_string()).icon(crate::icons::spec("styles")),
                tl!("Styles").to_string(),
                Some("table.style"),
                |ui, _| {
                    MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "newTableStyle"})))
                        .label(tl!("New Table Style…").to_string())
                        .show(ui);
                    MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "modifyTableStyle"})))
                        .label(tl!("Modify Table Style…").to_string())
                        .enabled(can_modify)
                        .show(ui);
                    MenuItem::command(CommandRef::with_params("table.deleteStyle", json!({})))
                        .label(tl!("Delete Table Style").to_string())
                        .enabled(can_delete)
                        .show(ui);
                },
            );
            let _ = crate::colors::shading_split(ui, app, tl!("Shading").to_string(), Target::cmd("table.shading").remember(Remember::Shading));
        });
    });
    row.group(RibbonGroup::new("borders", tl!("Borders").to_string(), IconId::new("borders").into()), |ui| {
        let face = Button::new(tl!("Borders").to_string()).icon(IconId::new("borders")).arrangement(Arrangement::Stacked);
        let _ = menu_button(ui, face, tl!("Borders").to_string(), Some("table.borders"), |ui, _| {
            for (label, kind) in [
                ("All Borders", "all"),
                ("Outside Borders", "outside"),
                ("Inside Borders", "inside"),
                ("No Border", "none"),
                ("Top Border", "top"),
                ("Bottom Border", "bottom"),
            ] {
                MenuItem::command(CommandRef::with_params("table.borders", json!({"kind": kind}))).label(tl!(label).to_string()).show(ui);
            }
        });
        Button::command(CommandRef::new("table.borderPainter"))
            .label(tl!("Border\nPainter").to_string())
            .icon(IconId::new("borderPainter"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });
}

/// Table Layout › Cell Size: edit the caret cell's row height and starting grid column width. An
/// automatic row shows the height its text gives it. A drag is one undo step.
fn cell_size_boxes(ui: &mut Ui, app: &mut WordApp) {
    let story = app.session.sel.focus.story;
    let Some((tp, r, c)) = app.session.sel.focus.path.cell() else { return };
    let Some(t) = app.session.doc.table(story, &tp) else { return };
    let row = t.rows.get(r).map(|x| x.props.clone()).unwrap_or_default();
    let column_w = t.grid.get(t.grid_col(r, c)).copied();
    let w0 = column_w
        .or_else(|| {
            app.session.layout().pages.iter().flat_map(|pg| pg.items.iter()).find_map(|it| match it {
                wordcraft_layout::Placed::Cell { rect, table, row, cell, story: st, .. }
                    if *table == tp && *row == r && *cell == c && *st == story =>
                {
                    Some(rect.w)
                }
                _ => None,
            })
        })
        .unwrap_or(0.0);
    // The row's own height: a vertically merged cell's box spans several rows, so take the
    // shortest box in this row.
    let row_h = app
        .session
        .layout()
        .pages
        .iter()
        .flat_map(|pg| pg.items.iter())
        .filter_map(|it| match it {
            wordcraft_layout::Placed::Cell { rect, table, row, story: st, .. } if *table == tp && *row == r && *st == story => Some(rect.h),
            _ => None,
        })
        .reduce(f32::min);
    let h0 = row.height.or(row_h).unwrap_or(0.0);
    let exact = row.height_rule == wordcraft_doc::props::HeightRule::Exact;
    let units = crate::options::lengths(app.session.units());
    // As the old ribbon and Layout › Paragraph: a visible label beside each field, two decimals ("0.20"). The fields are
    // as tall as the small buttons, so their rows line up with Distribute Rows and Distribute Columns beside them.
    let caption = |label: &'static str| Text::new(tl!(label)).role(TypeRole::Caption);
    let edit_field = |ui: &mut Ui, app: &WordApp, label: String, value: f32, units: LengthUnits| -> EditEvents<Option<f64>> {
        let env_units = Env::of(ui).units();
        let scale = env_units.length_scale(units).unwrap_or(1.0);
        let codec = NumberCodec::new(env_units.length_reader(units), 2).fixed();
        let out = NumberField::length(label, Bind::given(Some(f64::from(value))), units)
            .range(CELL_SIZE_RANGE)
            // A width or height outside the range is shown as it is: showing the tab edits nothing (#3943).
            .clamp_display(false)
            .edit_target((&app.session.sel.anchor, &app.session.sel.focus))
            .codec(codec.clone())
            .commit_typed(true)
            .size(ControlSize::Md)
            .show(ui);
        // Re-entering the shown value must preserve the underlying measurement and an Auto row's rule. A typed draft
        // commits in whatever pass something ends the edit (Enter, Tab, a click or a shortcut elsewhere), so the pass
        // does not tell. A one-step value is a typed draft unless a step caused it: an arrow or page key, an assistive
        // technology step or a press on the field's chevrons. A wheel or scrub step arrives as a gesture's commit,
        // which only the Enter or focus-loss pass can turn back.
        let field = out.edit.response.rect;
        let stepped = ui.ctx().input(|i| {
            i.events.iter().any(|event| match event {
                egui::Event::Key { key, pressed: true, .. } => {
                    matches!(key, egui::Key::ArrowUp | egui::Key::ArrowDown | egui::Key::PageUp | egui::Key::PageDown)
                }
                egui::Event::AccessKitActionRequest(request) => {
                    matches!(request.action, egui::accesskit::Action::Increment | egui::accesskit::Action::Decrement)
                }
                _ => false,
            }) || (i.pointer.primary_down() && i.pointer.interact_pos().is_some_and(|at| field.contains(at)))
        });
        let typed = out.edit.submitted || out.edit.text_lost_focus;
        let unchanged = |before: Option<f64>, after: Option<f64>| {
            let stored = |v: Option<f64>| v.map(|v| v as f32);
            let shown = before.map(|v| v * scale);
            stored(before) == stored(after) || codec.parse(&codec.format(&shown), &shown).is_ok_and(|v| stored(v.map(|v| v / scale)) == stored(after))
        };
        out.edit
            .events
            .into_iter()
            .filter_map(|event| match event {
                EditEvent::Set { before: Mixed::Same(before), after, .. } if !stepped && unchanged(before, after) => None,
                EditEvent::Commit { id, before: Mixed::Same(before), after, .. } if typed && unchanged(before, after) => {
                    Some(EditEvent::commit(id, Mixed::Same(before), before))
                }
                _ => Some(event),
            })
            .collect()
    };
    Grid::new(&[ColumnWidth::Content; 2]).gap(Gap::Tight).show(ui, |ui, _| {
        caption("Height:").show(ui);
        let events = edit_field(ui, app, tl!("Height:").to_string(), h0, units);
        apply_edits(app, events, |app, v| {
            if let Some(h) = v {
                let _ = app.run("table.rowHeight", json!({"height": h, "rule": if exact { "exact" } else { "atLeast" }}));
            }
        });
        caption("Width:").show(ui);
        let events = edit_field(ui, app, tl!("Width:").to_string(), w0, units);
        apply_edits(app, events, |app, v| {
            if let Some(w) = v {
                let _ = app.run("table.columnWidth", json!({"width": w}));
            }
        });
    });
}

pub(super) fn table_layout(row: &mut RibbonRow<'_>, app: &mut WordApp) {
    row.group(RibbonGroup::new("table", tl!("Table").to_string(), IconId::new("table").into()), |ui| {
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            let _ = menu_button(
                ui,
                Button::new(tl!("Select").to_string()).icon(IconId::new("selectTable")),
                tl!("Select").to_string(),
                Some("table.selectTable"),
                |ui, _| {
                    for (label, id) in [
                        ("Select Cell", "table.selectCell"),
                        ("Select Column", "table.selectColumn"),
                        ("Select Row", "table.selectRow"),
                        ("Select Table", "table.selectTable"),
                    ] {
                        MenuItem::command(CommandRef::new(id)).label(tl!(label).to_string()).show(ui);
                    }
                    MenuItem::command(CommandRef::with_params("select.all", json!({"whole": false})))
                        .label(tl!("Expand Selection").to_string())
                        .show(ui);
                },
            );
            ToggleButton::command(CommandRef::new("table.viewGridlines"))
                .label(tl!("View Gridlines").to_string())
                .icon(IconId::new("gridlines"))
                .selected(app.session.view.table_gridlines)
                .show(ui);
            Button::command(CommandRef::new("table.properties")).label(tl!("Properties").to_string()).icon(IconId::new("properties")).show(ui);
        });
    });
    row.group(RibbonGroup::new("draw", tl!("Draw").to_string(), IconId::new("drawTable").into()), |ui| {
        ToggleButton::command(CommandRef::new("table.draw"))
            .label(tl!("Draw\nTable").to_string())
            .icon(IconId::new("drawTable"))
            .arrangement(Arrangement::Stacked)
            .selected(app.canvas.table_tool == Some(TableTool::Draw))
            .show(ui);
        ToggleButton::command(CommandRef::new("table.eraser"))
            .label(tl!("Eraser").to_string())
            .icon(IconId::new("wordcraft.eraser"))
            .arrangement(Arrangement::Stacked)
            .selected(app.canvas.table_tool == Some(TableTool::Erase))
            .show(ui);
    });
    row.group(RibbonGroup::new("rowsColumns", tl!("Rows & Columns").to_string(), IconId::new("insertAbove").into()), |ui| {
        let face = Button::new(tl!("Delete").to_string()).icon(IconId::new("deleteTable")).arrangement(Arrangement::Stacked);
        let _ = menu_button(ui, face, tl!("Delete").to_string(), Some("table.deleteTable"), |ui, _| {
            for (label, id) in [
                ("Delete Cells", "table.deleteCells"),
                ("Delete Columns", "table.deleteColumn"),
                ("Delete Rows", "table.deleteRow"),
                ("Delete Table", "table.deleteTable"),
            ] {
                MenuItem::command(CommandRef::new(id)).label(tl!(label).to_string()).show(ui);
            }
        });
        Button::command(CommandRef::new("table.insertRowAbove"))
            .label(tl!("Insert\nAbove").to_string())
            .icon(IconId::new("insertAbove"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            Button::command(CommandRef::new("table.insertRowBelow")).label(tl!("Insert Below").to_string()).icon(IconId::new("insertBelow")).show(ui);
            Button::command(CommandRef::new("table.insertColumnLeft")).label(tl!("Insert Left").to_string()).icon(IconId::new("insertLeft")).show(ui);
            Button::command(CommandRef::new("table.insertColumnRight"))
                .label(tl!("Insert Right").to_string())
                .icon(IconId::new("insertRight"))
                .show(ui);
        });
    });
    row.group(RibbonGroup::new("merge", tl!("Merge").to_string(), IconId::new("merge").into()), |ui| {
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            Button::command(CommandRef::new("table.merge")).label(tl!("Merge Cells").to_string()).icon(IconId::new("merge")).show(ui);
            Button::command(CommandRef::new("table.split")).label(tl!("Split Cells").to_string()).icon(IconId::new("splitCells")).show(ui);
            Button::command(CommandRef::new("table.splitTable")).label(tl!("Split Table").to_string()).icon(IconId::new("splitTable")).show(ui);
        });
    });
    row.group(RibbonGroup::new("cellSize", tl!("Cell Size").to_string(), IconId::new("autofit").into()), |ui| {
        let face = Button::new(tl!("AutoFit").to_string()).icon(IconId::new("autofit")).arrangement(Arrangement::Stacked);
        let _ = menu_button(ui, face, tl!("AutoFit").to_string(), Some("table.autofit"), |ui, _| {
            for (label, mode) in [("AutoFit Contents", "contents"), ("AutoFit Window", "window"), ("Fixed Column Width", "fixed")] {
                MenuItem::command(CommandRef::with_params("table.autofit", json!({"mode": mode}))).label(tl!(label).to_string()).show(ui);
            }
        });
        cell_size_boxes(ui, app);
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            Button::command(CommandRef::new("table.distributeRows"))
                .label(tl!("Distribute Rows").to_string())
                .icon(IconId::new("distributeRows"))
                .show(ui);
            Button::command(CommandRef::new("table.distributeColumns"))
                .label(tl!("Distribute Columns").to_string())
                .icon(IconId::new("distributeCols"))
                .show(ui);
        });
    });
    row.group(RibbonGroup::new("alignment", tl!("Alignment").to_string(), IconId::new("cellAlign").into()), |ui| {
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            for line in [
                [("topLeft", "Align Top Left"), ("topCenter", "Align Top Center"), ("topRight", "Align Top Right")],
                [("centerLeft", "Align Center Left"), ("center", "Align Center"), ("centerRight", "Align Center Right")],
                [("bottomLeft", "Align Bottom Left"), ("bottomCenter", "Align Bottom Center"), ("bottomRight", "Align Bottom Right")],
            ] {
                Row::new().show(ui, |ui, _| {
                    for (v, tip) in line {
                        IconButton::command(IconId::new("cellAlign"), CommandRef::with_params("table.cellAlign", json!({"value": v})))
                            .label(tl!(tip).to_string())
                            .tooltip(tl!(tip).to_string())
                            .show(ui);
                    }
                });
            }
        });
        Button::command(CommandRef::new("table.textDirection"))
            .label(tl!("Text\nDirection").to_string())
            .icon(crate::icons::spec("textDirection"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
        Button::command(CommandRef::new("table.cellMargins"))
            .label(tl!("Cell\nMargins").to_string())
            .icon(IconId::new("cellMargins"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });
    row.group(RibbonGroup::new("data", tl!("Data").to_string(), crate::icons::spec("sort")), |ui| {
        Button::command(CommandRef::new("table.sort"))
            .label(tl!("Sort").to_string())
            .icon(crate::icons::spec("sort"))
            .arrangement(Arrangement::Stacked)
            .show(ui);
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            Button::command(CommandRef::new("table.repeatHeader"))
                .label(tl!("Repeat Header Rows").to_string())
                .icon(IconId::new("repeatHeader"))
                .show(ui);
            Button::command(CommandRef::new("table.toText")).label(tl!("Convert to Text").to_string()).icon(IconId::new("toText")).show(ui);
            let formula = match wordcraft_engine::cmd::table_formula::cell_address(&app.session) {
                Some(address) => crate::i18n::fmt(tl!("{label} ({address})"), &[("label", tl!("Formula")), ("address", &address)]),
                None => tl!("Formula").to_string(),
            };
            Button::command(CommandRef::new("table.formula")).label(formula).icon(crate::icons::spec("formula")).show(ui);
        });
    });
}
