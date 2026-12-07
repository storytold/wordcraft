use std::ops::RangeInclusive;

use craft::behavior::cursor::{Cursor, CursorPriority, PaintedCursor};
use craft::host::target::{Os, Runtime};
use craft::keymap::CommandRef;
use craft::menu::ribbon::{RibbonGroup, RibbonRow};
use craft::ui::buttons::{Arrangement, Button};
use craft::ui::contract::{Bind, BodyCx, Gap, Props as _, Show as _, ShowContainer as _, Sizing, TooltipSpec, Trigger};
use craft::ui::controls::disclosure::DisclosureGlyph;
use craft::ui::display::Divider;
use craft::ui::form::Field;
use craft::ui::layout::RowAlign;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::menu::{Menu, MenuItem, MenuOutput};
use craft::ui::primitives::{FacePaint, IconSpec};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::text::NumberField;

use serde_json::Value;

use super::{Ui, WordApp, json};
use crate::icons;
use crate::undo_marks::apply_edits;

/// The arrow after the label of a ribbon menu button: the small filled triangle of the old ribbon.
pub(crate) static MENU_ARROW: DisclosureGlyph = DisclosureGlyph::new(1.0);

/// A button that opens a menu, greyed out (and not opening) while the command the menu is about cannot run.
/// `face` is the caller's button; `about` is that command's id, `None` for a menu about no command.
pub(crate) fn menu_button(
    ui: &mut Ui,
    mut face: Button<'_>,
    name: impl Into<Label>,
    about: Option<&str>,
    body: impl FnMut(&mut Ui, &mut BodyCx<'_>),
) -> MenuOutput {
    let resolved = about.filter(|id| !id.is_empty()).map(|id| craft::ui::runtime::commands::resolve(ui.ctx(), CommandRef::new(id)));
    let enabled = resolved.as_ref().is_none_or(|cmd| cmd.enabled);
    if !enabled && let Some(hint) = resolved.as_ref().and_then(|cmd| cmd.hint.clone()) {
        face = face.tooltip(TooltipSpec::new(hint.clone()).disabled_text(hint));
    }
    let opener = face.trailing_icon(IconSpec::glyph(&MENU_ARROW)).enabled(enabled).show(ui);
    if !ui.is_sizing_pass() {
        crate::keytips::note_menu_button(ui.ctx(), opener.response.id, about.filter(|id| !id.is_empty()));
    }
    Menu::new(name).opened_by(&opener.response, Trigger::Click).show(ui, body).output
}

/// Shows `add` with its inline buttons as icons alone (the compact group level): buttons the old
/// ribbon drew without their labels. The labels stay their accessible names and tooltips.
pub(crate) fn icon_only<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    craft::ui::runtime::env::with_env(
        ui,
        |overrides| {
            overrides.values.set(craft::ui::buttons::GroupLevel::Compact);
        },
        add,
    )
}

/// Shows `add` with its inline buttons keeping their labels in a compact group (#7985): the ribbon then gains nothing by
/// compacting the group, so a wider group (Window) gives way first, as in v0.19.1.
pub(crate) fn labelled<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    craft::ui::runtime::env::with_env(
        ui,
        |overrides| {
            overrides.values.set(craft::ui::buttons::GroupLevel::Full);
        },
        add,
    )
}

/// On Windows the system I-beam is the legacy white XOR cursor over the GPU surface; the page
/// replaces it with the framework's painted beam. Do the same over a ribbon or mini-toolbar text
/// field on hover.
pub(crate) fn painted_ibeam_over(ui: &Ui, response: &egui::Response) {
    let env = Env::of(ui);
    let shell = env.view().shell();
    if shell.os == Os::Windows && shell.runtime == Runtime::Native && response.hovered() {
        craft::ui::runtime::cursor::request(ui.ctx(), Cursor::Painted(PaintedCursor::IBeam), CursorPriority::Hover);
    }
}

/// Two rows of small controls spread over the ribbon's body, `row(ui, 0)` above `row(ui, 1)`, with as much room above
/// the first, between them and under the second, so a two-row group fills the height of the three rows beside it and
/// leaves no empty band over its title.
pub(super) fn two_rows(ui: &mut Ui, row: impl FnMut(&mut Ui, usize)) {
    two_rows_aligned(ui, false, row);
}

