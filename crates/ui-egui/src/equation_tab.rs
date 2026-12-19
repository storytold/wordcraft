//! The Equation tab (shown while editing an equation) and the Insert › Equation gallery:
//! ready-made equations, input format and conversion, symbol sets, and the structure galleries
//! (fractions, scripts, radicals, integrals, large operators, brackets, functions, accents,
//! limits and logs, operators, matrices). Tiles and button pictures are rendered by the math
//! engine itself.

use craft::behavior::{DisplayOrder, IconId, ItemSource, Selection};
use craft::keymap::CommandRef;
use craft::menu::ribbon::{Gallery, GalleryFace, GalleryItem, GalleryMore, RibbonGroup, RibbonRow};
use craft::ui::buttons::{Arrangement, Button, SplitButton, SplitMenu, ToggleButton};
use craft::ui::contract::{
    ActivateOn, Bind, BodyCx, CollectionEvent, Gap, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _,
};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::ThumbSize;
use craft::ui::menu::MenuItem;
use craft::ui::runtime::env::Label;
use craft::ui::tile_grid::{CaptionPlace, GridZoom, Tile, TileGrid};
use egui::{Color32, Ui};
use serde_json::json;
use wordcraft_doc::math::{MNode, MRun, parse_linear};
use wordcraft_engine::math_gallery::{BUILT_INS, STRUCTURES, SYMBOL_SETS};

use crate::WordApp;
use crate::previews::{MathSource, math_key, math_painter, math_picture, math_thumbnails};
use crate::ribbon::common::{labelled, menu_button};

/// What each structure button shows.
pub(crate) fn button_picture(id: &str) -> &'static str {
    match id {
        "fraction" => "x/y",
        "script" => "e^x",
        "radical" => "√(n&x)",
        "integral" => "∫_(−x)^x",
        "largeOperator" => "∑_(i=0)^n",
        "bracket" => "{()}",
        "function" => "sin⁡θ",
        "accent" => "ä",
        "limitLog" => "lim┬(n→∞)",
        "operator" => "≜",
        "matrix" => "[■(1&0@0&1)]",
        _ => "x",
    }
}

/// The ink math pictures are rendered in: the theme's text colour.
fn ink(ui: &Ui) -> Color32 {
    // The craft theme's token, not egui's visuals, which the craft theme does not drive (grey ink in the light theme, #7975).
    craft::ui::style::rgba_color(craft::ui::runtime::env::Env::of(ui).tokens.color.text.normal)
}

/// The keys `0..n` as a collection source.
pub(crate) struct Indexes(pub usize);

impl DisplayOrder<usize> for Indexes {
    fn len(&self) -> usize {
        self.0
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0).then_some(*key)
    }
}

impl ItemSource<usize> for Indexes {}

struct TileSpec {
    columns: usize,
    caption: CaptionPlace,
    thumb_size: Option<ThumbSize>,
    thumb_zoom: Option<f64>,
    current: Option<usize>,
}

fn fit_columns(width: f32, card_width: f32, preferred: usize) -> usize {
    if width.is_finite() && width > 0.0 { ((width / card_width).floor() as usize).clamp(1, preferred) } else { 1 }
}

/// A grid of `count` tiles in `spec.columns` columns, `spec.current` marked; returns the tile the
/// user activated this pass (a click or Enter). Arrow keys only move the lead, so a keyboard user
/// can browse the grid without running a tile.
fn pick_tile<'r>(ui: &mut Ui, label: &str, spec: TileSpec, count: usize, mut tile: impl FnMut(usize) -> Tile<'r> + 'r) -> Option<usize> {
    let selection = Selection::<usize>::new(spec.current.into_iter().collect(), spec.current, spec.current);
    let mut grid = TileGrid::<usize>::new(label.to_string())
        .select(SelectMode::Single)
        .selection(Bind::given(selection))
        .activate(ActivateOn::Click)
        .arrows_select(false)
        .caption(spec.caption)
        .card_columns(spec.columns)
        // Shown in a menu whose body is the one scroll (production scrolls the whole menu, not each grid).
        .natural_height(true);
    if let Some(size) = spec.thumb_size {
        grid = grid.thumb_size(size);
    }
    if let Some(zoom) = spec.thumb_zoom {
        grid = grid.zoom(GridZoom::Fixed(zoom));
    }
    let out = grid.show_items(ui, &Indexes(count), &mut |key, _| tile(*key));
    let mut picked = None;
    for event in out.response.events {
        if let CollectionEvent::Activate(key) = event {
            picked = Some(key);
        }
    }
    picked
}

