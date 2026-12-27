//! Default touch-mode gestures (virtual mouse OFF).
//!
//! Port of NimbusVN's shared `TouchGesture`
//! (`engine/common/platform/PlatformHost.cpp`): raw finger events are
//! translated into mouse / wheel / menu commands in game-canvas coordinates:
//!
//! * single tap (< 12px movement) — left click at the touch point
//! * single-finger drag — move (hover) the mouse pointer, no click on release
//! * hold still ≥ 150 ms — the left button becomes pressed at that point
//! * hold ≥ 350 ms then drag — hold the left button and drag (sliders etc.)
//! * releasing after dragging beyond 12px does not synthesize a click
//! * two-finger tap — right click
//! * two-finger vertical slide — mouse wheel (40px per notch)
//! * three-finger touch — open the in-game menu

use std::collections::HashMap;

use egui::{Pos2, TouchPhase};

use crate::engine::EngineCommand;

/// Tap jitter tolerance: beyond this the gesture is a hover drag, not a click.
const TAP_SLOP: f32 = 12.0;
/// During the long-press window, drifting beyond this makes it a hover drag.
const DRAG_CANCEL: f32 = 4.0;
/// After the long-press window, moving this far starts a held-button drag.
const DRAG_START: f32 = 6.0;
/// Two-finger drag distance per wheel notch.
const SCROLL_STEP: f32 = 40.0;
/// Hold this long (then move) to start a held-button drag.
const LONG_PRESS_MS: u64 = 350;
/// Hold this long (without moving) to press the left button.
const HOLD_PRESS_MS: u64 = 150;
/// Minimum interval between Move commands while dragging fast.
const MOVE_SEND_INTERVAL_MS: u64 = 8;

#[derive(Clone, Copy, Default)]
struct Finger {
    x: f32,
    y: f32,
    start_x: f32,
    start_y: f32,
    down_ms: u64,
    last_move_ms: u64,
    moved: bool,
    drag_moved: bool,
    drag_cancelled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Single,
    Multi,
}

pub struct TouchGesture {
    fingers: HashMap<u64, Finger>,
    state: State,
    left_down: bool,
    /// Last pointer position of the held left button (for release).
    left_x: f32,
    left_y: f32,
    multi_scrolled: bool,
    anchor_y: f32,
    scroll_accum: f32,
}

impl Default for TouchGesture {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchGesture {
    pub fn new() -> Self {
        Self {
            fingers: HashMap::new(),
            state: State::Idle,
            left_down: false,
            left_x: 0.0,
            left_y: 0.0,
            multi_scrolled: false,
            anchor_y: 0.0,
            scroll_accum: 0.0,
        }
    }

    fn reset_locked(&mut self) {
        self.fingers.clear();
        self.state = State::Idle;
        self.left_down = false;
        self.multi_scrolled = false;
        self.anchor_y = 0.0;
        self.scroll_accum = 0.0;
    }

    fn release_held_button(&mut self, generate_click: bool, out: &mut Vec<EngineCommand>) {
        if !self.left_down {
            return;
        }
        self.left_down = false;
        let (x, y) = (self.left_x, self.left_y);
        emit_button(out, 0, false, x, y, generate_click);
    }

    fn centroid(&self) -> (f32, f32) {
        if self.fingers.is_empty() {
            return (0.0, 0.0);
        }
        let mut sx = 0.0f32;
        let mut sy = 0.0f32;
        for f in self.fingers.values() {
            sx += f.x;
            sy += f.y;
        }
        let n = self.fingers.len() as f32;
        (sx / n, sy / n)
    }

    /// Drop every in-progress gesture (left button released without click).
    pub fn reset(&mut self, out: &mut Vec<EngineCommand>) {
        self.release_held_button(false, out);
        self.reset_locked();
    }