/// The same vertical row grid, with each row's controls centred across the widest row's width.
/// The controls keep their natural sizes and gap; only the shorter row's edge space is shared.
pub(super) fn centred_two_rows(ui: &mut Ui, row: impl FnMut(&mut Ui, usize)) {
    two_rows_aligned(ui, true, row);
}

fn two_rows_aligned(ui: &mut Ui, centred: bool, mut row: impl FnMut(&mut Ui, usize)) {
    // The third row's height and the two gaps of three rows, shared out three ways.
    let air = (f32::from(super::RIBBON_LOOK.row) + 2.0 * Gap::Tight.points(ui)) / 3.0;
    Stack::new().gap(Gap::None).show(ui, |ui, _| {
        for at in 0..2 {
            ui.add_space(air);
            let line = Row::new().gap(Gap::None);
            let line = if centred { line.fill_width().align(RowAlign::Center) } else { line };
            line.show(ui, |ui, _| row(ui, at));
        }
        ui.add_space(air);
    });
}

/// Shows a ribbon gallery with the old ribbon's 20-point small rows for its column of scroll buttons, in the middle of
/// the ribbon's body. A gallery is as high as its tiles or that column of three, whichever is taller, and its tiles
/// take that height: with the ribbon's 24-point rows the column would outgrow the tiles and stretch them out of shape.
/// The body's height left over is shared above and under the gallery, so it leaves no band of its own over the title.
/// `None` when the gallery wasn't shown this pass.
pub(crate) fn gallery_rows<R>(ui: &mut Ui, mut show: impl FnMut(&mut Ui) -> R) -> Option<R> {
    // lean: the old ribbon's 20-point rows, so the column of three scroll buttons fits a 60-point gallery, and the
    // centring below assumes that height; the framework should give a gallery its row height and centre it itself
    // (storytold/craft-libs#4369).
    const ROW: u8 = 20;
    let body = 3.0 * f32::from(super::RIBBON_LOOK.row) + 2.0 * Gap::Tight.points(ui);
    let air = ((body - 3.0 * f32::from(ROW)) / 2.0).max(0.0);
    Stack::new()
        .gap(Gap::None)
        .show(ui, |ui, _| {
            ui.add_space(air);
            craft::ui::runtime::env::with_env(
                ui,
                |overrides| {
                    overrides.values.set(super::RIBBON_LOOK.row(ROW));
                },
                &mut show,
            )
        })
        .inner
}

/// Shows a ribbon gallery whose tiles take any height (captioned tiles keep their picture at the top and their name
/// under it) with its column of three scroll buttons as tall as the ribbon's body, so the gallery fills the body as
/// the three small rows beside it do.
pub(crate) fn body_gallery<R>(ui: &mut Ui, show: impl FnOnce(&mut Ui) -> R) -> R {
    let body = 3.0 * f32::from(super::RIBBON_LOOK.row) + 2.0 * Gap::Tight.points(ui);
    let row = (body / 3.0).floor() as u8;
    craft::ui::runtime::env::with_env(
        ui,
        |overrides| {
            overrides.values.set(super::RIBBON_LOOK.row(row));
        },
        show,
    )
}

/// Custom groups (Customize Ribbon, #379): up to three commands as stacked buttons, more as inline
/// buttons in columns of three. Each shows the command's own icon and label.
pub(super) fn custom_groups(row: &mut RibbonRow<'_>, app: &mut WordApp, groups: &[wordcraft_engine::ribbon::CustomGroup]) {
    for g in groups {
        let ids: Vec<&'static str> = g.commands.iter().filter_map(|id| app.session.registry.get(id).map(|s| s.id)).collect();
        let Some(first) = ids.first() else { continue };
        let group = RibbonGroup::new(&g.name, g.name.clone(), icons::for_command(first));
        row.group(group, |ui| {
            if ids.len() <= 3 {
                Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                    for id in &ids {
                        Button::command(CommandRef::new(*id)).icon(icons::for_command(id)).arrangement(Arrangement::Stacked).show(ui);
                    }
                });
                return;
            }
            Row::new().show(ui, |ui, _| {
                for column in ids.chunks(3) {
                    Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                        for id in column {
                            Button::command(CommandRef::new(*id)).icon(icons::for_command(id)).show(ui);
                        }
                    });
                }
            });
        });
    }
}