/// Builds a readable fallback for a math preview from the interface fonts' glyph coverage:
/// covered characters and whitespace stay, while a missing glyph becomes its UnicodeMath name
/// or a `U+XXXX` codepoint.
fn math_placeholder(ui: &Ui, linear: &str) -> String {
    // Coverage depends on the family, not the size.
    let font = egui::TextStyle::Body.resolve(ui.style());
    math_placeholder_with(linear, |c| ui.fonts_mut(|fonts| fonts.has_glyph(&font, c)))
}

/// [`math_placeholder`] given which characters the interface fonts cover. A character they lack
/// becomes its UnicodeMath name (`┬` → `\below`), so the same template has a different
/// placeholder in a build without craft-fonts; the i18n audit recognizes the exact strings
/// (`placeholder_linears`) as math input rather than interface wording.
pub(crate) fn math_placeholder_with(linear: &str, covered: impl Fn(char) -> bool) -> String {
    let mut result = String::new();
    for c in linear.chars() {
        if c.is_whitespace() || covered(c) {
            result.push(c);
        } else if let Some(name) = wordcraft_doc::math_symbols::name_of(c) {
            result.push('\\');
            result.push_str(name);
        } else {
            use std::fmt::Write as _;
            let _ = write!(result, "U+{:04X}", c as u32);
        }
    }
    result
}

/// The Equation tab's own big button picture.
const EQUATION_PICTURE: &str = "∑_(i=1)^n";

/// Every linear text the Equation tab can paint as a placeholder while a preview loads: the big
/// buttons' pictures, every template and built-in equation, and every symbol tile.
#[cfg(test)]
pub(crate) fn placeholder_linears() -> impl Iterator<Item = String> {
    let pictures = STRUCTURES.iter().map(|g| button_picture(g.id).to_string());
    let templates = wordcraft_engine::math_gallery::templates().map(|t| t.linear.to_string());
    let symbols = SYMBOL_SETS.iter().flat_map(|(_, chars)| chars.chars()).map(|c| c.to_string());
    std::iter::once(EQUATION_PICTURE.to_string())
        .chain(pictures)
        .chain(templates)
        .chain(BUILT_INS.iter().map(|(_, _, linear)| (*linear).to_string()))
        .chain(symbols)
}

