//! The adapter that turns the edit events of a field gesture into undo steps of the session.

use craft::behavior::{EditEvents, Value};
use craft::ui::edit::{StepName, UndoMarks};

use crate::WordApp;

impl UndoMarks for WordApp {
    type Mark = u64;

    fn undo_mark(&self) -> u64 {
        self.session.undo_mark()
    }

    fn revert_to(&mut self, mark: u64) {
        self.session.revert_since(mark);
    }

    /// The folded step keeps the first step's own command label: history labels are English command names that the
    /// chrome translates, so the localized `StepName` is not stored.
    fn squash_since(&mut self, mark: u64, _name: &StepName) {
        self.session.merge_undo_since(mark);
    }
}

/// Feeds a field's events to the window's gesture host: a gesture is one undo step, a cancelled one leaves none.
/// `apply` makes the edit for a proposed value; it may make none, and the next update then starts
/// the gesture's step instead of joining the one before it.
pub(crate) fn apply_edits<T: Value>(app: &mut WordApp, events: EditEvents<T>, apply: impl Fn(&mut WordApp, T)) {
    // `handle` takes the document by `&mut`, so the host leaves its field for the call.
    // PLAN: assumed `WordApp.edits: GestureHost<WordApp>` reachable as `app.edits` (app-hub, H-1)
    let mut host = std::mem::take(&mut app.edits);
    for event in events {
        match event {
            craft::behavior::EditEvent::Begin { id, .. } => {
                app.edits_gesture = Some((id, false));
            }
            craft::behavior::EditEvent::Update { .. } => {}
            _ => {
                app.edits_gesture = None;
            }
        }
        let is_update = matches!(event, craft::behavior::EditEvent::Update { .. });
        let event_id = event.id();
        host.handle(app, event, |app, val| {
            if is_update
                && let Some((active_id, applied)) = app.edits_gesture
                && Some(active_id) == event_id
                && applied
            {
                app.session.join_next_undo();
            }
            let mark = app.session.undo_mark();
            apply(app, val);
            // The gesture counts as applied once a step was recorded for it: an update that ran no
            // command (a value `apply` skips) leaves the next one to start the step, not join the
            // one before the gesture. Joined updates record none, so an applied gesture stays so.
            if is_update
                && let Some((active_id, applied)) = app.edits_gesture
                && Some(active_id) == event_id
                && (applied || app.session.undo_mark() != mark)
            {
                app.edits_gesture = Some((active_id, true));
            }
        });
    }
    app.edits = host;
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::behavior::{CancelReason, EditEvent, GestureId, Mixed};
    use serde_json::json;
    use wordcraft_engine::Session;

    fn app() -> WordApp {
        WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default())
    }

    fn set_margin(app: &mut WordApp, v: Option<f64>) {
        if let Some(v) = v {
            let _ = app.run("layout.margins", json!({"left": v}));
        }
    }

    fn begin(id: GestureId) -> EditEvents<Option<f64>> {
        EditEvents::from(EditEvent::begin(id, Mixed::Same(Some(72.0)), "Margin".into(), None))
    }

    #[test]
    fn a_cancelled_field_gesture_leaves_no_step_and_no_redo() {
        let mut a = app();
        a.run("layout.margins", json!({"left": 80.0})).unwrap();
        a.run("layout.margins", json!({"left": 90.0})).unwrap();
        let (depth, margin) = (a.session.undo_depth(), a.session.doc.last_section.margin_left);

        let id = GestureId::new(1);
        apply_edits(&mut a, begin(id), set_margin);
        apply_edits(&mut a, EditEvents::from(EditEvent::update(id, Some(100.0))), set_margin);
        assert_eq!(a.session.doc.last_section.margin_left, 100.0, "the update is applied as it goes");
        apply_edits(&mut a, EditEvents::from(EditEvent::cancel(id, CancelReason::Escape, None)), set_margin);

        assert_eq!(a.session.undo_depth(), depth, "no step left, none of the earlier ones undone");
        assert_eq!(a.session.doc.last_section.margin_left, margin);
        assert!(!a.session.can_redo());
    }

    #[test]
    fn an_update_that_applies_nothing_does_not_join_the_step_before() {
        let mut a = app();
        a.run("layout.margins", json!({"left": 80.0})).unwrap();
        let depth = a.session.undo_depth();

        let id = GestureId::new(1);
        apply_edits(&mut a, begin(id), set_margin);
        apply_edits(&mut a, EditEvents::from(EditEvent::update(id, None)), set_margin);
        apply_edits(&mut a, EditEvents::from(EditEvent::update(id, Some(100.0))), set_margin);
        apply_edits(&mut a, EditEvents::from(EditEvent::update(id, Some(110.0))), set_margin);
        apply_edits(&mut a, EditEvents::from(EditEvent::commit(id, Mixed::Same(Some(72.0)), Some(120.0))), set_margin);

        assert_eq!(a.session.undo_depth(), depth + 1, "the gesture has a step of its own");
        a.run("edit.undo", json!({})).unwrap();
        assert_eq!(a.session.doc.last_section.margin_left, 80.0, "one Undo takes back the gesture only");
    }

    #[test]
    fn a_committed_field_gesture_is_one_step() {
        let mut a = app();
        a.run("layout.margins", json!({"left": 80.0})).unwrap();
        let depth = a.session.undo_depth();

        let id = GestureId::new(1);
        apply_edits(&mut a, begin(id), set_margin);
        apply_edits(&mut a, EditEvents::from(EditEvent::update(id, Some(100.0))), set_margin);
        apply_edits(&mut a, EditEvents::from(EditEvent::update(id, Some(110.0))), set_margin);
        apply_edits(&mut a, EditEvents::from(EditEvent::commit(id, Mixed::Same(Some(72.0)), Some(120.0))), set_margin);

        assert_eq!(a.session.undo_depth(), depth + 1);
        assert_eq!(a.session.doc.last_section.margin_left, 120.0);
    }
}
