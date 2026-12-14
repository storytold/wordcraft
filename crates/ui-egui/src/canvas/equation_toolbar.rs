//! The compact quick-access toolbar anchored to the equation being edited.

use craft::behavior::kurbo::Point;
use craft::pages::ui::PageBody;
use craft::ui::canvas_controls::TaskBar;
use craft::ui::contract::Show as _;
use egui::{Pos2, Rect, Ui};

use super::{DocLayout, WordApp};

/// Shows the quick toolbar above the visible equation box without changing its hit targets.
pub(crate) fn show(app: &mut WordApp, ui: &mut Ui, layout: &DocLayout, body: &PageBody<'_>) {
    if !app.ui.math_toolbar || app.modal_open() || app.ui.backstage || app.canvas.context_menu_open || app.keytips_active {
        return;
    }
    let Some(m) = app.session.math.as_ref() else {
        app.canvas.math_toolbar_dismissed = None;
        return;
    };
    if app.canvas.math_toolbar_dismissed == Some(m.session) {
        return;
    }
    let session = m.session;
    let Some(bx) = layout.equation_box(&m.at, app.session.page_hint) else { return };
    let Some(page) = body.pages.iter().find(|p| p.page == bx.page) else { return };

    let top_left = page.to_screen(Point::new(f64::from(bx.x), f64::from(bx.base - bx.math.ascent)));
    let bottom_right = page.to_screen(Point::new(f64::from(bx.x + bx.math.width), f64::from(bx.base + bx.math.descent)));
    // The frame's grip is centred on its top-left outline corner, just above the math box. Keep
    // the floating bar's lower edge above that handle instead of letting the two controls cover
    // one another at the same anchor.
    let anchor = Rect::from_min_max(Pos2::new(top_left.x, top_left.y - 16.0), bottom_right);
    if !anchor.is_positive() || !anchor.is_finite() || !anchor.intersects(body.view.rect) {
        return;
    }
    let points: Vec<_> = [anchor.left_top(), anchor.right_top(), anchor.right_bottom(), anchor.left_bottom()]
        .into_iter()
        .map(|corner| body.view.to_doc(corner))
        .collect();
    let shown = TaskBar::selection(crate::tl!("Quick math").to_string(), &points)
        .show(ui, body.view.rect, |ui, _cx| crate::equation_tab::quick_toolbar(ui, app));
    if shown.output.closed {
        app.canvas.math_toolbar_dismissed = Some(session);
    }
}