/// A button with an equation above its localized label that opens `body` as a menu.
fn math_menu_button(ui: &mut Ui, picture: &str, label: &str, body: impl FnMut(&mut Ui, &mut BodyCx<'_>)) {
    let thumbs = math_thumbnails(ui.ctx());
    let source = MathSource::new(parse_linear(picture), false, 12.0, [5, 4], ink(ui));
    let face = Button::new(label.to_string())
        .picture(source.thumb_aspect(), math_picture(label.to_string(), math_key(&format!("btn:{picture}")), &thumbs, &source))
        .arrangement(Arrangement::Stacked);
    let _ = menu_button(ui, face, label.to_string(), None, body);
}

/// The size a symbol is set at. The strip's tiles are 24 pt wide and the picture is fitted to them, so it reads at
/// about 16 pt (11 pt drew a speck).
const SYMBOL_PT: f32 = 22.0;

/// The picture source of one symbol, as a literal run.
pub(crate) fn symbol_source(c: char, ink: Color32) -> MathSource {
    let nodes = vec![MNode::Run(MRun { text: c.to_string(), lit: true, ..Default::default() })];
    MathSource::new(nodes, false, SYMBOL_PT, [1, 1], ink).fitted()
}

/// A grid of rendered math tiles, `(name, picture key)` each over its own source, shaped as the sources are;
/// returns the tile picked.
fn math_grid(ui: &mut Ui, label: &str, spec: TileSpec, tiles: &[(String, String)], sources: &[MathSource]) -> Option<usize> {
    let aspect = sources.first().map(MathSource::thumb_aspect)?;
    let thumbs = math_thumbnails(ui.ctx());
    pick_tile(ui, label, spec, tiles.len(), |at| match (tiles.get(at), sources.get(at)) {
        (Some((name, key)), Some(source)) => Tile::new(name.clone()).picture(aspect, math_picture(name.clone(), math_key(key), &thumbs, source)),
        _ => Tile::new(String::new()),
    })
}

/// A structure gallery's menu: a heading and a grid of tiles per section.
fn structure_menu(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp, gallery_id: &str) {
    structure_menu_with_width(ui, cx, app, gallery_id, None);
}

/// The same gallery in the compact canvas menu, with its tile columns bounded by the popup width.
fn structure_menu_with_width(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp, gallery_id: &str, max_width: Option<f32>) {
    let Some(g) = STRUCTURES.iter().find(|g| g.id == gallery_id) else { return };
    let ink = ink(ui);
    for (name, templates) in g.sections {
        MenuItem::heading(tl!(name).to_string()).show(ui);
        let wide = name.starts_with("Common") || templates.iter().all(|t| !t.linear.contains('⬚')) && templates.len() <= 3;
        let preferred_columns = if wide { 2 } else { 5 };
        let card_width = if wide { 170.0 } else { 72.0 };
        let columns = max_width.map_or(preferred_columns, |width| fit_columns(width, card_width, preferred_columns));
        let (shape, pt, thumb_size, thumb_zoom) =
            if wide { ([79, 30], 13.0, None, None) } else { ([15, 14], 14.0, Some(ThumbSize::Large), Some(1.25)) };
        let sources: Vec<MathSource> = templates
            .iter()
            .map(|t| {
                let src = MathSource::new(t.nodes(), true, pt, shape, ink);
                if wide { src } else { src.fitted() }
            })
            .collect();
        let tiles: Vec<(String, String)> = templates.iter().map(|t| (tl!(t.label).to_string(), format!("tpl:{}:{pt}", t.id))).collect();
        let spec = TileSpec { columns, caption: CaptionPlace::None, thumb_size, thumb_zoom, current: None };
        if let Some(tpl) = math_grid(ui, name, spec, &tiles, &sources).and_then(|i| templates.get(i)) {
            let _ = app.run("equation.insertStructure", json!({"id": tpl.id}));
            app.canvas.focus_page(ui.ctx());
            cx.request_close();
        }
    }
}

/// Inserts one frequently used template directly at the active equation caret.
fn quick_insert_button(ui: &mut Ui, app: &mut WordApp, id: &str, label: &str, picture: &str) {
    let thumbs = math_thumbnails(ui.ctx());
    let source = MathSource::new(parse_linear(picture), false, 12.0, [5, 4], ink(ui));
    let face = Button::new(label.to_string())
        .picture(source.thumb_aspect(), math_picture(label.to_string(), math_key(&format!("quick:{id}")), &thumbs, &source))
        .arrangement(Arrangement::Stacked)
        .tooltip(label.to_string());
    if face.show(ui).response.clicked() {
        let _ = app.run("equation.insertStructure", json!({"id": id}));
        app.canvas.focus_page(ui.ctx());
    }
}

/// The compact toolbar's structures picker, with each existing gallery kept in its own menu.
fn quick_structures_menu(ui: &mut Ui, _cx: &mut BodyCx<'_>, app: &mut WordApp) {
    for g in STRUCTURES {
        let label = tl!(g.label).replace('\n', " ");
        math_menu_button(ui, button_picture(g.id), &label, |ui, cx| {
            let width = ui.available_width().min(ui.clip_rect().width());
            structure_menu_with_width(ui, cx, app, g.id, Some(width));
        });
    }
}

/// The compact toolbar's symbol menu, reusing the current per-window symbol set and the full set picker.
fn quick_symbols_menu(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp) {
    let set = app.equation_symbol_set.min(SYMBOL_SETS.len().saturating_sub(1));
    let mut chosen = None;
    Row::new().wrap(true).gap(Gap::Tight).show(ui, |ui, _| {
        for (i, (name, _)) in SYMBOL_SETS.iter().enumerate() {
            if ToggleButton::new(tl!(name).to_string(), Bind::given(i == set)).show(ui).response.clicked() {
                chosen = Some(i);
            }
        }
    });
    if let Some(i) = chosen {
        app.equation_symbol_set = i;
    }
    craft::ui::display::Divider::horizontal().show(ui);
    let shown = app.equation_symbol_set.min(SYMBOL_SETS.len().saturating_sub(1));
    let Some((name, chars)) = SYMBOL_SETS.get(shown) else { return };
    let chars: Vec<char> = chars.chars().collect();
    let ink = ink(ui);
    let sources: Vec<MathSource> = chars.iter().map(|c| symbol_source(*c, ink)).collect();
    let tiles: Vec<(String, String)> =
        chars.iter().map(|c| (symbol_tooltip(*c, &math_placeholder(ui, &c.to_string())), format!("sym:{c}"))).collect();
    let width = ui.available_width().min(ui.clip_rect().width());
    let columns = fit_columns(width, 30.0, 12);
    let spec = TileSpec { columns, caption: CaptionPlace::None, thumb_size: Some(ThumbSize::Medium), thumb_zoom: None, current: None };
    if let Some(c) = math_grid(ui, name, spec, &tiles, &sources).and_then(|i| chars.get(i)) {
        let _ = app.run("equation.insertSymbol", json!({"char": c.to_string()}));
        app.canvas.focus_page(ui.ctx());
        cx.request_close();
    }
}

/// Compact one-click equation tools and the full existing category galleries.
pub(crate) fn quick_toolbar(ui: &mut Ui, app: &mut WordApp) {
    Row::new().wrap(true).gap(Gap::Tight).show(ui, |ui, _| {
        for (id, label) in [
            ("frac.stacked", tl!("Quick fraction")),
            ("script.sup", tl!("Superscript")),
            ("rad.sqrt", tl!("Square Root")),
            ("int.plain", tl!("Quick integral")),
        ] {
            if let Some(picture) = structure_picture(id) {
                quick_insert_button(ui, app, id, label, picture);
            }
        }
        let structures = Button::new(tl!("More structures").to_string()).tooltip(tl!("More structures").to_string());
        let _ = menu_button(ui, structures, tl!("More structures").to_string(), None, |ui, cx| quick_structures_menu(ui, cx, app));
        let symbols = Button::new(tl!("Quick symbols").to_string()).icon(crate::icons::spec("symbol"));
        let _ = menu_button(ui, symbols, tl!("Quick symbols").to_string(), None, |ui, cx| quick_symbols_menu(ui, cx, app));
    });
}

/// The compact toolbar reuses the canonical gallery preview for each insertion ID.
fn structure_picture(id: &str) -> Option<&'static str> {
    STRUCTURES
        .iter()
        .flat_map(|gallery| gallery.sections.iter().flat_map(|(_, templates)| templates.iter()))
        .find(|template| template.id == id)
        .map(|template| template.linear)
}