    pub fn down(&mut self, id: u64, x: f32, y: f32, now_ms: u64, out: &mut Vec<EngineCommand>) {
        if self.fingers.is_empty() {
            self.reset_locked();
        }
        // A new finger pressed while the left button is still held from the
        // previous one: release it first so the button never sticks.
        self.release_held_button(false, out);

        self.fingers.insert(
            id,
            Finger {
                x,
                y,
                start_x: x,
                start_y: y,
                down_ms: now_ms,
                last_move_ms: now_ms,
                ..Finger::default()
            },
        );

        match self.fingers.len() {
            1 => {
                self.state = State::Single;
                // Move the pointer to the touch point right away: phones have
                // no hover, so holding still equals "park the mouse there".
                emit_move(out, x, y);
            }
            2 => {
                self.state = State::Multi;
                self.multi_scrolled = false;
                let (cx, cy) = self.centroid();
                self.anchor_y = cy;
                self.scroll_accum = 0.0;
                emit_move(out, cx, cy);
            }
            _ => {
                // Third finger: open the in-game menu and drop the gesture.
                out.push(EngineCommand::ShowMenu);
                self.fingers.clear();
                self.state = State::Idle;
                self.left_down = false;
                self.multi_scrolled = false;
                self.anchor_y = 0.0;
                self.scroll_accum = 0.0;
            }
        }
    }

    pub fn move_to(&mut self, id: u64, x: f32, y: f32, now_ms: u64, out: &mut Vec<EngineCommand>) {
        let Some(f) = self.fingers.get_mut(&id) else {
            return;
        };
        f.x = x;
        f.y = y;

        if self.state == State::Multi && self.fingers.len() == 2 {
            // Two fingers held and moved -> wheel (one notch per 40px).
            let (cx, cy) = self.centroid();
            let delta = cy - self.anchor_y;
            self.anchor_y = cy;
            self.scroll_accum += delta;
            if self.scroll_accum >= SCROLL_STEP {
                // Fingers moved down = content follows = wheel up (-120).
                emit_wheel(out, 1, cx, cy);
                self.scroll_accum -= SCROLL_STEP;
                self.multi_scrolled = true;
            } else if self.scroll_accum <= -SCROLL_STEP {
                emit_wheel(out, -1, cx, cy);
                self.scroll_accum += SCROLL_STEP;
                self.multi_scrolled = true;
            }
            self.scroll_accum = self
                .scroll_accum
                .clamp(-SCROLL_STEP, SCROLL_STEP);
            return;
        }

        if self.state != State::Single {
            return;
        }

        let Some(f) = self.fingers.get_mut(&id) else {
            return;
        };
        let move_dx = x - f.start_x;
        let move_dy = y - f.start_y;
        let move_dist2 = move_dx * move_dx + move_dy * move_dy;

        // Moved during the long-press window -> this gesture is a hover drag
        // and can never become a button-drag later.
        if !self.left_down
            && !f.moved
            && !f.drag_cancelled
            && now_ms.saturating_sub(f.down_ms) < LONG_PRESS_MS
            && move_dist2 > DRAG_CANCEL * DRAG_CANCEL
        {
            f.drag_cancelled = true;
        }

        // While the button is held, note whether the finger really dragged
        // away (decides whether release synthesizes a click).
        if self.left_down && move_dist2 > TAP_SLOP * TAP_SLOP {
            f.drag_moved = true;
        }

        // Hold still past LONG_PRESS_MS, then move -> held-left drag.
        if !self.left_down
            && !f.moved
            && !f.drag_cancelled
            && now_ms.saturating_sub(f.down_ms) >= LONG_PRESS_MS
        {
            if move_dist2 < DRAG_START * DRAG_START {
                return; // not moving yet; keep waiting
            }
            let (sx, sy) = (f.start_x, f.start_y);
            let (nx, ny) = (x, y);
            self.left_down = true;
            f.drag_moved = move_dist2 > TAP_SLOP * TAP_SLOP;
            f.moved = true;
            f.last_move_ms = now_ms;
            self.left_x = nx;
            self.left_y = ny;
            emit_button(out, 0, true, sx, sy, true);
            emit_move(out, nx, ny);
            return;
        }

        if !f.moved {
            if move_dist2 < TAP_SLOP * TAP_SLOP {
                return; // within tap tolerance: don't jitter the pointer
            }
            f.moved = true;
        }
        if self.left_down {
            self.left_x = x;
            self.left_y = y;
        }
        // Throttle: fast swipes would otherwise flood the command queue.
        if now_ms.saturating_sub(f.last_move_ms) < MOVE_SEND_INTERVAL_MS {
            return;
        }
        f.last_move_ms = now_ms;
        emit_move(out, x, y);
    }

