//! Touch gesture handling for the document canvas.
//!
//! `egui-winit` and the web backend emit both `Event::Touch` and emulated mouse events
//! (`PointerMoved` / `PointerButton::Primary`) for the primary finger, which turns a touch swipe
//! on the document into a text-selection drag. This module intercepts single-finger touches inside
//! the active document canvas and disambiguates them into four gestures:
//! - **Tap** (released within [`TOUCH_SLOP`] points before [`LONG_PRESS_DURATION`]): forwarded as
//!   an atomic primary click at the tap position.
//! - **Swipe** (moved beyond [`TOUCH_SLOP`] points before [`LONG_PRESS_DURATION`]): converted into
//!   1:1 `Event::MouseWheel` scrolling with momentum glide on release.
//! - **Long-press** (held within [`TOUCH_SLOP`] points for at least [`LONG_PRESS_DURATION`]):
//!   releasing triggers a secondary (right) click for the context menu; dragging selects text
//!   with primary-button drag until release.
//! - **Multi-touch** (2+ fingers): `Event::Touch` passes through to `egui::multi_touch()` for
//!   pinch-to-zoom and two-finger pan while suppressing emulated mouse events.

use std::collections::BTreeMap;
use std::time::Duration;

use egui::{Context, Event, Id, Modifiers, MouseWheelSource, MouseWheelUnit, Order, PointerButton, Popup, Pos2, RawInput, Rect, TouchId, TouchPhase, Vec2, ViewportId};

/// Distance in screen points a finger must travel before a touch becomes a scroll swipe or drag.
const TOUCH_SLOP: f32 = 8.0;

/// Hold duration in seconds before a stationary touch arms long-press (right-click or drag-select).
const LONG_PRESS_DURATION: f64 = 0.45;

/// Minimum release/glide speed in points per second to continue momentum scrolling.
const MIN_INERTIA_SPEED: f32 = 40.0;

/// Maximum release speed in points per second to clamp extreme velocity spikes.
const MAX_INERTIA_SPEED: f32 = 4000.0;

/// Exponential decay rate (per second) for touch momentum scrolling.
const INERTIA_DECAY_RATE: f32 = 5.0;

/// Maximum time gap (seconds) between the last move and lift to trigger momentum.
const MAX_FLICK_AGE: f64 = 0.1;

#[derive(Clone, Copy, Debug)]
struct TouchCanvasTarget {
    rect: Option<Rect>,
    point_factor: f32,
}