/// The ready-made equations (Insert › Equation and Equation › Equation).
fn builtin_menu(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp) {
    MenuItem::heading(tl!("Built-In").to_string()).show(ui);
    let ink = ink(ui);
    let sources: Vec<MathSource> = BUILT_INS.iter().map(|(_, _, lin)| MathSource::new(parse_linear(lin), true, 11.0, [175, 32], ink)).collect();
    let tiles: Vec<(String, String)> = BUILT_INS.iter().map(|(id, label, _)| (tl!(label).to_string(), format!("builtin:{id}"))).collect();
    let spec = TileSpec { columns: 1, caption: CaptionPlace::Below, thumb_size: None, thumb_zoom: None, current: None };
    if let Some((id, _, _)) = math_grid(ui, "Built-In", spec, &tiles, &sources).and_then(|i| BUILT_INS.get(i)) {
        let _ = app.run("insert.equation", json!({"builtin": id}));
        app.canvas.focus_page(ui.ctx());
        cx.request_close();
    }
    craft::ui::display::Divider::horizontal().show(ui);
    MenuItem::command(CommandRef::with_params("insert.equation", json!({}))).label(tl!("Insert New Equation").to_string()).show(ui);
}

/// Insert › Symbols › Equation: a split button (insert a new equation, or pick a ready-made one).
pub fn insert_button(ui: &mut Ui, app: &mut WordApp) {
    SplitButton::<bool>::command("insert.equation", SplitMenu::Body(Box::new(|ui, cx| builtin_menu(ui, cx, app))))
        .label(tl!("Equation").to_string())
        .icon(crate::icons::spec("equation"))
        .arrangement(Arrangement::Stacked)
        .show(ui);
}