/// The size a drawing's ribbon fields show. Resolve a page or margin share on the selected page.
pub(super) fn object_readout_size(
    session: &mut wordcraft_engine::Session,
    at: &wordcraft_doc::Pos,
    (w, h, float): (f32, f32, &wordcraft_doc::para::Float),
) -> (f32, f32) {
    if float.rel_w.is_some() || float.rel_h.is_some() {
        session.layout().object(at, session.page_hint).map_or((w, h), |placed| (placed.rect.w, placed.rect.h))
    } else {
        (w, h)
    }
}

/// A W or H field of Picture, Shape, Chart or SmartArt Format › Size, `pt` shown in the interface unit.
/// A size typed in any unit applies once typed, never per keystroke; a drag is one undo step and
/// Esc cancels. A value outside `range` (points) is shown and writes nothing. `lock_aspect` false
/// resizes the one side only.
pub(super) fn size_field(ui: &mut Ui, app: &mut WordApp, label: &str, key: &str, pt: f32, lock_aspect: bool, range: RangeInclusive<f32>) {
    let lengths = crate::options::lengths(app.session.units());
    let hint = if lock_aspect {
        tl!("Type a size in any unit, such as 5 cm or 300 px. The other side follows, so the picture keeps its proportions.")
    } else {
        tl!("Type a size in any unit, such as 3 cm or 300 px.")
    };
    let mut events = None;
    // The label shows beside the field, as the old ribbon drew `H: 252 pt`; the Field makes it the control's one accessible name.
    Field::new(tl!(label).to_string()).id_salt(("size_field_label", key)).sizing(Sizing::Content).show(ui, |ui, _| {
        let field = NumberField::length(tl!(label).to_string(), Bind::given(Some(f64::from(pt))), lengths)
            .range(f64::from(*range.start())..=f64::from(*range.end()))
            .tooltip(TooltipSpec::new(hint.to_string()))
            .id_salt(("size_field", key));
        events = Some(field.show(ui).edit.events);
    });
    let key = key.to_string();
    let Some(events) = events else { return };
    apply_edits(app, events, move |app, v: Option<f64>| {
        let Some(v) = v.map(|v| v as f32).filter(|v| range.contains(v)) else { return };
        let params = if lock_aspect { json!({ key.as_str(): v }) } else { json!({ key.as_str(): v, "lockAspect": false }) };
        let _ = app.run("picture.size", params);
    });
}

/// Layout › Size: the named paper sizes, then More Paper Sizes… for a custom size in Page
/// Setup (#1433).
pub(crate) fn size_menu(ui: &mut Ui, app: &mut WordApp) {
    // The current paper size is checked.
    let x = wordcraft_engine::cmd::page::sect(&app.session);
    let current = wordcraft_geom::paper_name(x.page_w, x.page_h);
    for (n, w, h) in wordcraft_geom::PAPER_SIZES {
        // Paper names are the industry's (Letter, A4, B5 (JIS)) and stay as they are; the
        // envelopes say what they are. Sizes in the measurement unit, written the region's
        // way (`21 cm × 29,7 cm`, #838).
        let name = if n.starts_with("Envelope ") { tl!(n) } else { n };
        let (width, height) = (app.session.format_length(*w), app.session.format_length(*h));
        let label = crate::i18n::fmt(tl!("{paper}   {width} × {height}"), &[("paper", name), ("width", &width), ("height", &height)]);
        MenuItem::command(CommandRef::with_params("layout.size", json!({"name": n}))).label(label).check(current == Some(*n)).show(ui);
    }
    Divider::horizontal().show(ui);
    MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "pageSetup"}))).label(tl!(crate::dialogs::PAPER_LABELS.more)).show(ui);
}

/// The outline weights Word offers, in points: Text Outline, Shape Outline and the border dialogs.
const OUTLINE_WEIGHTS: [f32; 9] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.25, 3.0, 4.5, 6.0];

/// An outline's Weight submenu (#3917): each weight as its label and a line sample drawn at that
/// weight, the `current` one checked. Choosing one runs `id` with `params(weight)`.
pub(crate) fn weight_menu(ui: &mut Ui, _app: &mut WordApp, id: &str, current: Option<f32>, params: impl Fn(f32) -> Value) {
    // A hairline under a device pixel would vanish, so the thinnest samples get one.
    let pixel = 1.0 / ui.ctx().pixels_per_point();
    for w in OUTLINE_WEIGHTS {
        let label = crate::i18n::fmt(tl!("{n} pt"), &[("n", &w.to_string())]);
        let checked = current.is_some_and(|c| (c - w).abs() < 0.01);
        MenuItem::command(CommandRef::with_params(id, params(w)))
            .label(label)
            .check(checked)
            .sample(
                ThumbAspect::new(3, 1),
                FacePaint::new(u64::from(w.to_bits()), move |cx, rect| {
                    let y = rect.center().y;
                    cx.painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)], egui::Stroke::new(w.max(pixel), cx.ink()));
                }),
            )
            .show(ui);
    }
}