    pub fn up(&mut self, id: u64, x: f32, y: f32, now_ms: u64, out: &mut Vec<EngineCommand>) {
        let _ = now_ms;
        let count = self.fingers.len();
        let Some(f) = self.fingers.get_mut(&id) else {
            return;
        };
        f.x = x;
        f.y = y;

        if count == 1 {
            let (start_x, start_y, moved, drag_moved) =
                (f.start_x, f.start_y, f.moved, f.drag_moved);
            if self.state == State::Single {
                if self.left_down {
                    emit_move(out, x, y);
                    let dx = x - start_x;
                    let dy = y - start_y;
                    let is_click = !drag_moved && dx * dx + dy * dy <= TAP_SLOP * TAP_SLOP;
                    self.left_down = false;
                    emit_button(out, 0, false, x, y, is_click);
                } else if !moved {
                    // Tap: move to the lift point, then press + release.
                    emit_move(out, x, y);
                    emit_button(out, 0, true, x, y, true);
                    emit_button(out, 0, false, x, y, true);
                } else {
                    // Drag ended: park the pointer, no button release.
                    emit_move(out, x, y);
                }
                self.reset_locked();
                return;
            }
            if self.state == State::Multi {
                // Two-finger tap -> right click unless the fingers scrolled.
                if !self.multi_scrolled {
                    emit_button(out, 1, true, x, y, true);
                    emit_button(out, 1, false, x, y, true);
                }
                self.reset_locked();
                return;
            }
            self.reset_locked();
            return;
        }

        // Other fingers still down: drop this one and stay in Multi.
        self.fingers.remove(&id);
    }

    pub fn cancel(&mut self, id: u64, _now_ms: u64, out: &mut Vec<EngineCommand>) {
        if !self.fingers.contains_key(&id) {
            return;
        }
        // Interrupted mid-drag: release the left button first.
        self.release_held_button(false, out);
        self.fingers.remove(&id);
        if self.fingers.is_empty() {
            self.reset_locked();
        } else if self.fingers.len() == 1 {
            // One finger left: treat as single, but never as a tap.
            self.state = State::Single;
            self.left_down = false;
            if let Some(f) = self.fingers.values_mut().next() {
                f.moved = true;
            }
        } else {
            self.state = State::Multi;
        }
    }

    /// Periodic tick: holding one finger still for 150 ms presses the left
    /// button in place (so the user can then drag things that need a held
    /// button without waiting for the 350 ms long-press move).
    pub fn tick(&mut self, now_ms: u64, out: &mut Vec<EngineCommand>) {
        if self.left_down || self.state != State::Single || self.fingers.len() != 1 {
            return;
        }
        let Some(f) = self.fingers.values().next().copied() else {
            return;
        };
        if f.moved || f.drag_cancelled {
            return;
        }
        if now_ms.saturating_sub(f.down_ms) < HOLD_PRESS_MS {
            return;
        }
        self.left_down = true;
        self.left_x = f.start_x;
        self.left_y = f.start_y;
        emit_button(out, 0, true, f.start_x, f.start_y, true);
        emit_move(out, f.start_x, f.start_y);
    }