/// The Symbols group: a strip of the current set's symbols, and a menu with every set.
fn symbols(ui: &mut Ui, app: &mut WordApp) {
    let set = app.equation_symbol_set.min(SYMBOL_SETS.len().saturating_sub(1));
    let Some((_, chars)) = SYMBOL_SETS.get(set) else { return };
    let all: Vec<char> = chars.chars().collect();
    let ink = ink(ui);
    let thumbs = math_thumbnails(ui.ctx());
    let sources: Vec<MathSource> = all.iter().map(|c| symbol_source(*c, ink)).collect();
    let painters: Vec<_> = all.iter().zip(&sources).map(|(c, source)| math_painter(math_key(&format!("sym:{c}")), &thumbs, source)).collect();
    let items: Vec<GalleryItem<'_, char>> = all
        .iter()
        .zip(&painters)
        .map(|(c, paint)| GalleryItem {
            key: *c,
            label: Label::from(symbol_tooltip(*c, &math_placeholder(ui, &c.to_string()))),
            face: GalleryFace::Paint(paint),
        })
        .collect();
    let mut sets = |ui: &mut Ui, _: &mut BodyCx| {
        let mut chosen = None;
        Row::new().wrap(true).show(ui, |ui, _| {
            for (i, (name, _)) in SYMBOL_SETS.iter().enumerate() {
                if ToggleButton::new(tl!(name).to_string(), Bind::given(i == set)).show(ui).response.clicked() {
                    chosen = Some(i);
                }
            }
        });
        if let Some(i) = chosen {
            app.equation_symbol_set = i;
        }
        craft::ui::display::Divider::horizontal().show(ui);
        let shown = app.equation_symbol_set.min(SYMBOL_SETS.len().saturating_sub(1));
        let Some((_, chars)) = SYMBOL_SETS.get(shown) else { return };
        let chars: Vec<char> = chars.chars().collect();
        let sources: Vec<MathSource> = chars.iter().map(|c| symbol_source(*c, ink)).collect();
        let tiles: Vec<(String, String)> =
            chars.iter().map(|c| (symbol_tooltip(*c, &math_placeholder(ui, &c.to_string())), format!("sym:{c}"))).collect();
        let spec = TileSpec { columns: 15, caption: CaptionPlace::None, thumb_size: Some(ThumbSize::Medium), thumb_zoom: None, current: None };
        if let Some(c) = math_grid(ui, "All symbol sets", spec, &tiles, &sources).and_then(|i| chars.get(i)) {
            let _ = app.run("equation.insertSymbol", json!({"char": c.to_string()}));
            app.canvas.focus_page(ui.ctx());
        }
    };
    let out = crate::ribbon::common::gallery_rows(ui, |ui| {
        Gallery::new(tl!("Symbols").to_string(), &items, None).tiles(30, 10).more(GalleryMore::Body(&mut sets)).show(ui)
    });
    if let Some(c) = out.and_then(|out| out.picked) {
        let _ = app.run("equation.insertSymbol", json!({"char": c.to_string()}));
        app.canvas.focus_page(ui.ctx());
    }
}

/// Append the symbol name or codepoint only when the display is the glyph itself.
fn symbol_tooltip(c: char, display: &str) -> String {
    if display != c.to_string() {
        // Missing glyphs already display their linear name or codepoint.
        return display.to_owned();
    }
    wordcraft_doc::math_symbols::name_of(c).map(|n| format!("{display}  \\{n}")).unwrap_or_else(|| format!("{display}  U+{:04X}", c as u32))
}

