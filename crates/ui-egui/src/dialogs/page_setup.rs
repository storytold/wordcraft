use craft::pages::ui::PageSetupDialog;
use craft::pages::{DocumentGrid, GridKind, MAX_GRID_COUNT, Margins, Orientation, PageSetup, PageVerticalAlign};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, HeldAnswer, HeldOk, StackDialog, dialog_id};
use craft::ui::runtime::env::{Label, UnitKind};
use wordcraft_doc::section::{DocGridType, PageVAlign};

use super::host::{DialogHooks, Settle, open_with, run_as_one_step};
use super::{Value, WordApp};
use egui::Ui;
use serde_json::json;

/// Labels of Page Setup's paper size (#1433), in one place in case Word's wording differs.
pub(crate) const PAPER_LABELS: PaperLabels = PaperLabels { more: "More Paper Sizes…" };

pub(crate) struct PaperLabels {
    /// The Size menu's last item, opening Page Setup.
    pub more: &'static str,
}

/// The commands Page Setup's OK runs for the paper, orientation and margins (#1433), all in points.
/// Refuses when the margins don't fit the paper.
/// Otherwise it orders them so that none is refused on the way: the size first
/// when the section's margins fit it, else the margins first, else margins of 0 in between.
/// `layout.size` keeps the section's orientation; `layout.orientation` then turns the page and
/// its margins to what the dialog shows. A size equal to the opened one (either way round,
/// within 0.01 pt) doesn't run `layout.size`.
/// An exact (negative) top or bottom the dialog still shows as the section has it, on a page
/// not turned, is left out of `layout.margins`, which keeps a side left out (a negative given
/// counts as zero): changing another side keeps it exact, as the ruler does. The fit checks
/// count an exact margin at its size.
pub(super) fn page_layout_commands(
    app: &WordApp,
    (paper, was): ((f32, f32), (f32, f32)),
    landscape: bool,
    m: (f32, f32, f32, f32),
    gutter: f32,
) -> Result<Vec<(String, Value)>, &'static str> {
    use wordcraft_engine::cmd::page::{MARGINS_DONT_FIT, margins_fit, sect};
    let cur = sect(&app.session);
    let kept = |shown: f32, now: f32| landscape == cur.landscape && now < 0.0 && shown == now;
    let (keep_top, keep_bottom) = (kept(m.0, cur.margin_top), kept(m.1, cur.margin_bottom));
    let sizes = |(t, b, l, r): (f32, f32, f32, f32)| (t.abs(), b.abs(), l.abs(), r.abs());
    // `layout.margins` with the sides it sets: all but the exact ones kept.
    let set_margins = |(t, b, l, r): (f32, f32, f32, f32)| {
        let mut v = json!({"top": t, "bottom": b, "left": l, "right": r});
        for (keep, k) in [(keep_top, "top"), (keep_bottom, "bottom")] {
            if keep && let Some(o) = v.as_object_mut() {
                o.remove(k);
            }
        }
        ("layout.margins".to_string(), v)
    };
    let m = sizes(m);
    let gutter = gutter.max(0.0);
    if !margins_fit(paper, m, gutter) {
        return Err(MARGINS_DONT_FIT);
    }
    let turned = |on: bool, (a, b): (f32, f32)| if on { (a.max(b), a.min(b)) } else { (a.min(b), a.max(b)) };
    let ((w0, h0), (w1, h1)) = (turned(false, paper), turned(false, was));
    let new_size = (w0 - w1).abs() >= 0.01 || (h0 - h1).abs() >= 0.01;
    let size = ("layout.size".to_string(), json!({"width": paper.0, "height": paper.1}));
    let orientation = ("layout.orientation".to_string(), json!({"value": if landscape { "landscape" } else { "portrait" }}));
    let margins = set_margins(m);
    let old_margins = sizes((cur.margin_top, cur.margin_bottom, cur.margin_left, cur.margin_right));
    // Size-first still uses the current margins and gutter. A final margins command
    // changes the margins and gutter together, even when it has to run before size.
    Ok(if !new_size || margins_fit(turned(cur.landscape, paper), old_margins, cur.gutter) {
        let mut v = if new_size { vec![size] } else { Vec::new() };
        v.extend([orientation, margins]);
        v
    } else if margins_fit(turned(landscape, (cur.page_w, cur.page_h)), m, gutter) {
        vec![orientation, margins, size]
    } else {
        let mut temporary = set_margins((0.0, 0.0, 0.0, 0.0));
        // Neither the saved nor the submitted gutter is sure to fit both intermediate paper
        // sizes (orientation can already have turned the old one). Zero the gutter during the
        // resize and restore the submitted gutter with the final margins (#9579, #9667).
        temporary.1["gutter"] = json!(0.0);
        let mut final_margins = margins;
        final_margins.1["gutter"] = json!(gutter);
        vec![orientation, temporary, size, final_margins]
    })
}