    /// True while the hold timer is pending: the caller should keep ticking
    /// (`request_repaint_after` until `tick` presses the button or the finger
    /// moves).
    pub fn needs_tick(&self, now_ms: u64) -> bool {
        if self.left_down || self.state != State::Single || self.fingers.len() != 1 {
            return false;
        }
        let Some(f) = self.fingers.values().next() else {
            return false;
        };
        !f.moved && !f.drag_cancelled && now_ms.saturating_sub(f.down_ms) < HOLD_PRESS_MS
    }
}

fn emit_move(out: &mut Vec<EngineCommand>, x: f32, y: f32) {
    out.push(EngineCommand::PointerMove(x.round() as i64, y.round() as i64));
}

fn emit_button(
    out: &mut Vec<EngineCommand>,
    mb: i64,
    down: bool,
    x: f32,
    y: f32,
    click: bool,
) {
    out.push(EngineCommand::PointerMove(x.round() as i64, y.round() as i64));
    out.push(EngineCommand::PointerButton(mb, down, click));
}

/// `dir` `+1` = wheel up (fingers dragged down / content follows),
/// `-1` = wheel down.
fn emit_wheel(out: &mut Vec<EngineCommand>, dir: i32, x: f32, y: f32) {
    out.push(EngineCommand::PointerMove(x.round() as i64, y.round() as i64));
    out.push(EngineCommand::Wheel(if dir > 0 { -120 } else { 120 }));
}

impl TouchGesture {
    /// Convenience wrapper used by the game view: feed one egui touch event in
    /// canvas coordinates.
    pub fn on_touch(
        &mut self,
        id: u64,
        phase: TouchPhase,
        pos: Pos2,
        now_ms: u64,
        out: &mut Vec<EngineCommand>,
    ) {
        match phase {
            TouchPhase::Start => self.down(id, pos.x, pos.y, now_ms, out),
            TouchPhase::Move => self.move_to(id, pos.x, pos.y, now_ms, out),
            TouchPhase::End => self.up(id, pos.x, pos.y, now_ms, out),
            TouchPhase::Cancel => self.cancel(id, now_ms, out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmds(msgs: &[EngineCommand]) -> Vec<String> {
        msgs.iter()
            .map(|c| match c {
                EngineCommand::PointerMove(x, y) => format!("M {},{}", x, y),
                EngineCommand::PointerButton(b, d, c) => format!("B{} {} {}", b, d, c),
                EngineCommand::Wheel(d) => format!("W{}", d),
                EngineCommand::ShowMenu => "MENU".to_string(),
                _ => "?".to_string(),
            })
            .collect()
    }

    #[test]
    fn tap_clicks_left_at_touch_point() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 50.0, 0, &mut out);
        g.up(1, 100.0, 50.0, 80, &mut out);
        let c = cmds(&out);
        assert_eq!(c.last().unwrap(), "B0 false true");
        assert!(c.contains(&"B0 true true".to_string()));
        assert!(c.contains(&"M 100,50".to_string()));
        assert_eq!(c.iter().filter(|s| s.starts_with('B')).count(), 2);
    }

    #[test]
    fn drag_hovers_without_click() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 100.0, 0, &mut out);
        g.move_to(1, 120.0, 100.0, 30, &mut out);
        g.move_to(1, 140.0, 110.0, 60, &mut out);
        g.up(1, 140.0, 110.0, 90, &mut out);
        let c = cmds(&out);
        assert!(c.iter().any(|s| s == "M 120,100" || s == "M 140,110"));
        assert!(!c.iter().any(|s| s.starts_with("B0 true")));
        assert!(!c.iter().any(|s| s.starts_with("B0 false")));
    }