#[cfg(test)]
mod tests {
    use crate::WordApp;
    use egui::accesskit::Role;
    use egui::vec2;
    use egui_kittest::kittest::{By, Queryable};
    use serde_json::json;
    use wordcraft_engine::Session;

    /// #7317: the real ribbon `Font Size` `ComboBox` places its dropdown chevron on the trailing
    /// side of the field in both LTR (right) and RTL (left), inside the shared field outline.
    #[test]
    fn combo_chevron_sits_on_the_trailing_side_in_ltr_and_rtl() {
        fn collect_stroke_rects(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Vec(children) => {
                    for child in children {
                        collect_stroke_rects(child, out);
                    }
                }
                egui::Shape::Rect(r) if r.stroke.width > 0.0 => out.push(r.rect),
                _ => {}
            }
        }

        /// Finds the `Font Size` combo box by its role and name, its text input as the one text input inside it, and
        /// its chevron as its own `Options` button (so neither another text input in the chrome nor a neighbouring
        /// button such as Increase Font Size can stand in), then checks the chevron's side of the field.
        fn assert_chevron_side<S: 'static>(h: &mut egui_kittest::Harness<'static, S>, rtl: bool) {
            let combo = h.get(By::new().role(Role::ComboBox).label("Font Size"));
            let combo_rect = combo.rect();

            let inputs: Vec<egui::Rect> =
                h.query_all(By::new().role(Role::TextInput)).map(|n| n.rect()).filter(|r| combo_rect.contains_rect(r.shrink(2.0))).collect();
            let [input_rect] = inputs[..] else { panic!("rtl={rtl}: expected one TextInput inside combo {combo_rect:?}, found {inputs:?}") };

            let arrow_rect = combo.get(By::new().role(Role::Button).label("Options")).rect();

            let mut stroke_rects = Vec::new();
            for clipped in &h.output().shapes {
                collect_stroke_rects(&clipped.shape, &mut stroke_rects);
            }

            let outer = stroke_rects
                .into_iter()
                .filter(|r| r.min.y <= input_rect.min.y + 2.0 && r.max.y >= input_rect.max.y - 2.0 && r.contains_rect(input_rect.shrink(2.0)))
                .min_by(|a, b| a.width().total_cmp(&b.width()))
                .unwrap_or_else(|| panic!("rtl={rtl}: no outer combo outline around {input_rect:?}"));
            assert!(outer.contains_rect(arrow_rect.shrink(1.0)), "rtl={rtl}: chevron {arrow_rect:?} should sit inside the field outline {outer:?}");

            if rtl {
                assert!(arrow_rect.center().x < input_rect.center().x, "rtl: arrow {arrow_rect:?} should sit left of field {input_rect:?}");
            } else {
                assert!(arrow_rect.center().x > input_rect.center().x, "ltr: arrow {arrow_rect:?} should sit right of field {input_rect:?}");
            }
        }

        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), crate::Services::default());
        app.run("ui.tab", json!({"tab": "Home"})).unwrap();
        let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 400.0)).build_ui_state(
            |ui, (app, rtl): &mut (WordApp, bool)| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                if *rtl {
                    ctx.global_style_mut(|s| s.right_to_left = true);
                    craft::ui::runtime::env::with_env(ui, |o| o.direction = Some(craft::i18n::Direction::Rtl), |ui| app.ui(ui));
                    ctx.global_style_mut(|s| s.right_to_left = false);
                } else {
                    app.ui(ui);
                }
            },
            (app, false),
        );
        // 1. LTR: real WordApp ribbon Font Size ComboBox.
        h.run_steps(2);
        assert_chevron_side(&mut h, false);

        // 2. RTL: same real WordApp ribbon Font Size ComboBox under an RTL flow.
        h.state_mut().1 = true;
        h.run_steps(2);
        assert_chevron_side(&mut h, true);
    }
}