/// The dialog's vertical alignment for the section's.
fn valign_in(v: PageVAlign) -> PageVerticalAlign {
    match v {
        PageVAlign::Top => PageVerticalAlign::Top,
        PageVAlign::Center => PageVerticalAlign::Center,
        PageVAlign::Justify => PageVerticalAlign::Justify,
        PageVAlign::Bottom => PageVerticalAlign::Bottom,
    }
}

/// `layout.verticalAlign`'s name for a value.
fn valign_name(v: PageVerticalAlign) -> &'static str {
    match v {
        PageVerticalAlign::Center => "center",
        PageVerticalAlign::Justify => "justify",
        PageVerticalAlign::Bottom => "bottom",
        _ => "top",
    }
}

/// `layout.documentGrid`'s name for a kind.
fn grid_name(kind: GridKind) -> &'static str {
    match kind {
        GridKind::Lines => "lines",
        GridKind::LinesAndChars => "linesAndChars",
        GridKind::SnapToChars => "snapToChars",
        _ => "none",
    }
}

/// The setup of the section holding the caret, in points.
fn read_setup(app: &WordApp) -> PageSetup {
    let sp = wordcraft_engine::cmd::page::sect(&app.session);
    let kind = match sp.doc_grid.map(|g| g.kind) {
        Some(DocGridType::Lines) => GridKind::Lines,
        Some(DocGridType::LinesAndChars) => GridKind::LinesAndChars,
        Some(DocGridType::SnapToChars) => GridKind::SnapToChars,
        _ => GridKind::None,
    };
    let size = app.session.doc.styles.resolve_char(Some("Normal"), &Default::default()).size;
    let grid = DocumentGrid::new(kind, sp.grid_lines_per_page().min(MAX_GRID_COUNT), sp.grid_chars_per_line(size).min(MAX_GRID_COUNT));
    PageSetup {
        width: f64::from(sp.page_w),
        height: f64::from(sp.page_h),
        orientation: if sp.landscape { Orientation::Landscape } else { Orientation::Portrait },
        margins: Margins {
            top: f64::from(sp.margin_top),
            bottom: f64::from(sp.margin_bottom),
            left: f64::from(sp.margin_left),
            right: f64::from(sp.margin_right),
        },
        gutter: f64::from(sp.gutter),
        mirrored: app.session.doc.settings.mirror_margins,
        pages: None,
        vertical_align: valign_in(sp.valign),
        different_first: sp.title_page,
        different_odd_even: app.session.doc.settings.even_odd_headers,
        right_to_left: sp.rtl,
        grid: Some(grid),
    }
}

/// Page Setup on the dialog stack: the framework dialog over the setup, with OK held until the
/// commands ran, so a refusal shows in the dialog.
pub(crate) struct PageSetupHost {
    /// What the dialog shows, in points.
    pub(super) setup: PageSetup,
    /// The setup as opened: only what differs from it is applied.
    was: PageSetup,
    unit: UnitKind,
    held: HeldAnswer<PageSetup>,
    /// The title of the window of its own (a macOS utility panel, `Services::paragraph_window`), when it has one.
    window: Option<String>,
}

impl StackDialog for PageSetupHost {
    type Result = ();

    fn id(&self) -> DialogId {
        dialog_id("pageSetup")
    }

    fn windowed(&self) -> bool {
        self.window.is_some()
    }

    fn window_title(&self) -> Option<String> {
        self.window.clone()
    }

    fn key(&self) -> Option<&str> {
        Some("pageSetup")
    }