impl Default for TouchCanvasTarget {
    fn default() -> Self {
        Self { rect: None, point_factor: 1.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TouchMode {
    Idle,
    Pending {
        id: TouchId,
        start_pos: Pos2,
        last_pos: Pos2,
        start_time: f64,
        last_time: f64,
        modifiers: Modifiers,
    },
    LongPressArmed {
        id: TouchId,
        start_pos: Pos2,
        modifiers: Modifiers,
    },
    Selecting {
        id: TouchId,
        modifiers: Modifiers,
    },
    Scrolling {
        id: TouchId,
        last_pos: Pos2,
        last_time: f64,
        velocity: Vec2,
    },
    MultiTouch,
}

impl Default for TouchMode {
    fn default() -> Self {
        Self::Idle
    }
}

#[derive(Clone, Copy, Debug)]
struct InertiaState {
    velocity: Vec2,
    last_time: f64,
    pos: Pos2,
}

#[derive(Clone, Debug, Default)]
struct TouchScrollState {
    active_touches: BTreeMap<TouchId, Pos2>,
    mode: TouchMode,
    primary_down_forwarded: bool,
    pass_through_touch: Option<TouchId>,
    inertia: Option<InertiaState>,
}

fn target_id(viewport_id: ViewportId) -> Id {
    Id::NULL.with("wordcraft_touch_canvas_target").with(viewport_id)
}

fn state_id(viewport_id: ViewportId) -> Id {
    Id::NULL.with("wordcraft_touch_scroll_state").with(viewport_id)
}

fn clamp_speed(v: Vec2, max: f32) -> Vec2 {
    let len = v.length();
    if len > max { v * (max / len) } else { v }
}

fn is_stylus_force(force: Option<f32>) -> bool {
    // Browsers report Touch.force as 0.0 or 1.0 for fingers; only native backends distinguish pens.
    !cfg!(target_arch = "wasm32") && force.is_some()
}

/// Clears the touch-scrollable canvas target for the current viewport before painting a frame.
pub(crate) fn clear_canvas_target(ctx: &Context) {
    let id = target_id(ctx.viewport_id());
    ctx.data_mut(|d| {
        d.insert_temp(id, TouchCanvasTarget::default());
    });
}

/// Registers the touch-scrollable canvas rectangle and point-scroll factor for the current viewport.
pub(crate) fn set_canvas_target(ctx: &Context, rect: Option<Rect>, point_factor: f32) {
    let id = target_id(ctx.viewport_id());
    let factor = if point_factor.is_finite() && point_factor > 0.01 { point_factor } else { 1.0 };
    ctx.data_mut(|d| {
        d.insert_temp(id, TouchCanvasTarget { rect, point_factor: factor });
    });
}

fn wheel_event(delta: Vec2, point_factor: f32, source: MouseWheelSource) -> Event {
    Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: delta / point_factor.max(0.01),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source,
    }
}

fn emit_click(out_events: &mut Vec<Event>, pos: Pos2, button: PointerButton, modifiers: Modifiers) {
    out_events.push(Event::PointerMoved(pos));
    out_events.push(Event::PointerButton { pos, button, pressed: true, modifiers });
    out_events.push(Event::PointerButton { pos, button, pressed: false, modifiers });
}

fn can_intercept_touch(ctx: &Context, target: TouchCanvasTarget, pos: Pos2) -> bool {
    let Some(rect) = target.rect else {
        return false;
    };
    if !rect.contains(pos) || Popup::is_any_open(ctx) {
        return false;
    }
    ctx.layer_id_at(pos).is_none_or(|layer| layer.order == Order::Background)
}

fn push_pointer_button(state: &mut TouchScrollState, out_events: &mut Vec<Event>, event: Event) {
    if let Event::PointerButton { button: PointerButton::Primary, pressed, .. } = &event {
        state.primary_down_forwarded = *pressed;
    }
    out_events.push(event);
}

/// Processes raw input events for `raw.viewport_id` to convert single-finger canvas swipes into
/// smooth 1:1 scrolling with momentum, while preserving taps, long-press right-click,
/// long-press drag-selection, and multi-touch gestures.
pub fn process_raw_input(ctx: &Context, raw: &mut RawInput) {
    let viewport_id = raw.viewport_id;
    let target: TouchCanvasTarget = ctx.data(|d| d.get_temp(target_id(viewport_id))).unwrap_or_default();
    let now = raw.time.unwrap_or_else(|| ctx.input(|i| i.time));
    let current_modifiers = ctx.input(|i| i.modifiers);
    let mut state: TouchScrollState = ctx.data_mut(|d| d.get_temp(state_id(viewport_id))).unwrap_or_default();

    if let TouchMode::Pending { id, start_pos, start_time, modifiers, .. } = state.mode
        && now - start_time >= LONG_PRESS_DURATION
    {
        state.mode = TouchMode::LongPressArmed { id, start_pos, modifiers };
    }

    let incoming = std::mem::take(&mut raw.events);
    // Web backends emit PointerButton(Primary, pressed: true) *before* Event::Touch(Start) in the
    // same frame. Pre-scan so we suppress that press even when it precedes Touch(Start).
    let pre_touch_intercept = matches!(state.mode, TouchMode::Idle)
        && state.active_touches.is_empty()
        && incoming.iter().any(|e| {
            matches!(
                e,
                Event::Touch { phase: TouchPhase::Start, pos, force, .. }
                    if !is_stylus_force(*force) && can_intercept_touch(ctx, target, *pos)
            )
        });

    let mut out_events = Vec::with_capacity(incoming.len() + 4);
    let mut suppress_emulated_pointer = !matches!(state.mode, TouchMode::Idle | TouchMode::Selecting { .. }) || pre_touch_intercept;

    for event in incoming {
        match event {
            Event::Touch { device_id, id, phase, pos, force } => {
                out_events.push(Event::Touch { device_id, id, phase, pos, force });
                match phase {
                    TouchPhase::Start => {
                        state.inertia = None;
                        let prior_first = state.active_touches.iter().next().map(|(tid, p)| (*tid, *p));
                        state.active_touches.insert(id, pos);
                        if state.active_touches.len() >= 2 {
                            // Preserve an active pass-through touch (outside canvas or stylus) when a
                            // second finger lands elsewhere; otherwise end any forwarded drag at the
                            // first finger's own position before entering MultiTouch.
                            if state.pass_through_touch.is_some() {
                                suppress_emulated_pointer = false;
                            } else {
                                if state.primary_down_forwarded
                                    && let Some((_, first_pos)) = prior_first
                                {
                                    push_pointer_button(
                                        &mut state,
                                        &mut out_events,
                                        Event::PointerButton {
                                            pos: first_pos,
                                            button: PointerButton::Primary,
                                            pressed: false,
                                            modifiers: current_modifiers,
                                        },
                                    );
                                }
                                state.mode = TouchMode::MultiTouch;
                                suppress_emulated_pointer = true;
                            }
                        } else if !is_stylus_force(force) && can_intercept_touch(ctx, target, pos) {
                            state.pass_through_touch = None;
                            state.mode = TouchMode::Pending {
                                id,
                                start_pos: pos,
                                last_pos: pos,
                                start_time: now,
                                last_time: now,
                                modifiers: current_modifiers,
                            };
                            ctx.request_repaint_after(Duration::from_secs_f64(LONG_PRESS_DURATION + 0.01));
                            suppress_emulated_pointer = true;
                        } else {
                            state.pass_through_touch = Some(id);
                            state.mode = TouchMode::Idle;
                            suppress_emulated_pointer = false;
                        }
                    }
                    TouchPhase::Move => {
                        state.active_touches.insert(id, pos);
                        if state.pass_through_touch == Some(id) {
                            suppress_emulated_pointer = false;
                            continue;
                        }
                        match &mut state.mode {
                            TouchMode::Pending { id: pid, start_pos, last_pos, start_time, last_time, modifiers } if *pid == id => {
                                if pos.distance(*start_pos) > TOUCH_SLOP {
                                    let delta = pos - *start_pos;
                                    let step = pos - *last_pos;
                                    let dt = if now > *last_time { (now - *last_time) as f32 } else { raw.predicted_dt.max(1.0 / 120.0) };
                                    let velocity = clamp_speed(step / dt, MAX_INERTIA_SPEED);
                                    if delta != Vec2::ZERO {
                                        out_events.push(wheel_event(delta, target.point_factor, MouseWheelSource::Trackpad));
                                    }
                                    state.mode = TouchMode::Scrolling { id, last_pos: pos, last_time: now, velocity };
                                } else if now - *start_time >= LONG_PRESS_DURATION {
                                    state.mode = TouchMode::LongPressArmed {
                                        id,
                                        start_pos: *start_pos,
                                        modifiers: *modifiers,
                                    };
                                } else {
                                    *last_pos = pos;
                                    *last_time = now;
                                }
                                suppress_emulated_pointer = true;
                            }
                            TouchMode::LongPressArmed { id: lid, start_pos, modifiers } if *lid == id => {
                                if pos.distance(*start_pos) > TOUCH_SLOP {
                                    let start = *start_pos;
                                    let mods = *modifiers;
                                    out_events.push(Event::PointerMoved(start));
                                    push_pointer_button(
                                        &mut state,
                                        &mut out_events,
                                        Event::PointerButton {
                                            pos: start,
                                            button: PointerButton::Primary,
                                            pressed: true,
                                            modifiers: mods,
                                        },
                                    );
                                    out_events.push(Event::PointerMoved(pos));
                                    state.mode = TouchMode::Selecting { id, modifiers: mods };
                                    suppress_emulated_pointer = false;
                                } else {
                                    suppress_emulated_pointer = true;
                                }
                            }
                            TouchMode::Selecting { id: sid, .. } if *sid == id => {
                                suppress_emulated_pointer = false;
                            }
                            TouchMode::Scrolling { id: sid, last_pos, last_time, velocity } if *sid == id => {
                                let delta = pos - *last_pos;
                                let dt = if now > *last_time { (now - *last_time) as f32 } else { raw.predicted_dt.max(1.0 / 120.0) };
                                if delta != Vec2::ZERO {
                                    out_events.push(wheel_event(delta, target.point_factor, MouseWheelSource::Trackpad));
                                    let inst = clamp_speed(delta / dt, MAX_INERTIA_SPEED);
                                    *velocity = *velocity * 0.4 + inst * 0.6;
                                }
                                *last_pos = pos;
                                *last_time = now;
                                suppress_emulated_pointer = true;
                            }
                            TouchMode::MultiTouch => {
                                suppress_emulated_pointer = true;
                            }
                            _ => {}
                        }
                    }
                    TouchPhase::End | TouchPhase::Cancel => {
                        state.active_touches.remove(&id);
                        if state.pass_through_touch == Some(id) {
                            state.pass_through_touch = None;
                            suppress_emulated_pointer = false;
                            continue;
                        }
                        match state.mode {
                            TouchMode::Pending { id: pid, start_time, modifiers, .. } if pid == id => {
                                if phase == TouchPhase::End {
                                    let button = if now - start_time >= LONG_PRESS_DURATION {
                                        PointerButton::Secondary
                                    } else {
                                        PointerButton::Primary
                                    };
                                    emit_click(&mut out_events, pos, button, modifiers);
                                }
                                state.mode = TouchMode::Idle;
                                suppress_emulated_pointer = true;
                            }
                            TouchMode::LongPressArmed { id: lid, modifiers, .. } if lid == id => {
                                if phase == TouchPhase::End {
                                    emit_click(&mut out_events, pos, PointerButton::Secondary, modifiers);
                                }
                                state.mode = TouchMode::Idle;
                                suppress_emulated_pointer = true;
                            }
                            TouchMode::Selecting { id: sid, modifiers } if sid == id => {
                                if phase == TouchPhase::Cancel && state.primary_down_forwarded {
                                    push_pointer_button(
                                        &mut state,
                                        &mut out_events,
                                        Event::PointerButton {
                                            pos,
                                            button: PointerButton::Primary,
                                            pressed: false,
                                            modifiers,
                                        },
                                    );
                                }
                                state.mode = TouchMode::Idle;
                                suppress_emulated_pointer = false;
                            }
                            TouchMode::Scrolling { id: sid, last_time, velocity, .. } if sid == id => {
                                if phase == TouchPhase::End
                                    && (now - last_time) < MAX_FLICK_AGE
                                    && velocity.length() > MIN_INERTIA_SPEED
                                {
                                    state.inertia = Some(InertiaState {
                                        velocity: clamp_speed(velocity, MAX_INERTIA_SPEED),
                                        last_time: now,
                                        pos,
                                    });
                                    ctx.request_repaint_of(viewport_id);
                                }
                                state.mode = TouchMode::Idle;
                                suppress_emulated_pointer = true;
                            }
                            TouchMode::MultiTouch => {
                                if state.active_touches.is_empty() {
                                    state.mode = TouchMode::Idle;
                                }
                                suppress_emulated_pointer = true;
                            }
                            TouchMode::Idle | TouchMode::Pending { .. } | TouchMode::LongPressArmed { .. } | TouchMode::Selecting { .. } | TouchMode::Scrolling { .. } => {}
                        }
                    }
                }
            }
            Event::PointerButton { button: PointerButton::Primary, .. } if suppress_emulated_pointer => {}
            other => {
                if matches!(
                    other,
                    Event::MouseWheel { .. } | Event::Key { .. } | Event::PointerButton { pressed: true, .. }
                ) {
                    state.inertia = None;
                }
                push_pointer_button(&mut state, &mut out_events, other);
            }
        }
    }

    if let TouchMode::Pending { start_time, .. } = state.mode {
        let remaining = (LONG_PRESS_DURATION - (now - start_time)).max(0.01);
        ctx.request_repaint_after(Duration::from_secs_f64(remaining));
    }

    if matches!(state.mode, TouchMode::Idle)
        && let Some(mut inertia) = state.inertia
    {
        let dt = (now - inertia.last_time).clamp(0.0, 0.05) as f32;
        inertia.last_time = now;
        if dt > 0.0 {
            let delta = inertia.velocity * dt;
            if delta != Vec2::ZERO {
                // Keep a routing position on momentum frames after PointerGone cleared latest_pos,
                // without overriding a real mouse move in the same frame.
                if !out_events.iter().any(|e| matches!(e, Event::PointerMoved(_))) {
                    out_events.push(Event::PointerMoved(inertia.pos));
                }
                out_events.push(wheel_event(delta, target.point_factor, MouseWheelSource::Momentum));
            }
            inertia.velocity *= (-INERTIA_DECAY_RATE * dt).exp();
        }
        if inertia.velocity.length() < MIN_INERTIA_SPEED {
            state.inertia = None;
        } else {
            state.inertia = Some(inertia);
            ctx.request_repaint_of(viewport_id);
        }
    }

    raw.events = out_events;
    ctx.data_mut(|d| d.insert_temp(state_id(viewport_id), state));
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{TouchDeviceId, pos2, vec2};

    fn touch_event(id: u64, phase: TouchPhase, pos: Pos2) -> Event {
        Event::Touch {
            device_id: TouchDeviceId(1),
            id: TouchId(id),
            phase,
            pos,
            force: None,
        }
    }

    fn setup_ctx(rect: Option<Rect>, point_factor: f32) -> Context {
        let ctx = Context::default();
        set_canvas_target(&ctx, rect, point_factor);
        ctx
    }

    #[test]
    fn tap_inside_canvas_emits_atomic_click() {
        let ctx = setup_ctx(Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(500.0, 500.0))), 4.0);
        let p = pos2(100.0, 120.0);

        let mut raw = RawInput {
            time: Some(1.0),
            events: vec![
                touch_event(1, TouchPhase::Start, p),
                Event::PointerMoved(p),
                Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw);
        assert!(
            !raw.events.iter().any(|e| matches!(e, Event::PointerButton { .. })),
            "press must be held while touch is pending"
        );

        let mut raw_end = RawInput {
            time: Some(1.05),
            events: vec![
                touch_event(1, TouchPhase::End, pos2(102.0, 121.0)),
                Event::PointerButton { pos: pos2(102.0, 121.0), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw_end);
        let presses: Vec<bool> = raw_end
            .events
            .iter()
            .filter_map(|e| match e {
                Event::PointerButton { button: PointerButton::Primary, pressed, .. } => Some(*pressed),
                _ => None,
            })
            .collect();
        assert_eq!(presses, vec![true, false]);
    }

    #[test]
    fn browser_pointer_before_touch_start_is_suppressed_during_swipe() {
        let ctx = setup_ctx(Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(500.0, 500.0))), 1.0);
        let p = pos2(100.0, 200.0);

        // Browser ordering: PointerMoved + PointerButton(true) BEFORE Touch(Start).
        let mut raw1 = RawInput {
            time: Some(1.0),
            events: vec![
                Event::PointerMoved(p),
                Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
                touch_event(1, TouchPhase::Start, p),
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw1);
        assert!(!raw1.events.iter().any(|e| matches!(e, Event::PointerButton { .. })));

        let p2 = pos2(100.0, 150.0);
        let mut raw2 = RawInput {
            time: Some(1.02),
            events: vec![Event::PointerMoved(p2), touch_event(1, TouchPhase::Move, p2)],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw2);
        assert!(raw2.events.iter().any(|e| matches!(e, Event::MouseWheel { .. })));

        let mut raw3 = RawInput {
            time: Some(1.04),
            events: vec![
                Event::PointerButton { pos: p2, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
                touch_event(1, TouchPhase::End, p2),
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw3);
        assert!(!raw3.events.iter().any(|e| matches!(e, Event::PointerButton { .. })));
    }

    #[test]
    fn pass_through_outside_canvas_preserves_release_when_second_finger_starts() {
        let ctx = setup_ctx(Some(Rect::from_min_max(pos2(0.0, 100.0), pos2(500.0, 500.0))), 1.0);
        let p1 = pos2(50.0, 20.0);
        let p2 = pos2(200.0, 200.0);

        let mut raw1 = RawInput {
            time: Some(1.0),
            events: vec![
                touch_event(1, TouchPhase::Start, p1),
                Event::PointerMoved(p1),
                Event::PointerButton { pos: p1, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw1);
        assert!(raw1.events.iter().any(|e| matches!(e, Event::PointerButton { pressed: true, .. })));

        let mut raw2 = RawInput {
            time: Some(1.02),
            events: vec![touch_event(2, TouchPhase::Start, p2)],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw2);

        let mut raw3 = RawInput {
            time: Some(1.04),
            events: vec![
                touch_event(1, TouchPhase::End, p1),
                Event::PointerButton { pos: p1, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw3);
        assert!(raw3.events.iter().any(|e| matches!(e, Event::PointerButton { pressed: false, .. })));
    }

    #[test]
    fn long_press_release_emits_secondary_click() {
        let ctx = setup_ctx(Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(500.0, 500.0))), 1.0);
        let p = pos2(100.0, 120.0);

        let mut raw = RawInput {
            time: Some(1.0),
            events: vec![
                touch_event(1, TouchPhase::Start, p),
                Event::PointerMoved(p),
                Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw);

        let mut raw_end = RawInput {
            time: Some(1.5),
            events: vec![
                touch_event(1, TouchPhase::End, p),
                Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw_end);
        let secondary: Vec<bool> = raw_end
            .events
            .iter()
            .filter_map(|e| match e {
                Event::PointerButton { button: PointerButton::Secondary, pressed, .. } => Some(*pressed),
                _ => None,
            })
            .collect();
        assert_eq!(secondary, vec![true, false]);
    }

    #[test]
    fn long_press_drag_emits_primary_drag_selection() {
        let ctx = setup_ctx(Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(500.0, 500.0))), 1.0);
        let p = pos2(100.0, 120.0);

        let mut raw1 = RawInput {
            time: Some(1.0),
            events: vec![
                touch_event(1, TouchPhase::Start, p),
                Event::PointerMoved(p),
                Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw1);

        let p2 = pos2(180.0, 120.0);
        let mut raw2 = RawInput {
            time: Some(1.5),
            events: vec![
                touch_event(1, TouchPhase::Move, p2),
                Event::PointerMoved(p2),
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw2);
        assert!(!raw2.events.iter().any(|e| matches!(e, Event::MouseWheel { .. })));
        assert!(raw2.events.iter().any(|e| matches!(
            e,
            Event::PointerButton { button: PointerButton::Primary, pressed: true, .. }
        )));

        let mut raw3 = RawInput {
            time: Some(1.6),
            events: vec![
                touch_event(1, TouchPhase::End, p2),
                Event::PointerButton { pos: p2, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw3);
        assert!(raw3.events.iter().any(|e| matches!(
            e,
            Event::PointerButton { button: PointerButton::Primary, pressed: false, .. }
        )));
    }

    #[test]
    fn swipe_inside_canvas_emits_scaled_wheel_and_inertia_with_routing_pos() {
        let ctx = setup_ctx(Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(500.0, 500.0))), 4.0);

        let mut raw1 = RawInput {
            time: Some(2.0),
            events: vec![
                touch_event(1, TouchPhase::Start, pos2(100.0, 200.0)),
                Event::PointerMoved(pos2(100.0, 200.0)),
                Event::PointerButton { pos: pos2(100.0, 200.0), button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw1);

        let mut raw2 = RawInput {
            time: Some(2.02),
            events: vec![
                touch_event(1, TouchPhase::Move, pos2(100.0, 160.0)),
                Event::PointerMoved(pos2(100.0, 160.0)),
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw2);
        assert!(raw2.events.iter().any(|e| matches!(e, Event::PointerMoved(_))));
        let wheel_deltas: Vec<Vec2> = raw2
            .events
            .iter()
            .filter_map(|e| match e {
                Event::MouseWheel { delta, .. } => Some(*delta),
                _ => None,
            })
            .collect();
        assert_eq!(wheel_deltas, vec![vec2(0.0, -10.0)]);

        let mut raw3 = RawInput {
            time: Some(2.03),
            events: vec![
                touch_event(1, TouchPhase::End, pos2(100.0, 160.0)),
                Event::PointerButton { pos: pos2(100.0, 160.0), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
                Event::PointerGone,
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw3);
        assert!(!raw3.events.iter().any(|e| matches!(e, Event::PointerButton { .. })));

        // Next frame should emit PointerMoved + momentum wheel scroll.
        let mut raw4 = RawInput { time: Some(2.05), ..Default::default() };
        process_raw_input(&ctx, &mut raw4);
        assert!(raw4.events.iter().any(|e| matches!(e, Event::PointerMoved(p) if *p == pos2(100.0, 160.0))));
        assert!(raw4.events.iter().any(|e| matches!(e, Event::MouseWheel { delta, .. } if delta.y < 0.0)));
    }

    #[test]
    fn touch_outside_canvas_passes_through_as_pointer() {
        let ctx = setup_ctx(Some(Rect::from_min_max(pos2(0.0, 100.0), pos2(500.0, 500.0))), 1.0);
        let p = pos2(50.0, 20.0);
        let mut raw = RawInput {
            time: Some(1.0),
            events: vec![
                touch_event(1, TouchPhase::Start, p),
                Event::PointerMoved(p),
                Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw);
        assert!(raw.events.iter().any(|e| matches!(e, Event::PointerButton { pressed: true, .. })));
    }

    #[test]
    fn two_finger_touch_passes_touch_events_without_single_finger_wheel() {
        let ctx = setup_ctx(Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(500.0, 500.0))), 1.0);
        let mut raw = RawInput {
            time: Some(1.0),
            events: vec![
                touch_event(1, TouchPhase::Start, pos2(100.0, 200.0)),
                touch_event(2, TouchPhase::Start, pos2(200.0, 200.0)),
                touch_event(1, TouchPhase::Move, pos2(100.0, 150.0)),
                Event::PointerMoved(pos2(100.0, 150.0)),
            ],
            ..Default::default()
        };
        process_raw_input(&ctx, &mut raw);
        assert!(!raw.events.iter().any(|e| matches!(e, Event::MouseWheel { .. })));
        assert_eq!(raw.events.iter().filter(|e| matches!(e, Event::Touch { .. })).count(), 3);
    }

    #[test]
    fn e2e_canvas_touch_swipe_scrolls_and_glides_without_selecting_text() {
        let mut a = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        for i in 0..40 {
            a.run("text.insert", crate::json!({"text": format!("Line {i} sample text for touch scrolling.\n")})).unwrap();
        }
        a.run("layout.break", crate::json!({"kind": "page"})).unwrap();
        a.run("text.insert", crate::json!({"text": "Page 2 content."})).unwrap();
        a.run("view.commentsPane", crate::json!({"value": false})).unwrap();

        let mut h = crate::test_harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .with_step_dt(1.0 / 60.0)
            .build_eframe(|_| a);
        h.run_steps(2);

        let _ = h.state_mut().run("caret.documentStart", crate::json!({}));
        h.run_steps(2);
        let start_offset = h.state().canvas.view.offset;
        let start_sel = h.state().session.sel.clone();
        let center = h.state().canvas.shown.view.center();

        h.event(touch_event(1, TouchPhase::Start, center));
        h.event(Event::PointerMoved(center));
        h.event(Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);

        let moved = pos2(center.x, center.y - 120.0);
        h.event(touch_event(1, TouchPhase::Move, moved));
        h.event(Event::PointerMoved(moved));
        h.run_steps(1);

        h.event(touch_event(1, TouchPhase::End, moved));
        h.event(Event::PointerButton {
            pos: moved,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        h.event(Event::PointerGone);
        h.run_steps(1);

        let after_lift = h.state().canvas.view.offset;
        assert!(
            after_lift.1 > start_offset.1,
            "touch swipe should scroll document down: {after_lift:?} vs {start_offset:?}"
        );

        // Momentum frames after PointerGone should continue scrolling the canvas.
        h.run_steps(3);
        let after_glide = h.state().canvas.view.offset;
        assert!(
            after_glide.1 > after_lift.1,
            "momentum after PointerGone should continue scrolling: {after_glide:?} vs {after_lift:?}"
        );
        assert!(
            h.state().session.sel.is_collapsed(),
            "touch swipe must not select text: {:?}",
            h.state().session.sel
        );
        assert_eq!(h.state().session.sel, start_sel);
    }

    #[test]
    fn e2e_tap_a_then_tap_b_moves_caret_without_selecting() {
        let mut a = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        a.run("text.insert", crate::json!({"text": "Hello world from WordCraft touch test.\nSecond line of text here."})).unwrap();
        a.run("view.commentsPane", crate::json!({"value": false})).unwrap();

        let mut h = crate::test_harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .with_step_dt(1.0 / 60.0)
            .build_eframe(|_| a);
        h.run_steps(2);

        let page_rect = h.state().canvas.shown.pages[0].rect;
        let pos_a = pos2(page_rect.min.x + 120.0, page_rect.min.y + 110.0);
        let pos_b = pos2(page_rect.min.x + 220.0, page_rect.min.y + 110.0);

        h.event(touch_event(1, TouchPhase::Start, pos_a));
        h.event(Event::PointerMoved(pos_a));
        h.event(Event::PointerButton { pos: pos_a, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(1);
        assert!(h.state().session.sel.is_collapsed());

        h.event(touch_event(1, TouchPhase::End, pos_a));
        h.event(Event::PointerButton { pos: pos_a, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(1);
        assert!(h.state().session.sel.is_collapsed());
        let caret_a = h.state().session.sel.focus.clone();

        h.event(touch_event(2, TouchPhase::Start, pos_b));
        h.event(Event::PointerMoved(pos_b));
        h.event(Event::PointerButton { pos: pos_b, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(1);
        assert!(h.state().session.sel.is_collapsed(), "Start at B must not select A..B");

        h.event(touch_event(2, TouchPhase::End, pos_b));
        h.event(Event::PointerButton { pos: pos_b, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(1);
        assert!(h.state().session.sel.is_collapsed(), "End at B must not select A..B");
        assert_ne!(h.state().session.sel.focus, caret_a, "caret should move from A to B");
    }
}
