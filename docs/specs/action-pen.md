# Natural pen gestures (Action Pen)

Behaviour specification and clean-room record for #5984 and its implementation in #5990. The
ribbon label is **Gesture Pen** (`draw.actionPen`); the name follows the repository's feature
naming rule and avoids another product's feature name.

## Observed behaviour and provenance

The behaviour was observed black-box in Word 365 on Windows (Draw tab), as recorded in
[#5984](https://github.com/storytold/wordcraft/issues/5984): the pen tile's description ("Use
the Action Pen to edit with natural gestures"), the Draw tab's Ruler, Ink to Shape, Ink to Math,
Drawing Canvas and Ink Replay, the pen drop-down's Track Changes for ink edits, and the gestures
— circle to select, a line, diagonal or squiggle through text to delete, a curve touching two
words to join, a vertical line inside a word to split, a caret between words to insert, and a
backwards L to move the rest to a new line. The exact Word build was not recorded. Public
documentation: Microsoft Support,
[Edit your document with natural gestures](https://support.microsoft.com/en-us/office/edit-your-document-with-natural-gestures-7edbcf8e-0004-484d-9b62-501a31c23ee9).

Clean-room record (standards/clean-room.md):

- The observer recorded behaviour only. Captures and observation notes stay in the gitignored
  `plan/` folder and are not committed, published or linked here.
- The implementer worked from that behaviour specification and public documentation, not from
  Word's source, install, strings, icons or assets.
- The UI icon `crates/ui-egui/icons/actionPen.svg` is original work (its own row in
  `ATTRIBUTION.md`); it is not the provenance for the behaviour. All WordCraft strings are ours.
- Thresholds, limits, recognition order, ambiguity rules and the snap rules below are WordCraft's
  own choices, not measurements taken from Word.
- The reusable stroke geometry lives in craft-libs `craft_geom::pen`
  ([storytold/craft-libs#11167](https://github.com/storytold/craft-libs/pull/11167)), with the
  geometry tests; this repository keeps the `Pos`/`StoryRef`/layout text map and editing
  adapters.

## WordCraft behaviour

A stroke drawn with Gesture Pen is classified against the page's laid-out text, bounded to
2,048 points and clamped to the page. Unrecognised, too-small or ambiguous strokes stay ink
(`draw.stroke`) in one undo step. Each recognised gesture is one undo step and leaves no ink.

- **Loop → select.** Words wholly inside the loop are selected; when only part of a word (or
  space-less text) is inside, the enclosed characters are selected. A selection-only gesture
  leaves a saved document clean. Formatting commands use the selection normally.
- **Line, diagonal or squiggle through text → delete.** The contiguous crossed character range
  is deleted through the normal edit path, keeping runs, fields and revisions; hidden text or a
  map gap between crossed characters rejects the stroke (it stays ink).
- **Curve touching two words → join.** The curve must cross no character; the whitespace gap
  between the two words (across rows of the paragraph, including a manual line break) is
  deleted. A rejected cross-out does not fall through to a join.
- **Vertical line inside a word → split.** A space is inserted at the line's position through
  the typing path (tracked when Track Changes is on).
- **Caret between words → insert point.** The caret snaps past gap whitespace to before the next
  word. Text passed through the command's optional `text` seam is typed in the same step; a
  later `text.insert` after the gesture is its own undo step.
- **Backwards L → new line.** The paragraph breaks at the top of the vertical arm, snapping past
  gap whitespace; Enter's content-control rules apply to the resolved target.
- **Track Changes.** Recorded gestures use the existing revision model; Review › Tracking's
  `review.trackChanges` toggle decides whether edits are tracked.
- **Preview.** While drawing, the engine previews the range a loop would select or a cross-out
  would delete, or the caret a swipe would place, with theme accent colours.

## Native pointer, keyboard and accessibility evidence

- **Pointer.** The app-harness tests in `crates/ui-egui/src/canvas/tests.rs` drive real pointer
  events through the canvas:
  `the_action_pen_loop_selects_words_with_the_pointer`,
  `the_action_pen_line_through_text_deletes_with_the_pointer`,
  `the_action_pen_includes_the_release_position_without_a_final_move`,
  `the_action_pen_drops_a_stroke_when_the_layout_changes_mid_stroke` and
  `the_action_pen_drops_a_stroke_when_the_page_moves_mid_stroke`. The engine command tests in
  `crates/engine/src/cmd/draw/tests/action_pen.rs` cover every gesture, undo, save/open and
  Track Changes without the UI.
- **Keyboard.** `the_action_pen_tile_turns_the_action_pen_on`
  (`crates/ui-egui/src/tests/ribbon.rs`) focuses the shared `ToggleButton` and activates it with
  Space; the keytip table names `Gesture Pen` for `draw.actionPen`
  (`crates/ui-egui/src/keytips.rs`).
- **Accessibility.** The same ribbon test finds the tile as AccessKit role Button, label
  `Gesture Pen`, asserts its pressed state (`False` → `True` → `False`) after activation, and
  the shared craft-libs `ToggleButton` guarantees the on/off state reaches AccessKit
  (`crates/ui-widgets/tests/it/buttons.rs::a_toggle_button_reports_pressed_on_and_off` at the
  pinned craft-libs revision). Native screen-reader and capture sessions are not committed;
  the clean-room rule keeps captures in `plan/`.