/// The Equation tab.
pub fn show(row: &mut RibbonRow<'_>, app: &mut WordApp) {
    // The equation under the caret: its display mode and linear text give the Display, Inline and Number states.
    // Read, not run: a command in every frame would consume an input method's pending replacement join.
    let info = wordcraft_engine::cmd::equation::at_caret(&app.session);
    let display = info.is_some_and(|(display, _)| display);
    let numbered = info.is_some_and(|(_, linear)| linear.contains('#'));
    let latex = app.session.math_latex;
    let normal_text = app.session.math_normal_text;
    row.group(RibbonGroup::new("tools", tl!("Tools").to_string(), crate::icons::spec("equation")), |ui| {
        labelled(ui, |ui| {
            math_menu_button(ui, EQUATION_PICTURE, tl!("Equation"), |ui, cx| builtin_menu(ui, cx, app));
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                ToggleButton::command(CommandRef::with_params("equation.inputFormat", json!({"format": "unicode"})))
                    .label(tl!("Unicode").to_string())
                    .icon(crate::icons::spec("equation"))
                    .tooltip(tl!("Type equations in the linear format (UnicodeMath)").to_string())
                    .selected(!latex)
                    .show(ui);
                ToggleButton::command(CommandRef::with_params("equation.inputFormat", json!({"format": "latex"})))
                    .label(tl!("LaTeX").to_string())
                    .icon(crate::icons::spec("formula"))
                    .tooltip(tl!("Type equations in LaTeX").to_string())
                    .selected(latex)
                    .show(ui);
                let face = Button::new(tl!("Convert").to_string()).icon(crate::icons::spec("replace"));
                let _ = menu_button(ui, face, tl!("Convert").to_string(), None, |ui, _| {
                    for (label, to, all) in [
                        ("Current - Professional", "professional", false),
                        ("Current - Linear", "linear", false),
                        ("All - Professional", "professional", true),
                        ("All - Linear", "linear", true),
                    ] {
                        MenuItem::command(CommandRef::with_params("equation.convert", json!({"to": to, "all": all})))
                            .label(tl!(label).to_string())
                            .show(ui);
                    }
                });
            });
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                ToggleButton::command(CommandRef::new("equation.normalText"))
                    .label(tl!("Normal Text").to_string())
                    .icon(crate::icons::spec("case"))
                    .tooltip(tl!("Type normal (non-math) text in the equation").to_string())
                    .selected(normal_text)
                    .show(ui);
            });
        })
    });
    row.group(RibbonGroup::new("symbols", tl!("Symbols").to_string(), crate::icons::spec("symbol")), |ui| symbols(ui, app));
    row.group(RibbonGroup::new("structures", tl!("Structures").to_string(), crate::icons::spec("equation")), |ui| {
        for g in STRUCTURES {
            let id = g.id;
            math_menu_button(ui, button_picture(id), tl!(g.label), |ui, cx| structure_menu(ui, cx, app, id));
        }
    });
    row.group(RibbonGroup::new("equationOptions", tl!("Equation Options").to_string(), crate::icons::spec("equation")), |ui| {
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            ToggleButton::command(CommandRef::with_params("equation.display", json!({"value": true})))
                .label(tl!("Display").to_string())
                .icon(IconId::new("alignCenter"))
                .tooltip(tl!("Show the equation on a line of its own").to_string())
                .selected(display)
                .show(ui);
            ToggleButton::command(CommandRef::with_params("equation.display", json!({"value": false})))
                .label(tl!("Inline").to_string())
                .icon(IconId::new("alignLeft"))
                .tooltip(tl!("Show the equation in the line of text").to_string())
                .selected(!display)
                .show(ui);
            ToggleButton::command(CommandRef::new("equation.number"))
                .label(tl!("Number").to_string())
                .icon(crate::icons::spec("numbering"))
                .tooltip(tl!("Number the equation; the number sits at the right margin (or type # then the number)").to_string())
                .selected(numbered)
                .show(ui);
        });
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            let face = Button::new(tl!("Justification").to_string()).icon(IconId::new("justify"));
            let _ = menu_button(ui, face, tl!("Justification").to_string(), None, |ui, _| {
                for (label, jc) in [("Left", "left"), ("Right", "right"), ("Centered", "center"), ("Centered as Group", "centerGroup")] {
                    MenuItem::command(CommandRef::with_params("equation.justify", json!({"jc": jc}))).label(tl!(label).to_string()).show(ui);
                }
            });
            Button::command(CommandRef::new("equation.exit"))
                .label(tl!("Close Equation").to_string())
                .tooltip(tl!("Leave the equation (Esc)").to_string())
                .show(ui);
        });
    });
}

#[cfg(test)]
mod placeholder_tests {
    #[test]
    fn quick_toolbar_previews_resolve_each_insertion_template() {
        for id in ["frac.stacked", "script.sup", "rad.sqrt", "int.plain"] {
            assert!(super::structure_picture(id).is_some(), "missing quick-toolbar template for {id}");
        }
    }

    #[test]
    fn compact_gallery_columns_fit_narrow_popups() {
        assert_eq!(super::fit_columns(240.0, 72.0, 5), 3);
        assert_eq!(super::fit_columns(80.0, 72.0, 5), 1);
        assert_eq!(super::fit_columns(900.0, 72.0, 5), 5);
        assert_eq!(super::fit_columns(f32::INFINITY, 30.0, 12), 1);
    }

    /// Named and unnamed missing glyphs appear once; covered glyphs retain their suffix.
    #[test]
    fn symbol_tooltips_do_not_repeat_missing_glyph_fallbacks() {
        for c in ['α', '\u{0378}'] {
            let display = super::math_placeholder_with(&c.to_string(), |_| false);
            assert_eq!(super::symbol_tooltip(c, &display), display);
        }
        assert_eq!(super::symbol_tooltip('α', "α"), "α  \\alpha");
        assert_eq!(super::symbol_tooltip('\u{0378}', "\u{0378}"), "\u{0378}  U+0378");
    }