    fn confirm(&mut self, _ctx: &egui::Context) -> Option<()> {
        if self.held.is_accepted() {
            return self.held.finish().map(|_| ());
        }
        if !self.held.is_waiting() {
            self.held.file(self.setup.clone());
        }
        None
    }

    fn held_state(&self) -> Option<HeldOk> {
        self.held.state()
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        if self.held.finish().is_some() {
            return Some(DialogResult::Ok(()));
        }
        let bare = self.window.is_some();
        let out = PageSetupDialog::new(Bind::bound(&mut self.setup)).unit(self.unit).layout().direction().held(&mut self.held).bare(bare).show(ui);
        out.closed.map(|_| DialogResult::Cancel)
    }
}

/// The commands for the setup OK filed, as one undo step.
fn apply(app: &mut WordApp, setup: &PageSetup, was: &PageSetup) -> Result<(), String> {
    use wordcraft_engine::cmd::page::sect;
    let size = |s: &PageSetup| (s.width as f32, s.height as f32);
    let m = &setup.margins;
    let landscape = setup.orientation == Orientation::Landscape;
    let mut commands = page_layout_commands(
        app,
        (size(setup), size(was)),
        landscape,
        (m.top as f32, m.bottom as f32, m.left as f32, m.right as f32),
        setup.gutter as f32,
    )
    .map_err(|e| tl!(e).to_string())?;
    let cur = sect(&app.session);
    // Mirror margins and the gutter go with the margins (#1181).
    if let Some((_, v)) = commands.iter_mut().rev().find(|(id, _)| id.as_str() == "layout.margins") {
        v["mirror"] = json!(setup.mirrored);
        if (setup.gutter as f32 - cur.gutter).abs() > f32::EPSILON {
            v["gutter"] = json!(setup.gutter);
        }
    }
    if setup.grid != was.grid
        && let Some(grid) = &setup.grid
    {
        let mut v = json!({"type": grid_name(grid.kind)});
        if Some(grid.lines_per_page) != was.grid.as_ref().map(|g| g.lines_per_page) {
            v["linesPerPage"] = json!(grid.lines_per_page.min(MAX_GRID_COUNT));
        }
        if Some(grid.chars_per_line) != was.grid.as_ref().map(|g| g.chars_per_line) {
            v["charsPerLine"] = json!(grid.chars_per_line.min(MAX_GRID_COUNT));
        }
        commands.push(("layout.documentGrid".to_string(), v));
    }
    if setup.right_to_left != cur.rtl {
        commands.push(("layout.sectionRtl".to_string(), json!({"value": setup.right_to_left})));
    }
    if setup.vertical_align != valign_in(cur.valign) {
        commands.push(("layout.verticalAlign".to_string(), json!({"value": valign_name(setup.vertical_align)})));
    }
    if setup.different_odd_even != app.session.doc.settings.even_odd_headers {
        commands.push(("layout.differentOddEven".to_string(), json!({"value": setup.different_odd_even})));
    }
    if setup.different_first != cur.title_page {
        commands.push(("layout.differentFirstPage".to_string(), json!({"value": setup.different_first})));
    }
    run_as_one_step(app, commands)
}

/// Takes the filed setup, runs it and answers the dialog with the outcome.
fn settle(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(host) = app.dialog_host.get_mut_by_id::<PageSetupHost>(id) else {
        return Settle::Done;
    };
    let Some(setup) = host.held.take() else {
        return Settle::Keep;
    };
    let was = host.was.clone();
    let result = apply(app, &setup, &was).map_err(Label::from);
    if let Some(host) = app.dialog_host.get_mut_by_id::<PageSetupHost>(id) {
        host.held.answer(result);
    }
    Settle::Keep
}

/// Opens Page Setup on the section holding the caret.
pub(crate) fn open(app: &mut WordApp, _name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let setup = read_setup(app);
    let window = app.services.paragraph_window.then(|| crate::i18n::t("Page Setup").to_owned());
    let host = PageSetupHost { was: setup.clone(), setup, unit: crate::options::unit_kind(app.session.units()), held: HeldAnswer::new(), window };
    Some(open_with(app, parent, host, DialogHooks { prepare: None, settle }))
}