    #[test]
    fn small_jitter_is_still_a_tap() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 100.0, 0, &mut out);
        g.move_to(1, 106.0, 104.0, 40, &mut out);
        g.up(1, 106.0, 104.0, 90, &mut out);
        let c = cmds(&out);
        assert!(c.contains(&"B0 true true".to_string()));
        assert!(c.contains(&"B0 false true".to_string()));
        assert_eq!(c.iter().filter(|s| s.starts_with('B')).count(), 2);
    }

    #[test]
    fn hold_presses_left_then_drag_releases_without_click() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 100.0, 0, &mut out);
        assert!(g.needs_tick(50));
        g.tick(100, &mut out);
        assert!(!out.iter().any(|c| matches!(c, EngineCommand::PointerButton(0, true, _))));
        g.tick(160, &mut out);
        assert!(out.iter().any(|c| matches!(c, EngineCommand::PointerButton(0, true, _))));
        assert!(!g.needs_tick(170));
        out.clear();
        g.move_to(1, 140.0, 100.0, 200, &mut out);
        g.up(1, 140.0, 100.0, 260, &mut out);
        let c = cmds(&out);
        assert!(c.contains(&"B0 false false".to_string()), "{:?}", c);
    }

    #[test]
    fn long_press_then_drag_presses_at_start_and_moves() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 50.0, 60.0, 0, &mut out);
        // tiny drift inside the cancel radius during the long-press window
        g.move_to(1, 51.0, 60.0, 100, &mut out);
        out.clear();
        g.move_to(1, 80.0, 60.0, 400, &mut out);
        let c = cmds(&out);
        assert_eq!(c[0], "M 50,60");
        assert_eq!(c[1], "B0 true true");
        assert_eq!(c[2], "M 80,60");
        out.clear();
        g.up(1, 80.0, 60.0, 450, &mut out);
        let c = cmds(&out);
        assert_eq!(c.last().unwrap(), "B0 false false");
    }

    #[test]
    fn early_move_cancels_long_press() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 50.0, 60.0, 0, &mut out);
        g.move_to(1, 60.0, 60.0, 50, &mut out); // > 4px before 350ms -> hover
        let n = out.len();
        g.move_to(1, 90.0, 60.0, 400, &mut out);
        g.up(1, 90.0, 60.0, 450, &mut out);
        assert!(!out[n..].iter().any(|c| matches!(c, EngineCommand::PointerButton(..))));
    }

    #[test]
    fn two_finger_tap_right_clicks() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 100.0, 0, &mut out);
        g.down(2, 150.0, 100.0, 20, &mut out);
        g.up(2, 150.0, 100.0, 80, &mut out);
        g.up(1, 100.0, 100.0, 100, &mut out);
        let c = cmds(&out);
        assert!(c.contains(&"B1 true true".to_string()), "{:?}", c);
        assert!(c.contains(&"B1 false true".to_string()), "{:?}", c);
        assert!(!c.iter().any(|s| s.starts_with("B0")));
    }

    #[test]
    fn two_finger_slide_wheels_up_on_downward_drag() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 100.0, 0, &mut out);
        g.down(2, 150.0, 100.0, 10, &mut out);
        out.clear();
        // Move both fingers down 50px => centroid moves +50 => wheel up (-120)
        g.move_to(1, 100.0, 150.0, 30, &mut out);
        g.move_to(2, 150.0, 150.0, 50, &mut out);
        assert!(out.contains(&EngineCommand::Wheel(-120)), "{:?}", cmds(&out));
        out.clear();
        g.up(2, 150.0, 150.0, 80, &mut out);
        g.up(1, 100.0, 150.0, 100, &mut out);
        assert!(!out.iter().any(|c| matches!(c, EngineCommand::PointerButton(1, _, _))));
    }

    #[test]
    fn two_finger_slide_up_wheels_down() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 200.0, 0, &mut out);
        g.down(2, 150.0, 200.0, 10, &mut out);
        g.move_to(1, 100.0, 150.0, 30, &mut out);
        g.move_to(2, 150.0, 150.0, 50, &mut out);
        assert!(out.contains(&EngineCommand::Wheel(120)), "{:?}", cmds(&out));
    }

    #[test]
    fn three_fingers_open_menu() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 100.0, 0, &mut out);
        g.down(2, 150.0, 100.0, 10, &mut out);
        g.down(3, 200.0, 100.0, 20, &mut out);
        assert!(out.contains(&EngineCommand::ShowMenu));
        out.clear();
        g.up(3, 200.0, 100.0, 60, &mut out);
        g.up(2, 150.0, 100.0, 70, &mut out);
        g.up(1, 100.0, 100.0, 80, &mut out);
        assert!(out.iter().all(|c| !matches!(c, EngineCommand::PointerButton(..))));
        assert!(!g.needs_tick(200));
    }

    #[test]
    fn new_finger_releases_held_button() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 100.0, 0, &mut out);
        g.tick(200, &mut out); // left down
        out.clear();
        g.down(2, 300.0, 300.0, 260, &mut out);
        let c = cmds(&out);
        assert!(c.first().map(|s| s.as_str()) == Some("M 100,100"));
        assert!(c.iter().any(|s| s == "B0 false false"), "{:?}", c);
    }

    #[test]
    fn reset_releases_drag_without_click() {
        let mut g = TouchGesture::new();
        let mut out = Vec::new();
        g.down(1, 100.0, 100.0, 0, &mut out);
        g.tick(160, &mut out);
        out.clear();
        g.reset(&mut out);
        assert!(out.contains(&EngineCommand::PointerButton(0, false, false)));
        assert!(!g.needs_tick(200));
    }
}