    /// `∁` falls back to `\complement` in the placeholder while covered `x+y` is unchanged.
    #[test]
    fn a_missing_math_glyph_has_a_readable_linear_placeholder() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = egui::TextStyle::Body.resolve(ui.style());
            assert!(!ui.fonts_mut(|fonts| fonts.has_glyph(&font, '∁')));
            assert_eq!(super::math_placeholder(ui, "x+\u{2201}"), "x+\\complement");
            assert_eq!(super::math_placeholder(ui, "x+y"), "x+y");
        });
        output.textures_delta.clear();
    }

    /// The pictures' ink is the craft theme's text colour, so it reads against the window in the light theme (egui's
    /// own visuals are not driven by the craft theme and gave grey ink there, #7975).
    #[test]
    fn the_equation_ink_contrasts_with_the_theme_surface() {
        let ctx = crate::test_harness::context();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let env = craft::ui::runtime::env::Env::of(ui);
            let luma = |c: egui::Color32| 0.299 * f32::from(c.r()) + 0.587 * f32::from(c.g()) + 0.114 * f32::from(c.b());
            let ink = super::ink(ui);
            let surface = craft::ui::style::rgba_color(env.tokens.color.surface.background);
            assert!((luma(ink) - luma(surface)).abs() > 100.0, "ink {ink:?} against {surface:?}");
        });
        output.textures_delta.clear();
    }

    #[test]
    fn a_missing_math_glyph_falls_back_to_its_linear_name() {
        // Without craft-fonts the interface fonts may have no `┬`: the Equation button's picture
        // then reads `lim\below(n→∞)`. That is still math input, not interface wording.
        let covered = |c: char| c.is_ascii() || matches!(c, '∞' | '→');
        assert_eq!(super::math_placeholder_with("lim┬(n→∞)", covered), "lim\\below(n→∞)");
        assert!(super::placeholder_linears().any(|linear| linear == "lim┬(n→∞)"));
    }

    /// Asserts that `source` renders non-empty ink with no pixels touching the 1px outer border (not clipped).
    fn assert_source_not_clipped(label: &str, source: &super::MathSource, w: f32, h: f32) {
        let img = source.image(w, h, 1.0).unwrap_or_else(|| panic!("{label}: MathSource::image returned None"));
        let [iw, ih] = img.size;
        assert!(iw > 2 && ih > 2, "{label}: image too small: {iw}x{ih}");
        let mut ink_count = 0usize;
        for y in 0..ih {
            for x in 0..iw {
                let a = img.pixels[y * iw + x].a();
                if a > 0 {
                    ink_count += 1;
                    assert!(x > 0 && x + 1 < iw && y > 0 && y + 1 < ih, "{label}: ink clipped at ({x}, {y}) in {iw}x{ih} ({w:.1}x{h:.1} pt)");
                }
            }
        }
        assert!(ink_count > 0, "{label}: rendered image has no ink");
    }

    /// #7455: production `symbol_source` and every narrow structure `.fitted()` preview fit their
    /// compact tile sizes without clipping ink at the outer border.
    #[test]
    fn math_gallery_sources_render_without_clipping() {
        let ink = egui::Color32::BLACK;
        for sym in ['+', '∑', '∫', '∬', '∮', '√'] {
            assert_source_not_clipped(&format!("symbol {sym}"), &super::symbol_source(sym, ink), 24.0, 24.0);
        }

        // Narrow tiles use ThumbSize::Large (48 pt) at 1.25x zoom = 60 pt picture width (aspect 15:14).
        let (narrow_w, narrow_h) = (60.0f32, 60.0f32 * 14.0 / 15.0);
        for g in super::STRUCTURES {
            for (name, templates) in g.sections {
                let wide = name.starts_with("Common") || templates.iter().all(|t| !t.linear.contains('⬚')) && templates.len() <= 3;
                if wide {
                    continue;
                }
                for t in *templates {
                    let src = super::MathSource::new(t.nodes(), true, 14.0, [15, 14], ink).fitted();
                    assert_source_not_clipped(&format!("{}/{}", g.id, t.label), &src, narrow_w, narrow_h);
                }
            }
        }
        let diff_tpl = wordcraft_engine::math_gallery::templates().find(|t| t.label == "Differential").expect("Differential template");
        let diff_src = super::MathSource::new(diff_tpl.nodes(), true, 13.0, [79, 30], ink);
        assert_source_not_clipped("Differential", &diff_src, 128.0, 128.0 * 30.0 / 79.0);
    }

    /// #7455: the 15-column symbol grid and narrow structure galleries use compact `ThumbSize`
    /// presets, while wide structure galleries, Built-In equations, and SmartArt Layouts keep card size.
    #[test]
    fn equation_symbol_and_structure_grids_render_compact_tiles() {
        use crate::WordApp;
        use craft::ui::contract::ShowContainer as _;
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        use wordcraft_engine::Session;

        let viewport_w = 800.0;
        let a = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Math")), crate::Services::default());
        let mut h = crate::test_harness::builder().with_size(egui::vec2(viewport_w, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                craft::ui::menu::Menu::inline("Galleries").show(ui, |ui, cx| {
                    let ink = ui.visuals().text_color();
                    let chars: Vec<char> = "+-×÷=≠<>≤≥±~∞≈≡".chars().collect();
                    let sym_sources: Vec<super::MathSource> = chars.iter().map(|c| super::symbol_source(*c, ink)).collect();
                    let sym_tiles: Vec<(String, String)> = chars.iter().map(|c| (c.to_string(), format!("sym:{c}"))).collect();
                    let sym_spec = super::TileSpec {
                        columns: 15,
                        caption: super::CaptionPlace::None,
                        thumb_size: Some(super::ThumbSize::Medium),
                        thumb_zoom: None,
                        current: None,
                    };
                    super::math_grid(ui, "All symbol sets", sym_spec, &sym_tiles, &sym_sources);

                    super::structure_menu(ui, cx, app, "fraction");

                    let builtin_sources = vec![super::MathSource::new(super::parse_linear("A=πr^2"), true, 11.0, [175, 32], ink)];
                    let builtin_tiles = vec![("Area of Circle".to_string(), "builtin:area_circle".to_string())];
                    let builtin_spec =
                        super::TileSpec { columns: 1, caption: super::CaptionPlace::Below, thumb_size: None, thumb_zoom: None, current: None };
                    super::math_grid(ui, "Built-In", builtin_spec, &builtin_tiles, &builtin_sources);

                    let layout_spec =
                        super::TileSpec { columns: 4, caption: super::CaptionPlace::None, thumb_size: None, thumb_zoom: None, current: None };
                    super::pick_tile(ui, "Layouts", layout_spec, 1, |_| {
                        super::Tile::new("Basic Block List".to_string()).thumb(craft::ui::list::ThumbAspect::new(46, 31), |_, _| {})
                    });
                });
            },
            a,
        );
        h.run_steps(2);

        let sym_tile = h.get_by_role_and_label(Role::ListItem, "+").rect();
        let grid = h.get_by_role_and_label(Role::ListBox, "All symbol sets").rect();
        assert!(grid.width() < viewport_w, "15-column symbol grid fits inside the viewport, got {:?}", grid.size());

        let frac_tile = h.get_by_role_and_label(Role::ListItem, "Stacked Fraction").rect();
        let diff_tile = h.get_by_role_and_label(Role::ListItem, "Differential").rect();
        let builtin_tile = h.get_by_role_and_label(Role::ListItem, "Area of Circle").rect();
        let layout_tile = h.get_by_role_and_label(Role::ListItem, "Basic Block List").rect();

        assert!(
            sym_tile.width() < frac_tile.width(),
            "symbol tiles ({:?}) are more compact than narrow structure tiles ({:?})",
            sym_tile.size(),
            frac_tile.size()
        );
        assert!(
            frac_tile.width() < diff_tile.width(),
            "narrow structure tiles ({:?}) are narrower than wide structure tiles ({:?})",
            frac_tile.size(),
            diff_tile.size()
        );
        assert!(
            builtin_tile.width() > frac_tile.width(),
            "Built-In equations ({:?}) keep full card width over narrow tiles ({:?})",
            builtin_tile.size(),
            frac_tile.size()
        );
        assert!(
            layout_tile.width() > frac_tile.width(),
            "pick_tile default ({:?}) keeps card width for SmartArt Layouts over narrow tiles ({:?})",
            layout_tile.size(),
            frac_tile.size()
        );
    }
}
