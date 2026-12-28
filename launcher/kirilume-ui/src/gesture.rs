//! Touchpad-style gesture input for mobile game sessions.
//!
//! Port of NimbusVN's virtual mouse (`MouseView`): the touch screen acts as
//! a laptop-style touchpad with a visible cursor so mouse-only VN games stay
//! playable on a phone:
//!
//! * one-finger drag — move the cursor (hover / MouseMove)
//! * one-finger tap — left click at the cursor position
//! * two-finger tap — right click at the cursor position
//! * two-finger vertical slide — mouse wheel
//! * hold still for 500 ms, then drag — hold the left button and drag
//! * three fingers down — open the game's in-game menu (launcher extension)
//!
//! Dragging never presses a mouse button by itself, so moving the cursor
//! cannot trigger a click by accident. Positions are in screen logical
//! points; the caller maps them onto the letterboxed game canvas.

use crate::time::{Duration, Instant};

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, TouchPhase, Vec2};

const TAP_SLOP: f32 = 8.0;
const TAP_MAX_MS: u64 = 320;
const MULTI_TAP_MAX_MS: u64 = 420;
const LONG_PRESS_MS: u64 = 500;
const DRAG_START: f32 = 6.0;
const WHEEL_SLOP: f32 = 4.0;
const WHEEL_STEP: f32 = 38.0;
const CURSOR_SPEED: f32 = 1.55;
const FLASH_MS: u64 = 180;

/// First-run gesture hint drawn at the bottom of the game canvas.
pub const HINT_TEXT: &str = "拖动移动 · 长按后拖动=按住左键 · 轻点左键 · 双指右键/滚轮 · 三指菜单";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickButton {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GestureAction {
    /// Hover move to the given screen position.
    Move(Pos2),
    /// Click a button at `pos`.
    Click(Pos2, ClickButton),
    /// Left button pressed at `pos` (long-press drag start).
    DragStart(Pos2),
    /// Cursor moved while the left button is held.
    DragMove(Pos2),
    /// Left button released at `pos`.
    DragEnd(Pos2),
    /// Wheel notches: positive = scroll down, negative = scroll up.
    Wheel(i64),
    /// Open the active window's in-game menu.
    ShowMenu,
}

fn elapsed_ms(since: Instant, now: Instant) -> u64 {
    now.saturating_duration_since(since).as_millis() as u64
}

pub struct TouchMouse {
    bounds: Rect,
    cursor: Pos2,
    placed: bool,
    track_pointer: Option<u64>,
    multi_pointer: Option<u64>,
    down: Pos2,
    last: Pos2,
    track_pos: Pos2,
    multi_pos: Pos2,
    down_time: Instant,
    multi_down_time: Option<Instant>,
    moved: bool,
    drag_cancelled: bool,
    drag_held: bool,
    two_finger: bool,
    multi_moved: bool,
    wheel_anchor: f32,
    wheel_accum: f32,
    flash: Option<(Instant, Pos2, ClickButton)>,
    /// Whether the gesture hint line may be shown (set from the virtual
    /// input preferences: mouse mode on, hint enabled, toolbar expanded).
    hint_enabled: bool,
    /// Virtual cursor size multiplier (prefs `mouseScale`).
    cursor_scale: f32,
    /// Set after three fingers opened the menu: swallow input until all
    /// fingers of that gesture have lifted.
    awaiting_release: bool,
    down_ids: Vec<u64>,
}

impl Default for TouchMouse {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchMouse {
    pub fn new() -> Self {
        Self {
            bounds: Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            cursor: Pos2::ZERO,
            placed: false,
            track_pointer: None,
            multi_pointer: None,
            down: Pos2::ZERO,
            last: Pos2::ZERO,
            track_pos: Pos2::ZERO,
            multi_pos: Pos2::ZERO,
            down_time: Instant::now(),
            multi_down_time: None,
            moved: false,
            drag_cancelled: false,
            drag_held: false,
            two_finger: false,
            multi_moved: false,
            wheel_anchor: 0.0,
            wheel_accum: 0.0,
            flash: None,
            hint_enabled: false,
            cursor_scale: 1.0,
            awaiting_release: false,
            down_ids: Vec::new(),
        }
    }

    /// Forget gestures, cursor position, click flash and the hint (new game).
    pub fn reset(&mut self) {
        let bounds = self.bounds;
        *self = Self::new();
        self.bounds = bounds;
    }

    /// Canvas rectangle (screen points) the cursor is confined to. Keeps the
    /// cursor centred on the first call and inside the bounds on every call.
    /// When the bounds change size (window resize / Android rotation), the
    /// relative cursor position is carried over so a centred cursor stays
    /// centred instead of being clamped to an edge.
    pub fn set_bounds(&mut self, bounds: Rect) {
        if !bounds.is_positive() {
            return;
        }
        let old = self.bounds;
        self.bounds = bounds;
        if !self.placed {
            self.cursor = bounds.center();
            self.placed = true;
        } else if old.is_positive()
            && ((old.width() - bounds.width()).abs() > 0.5
                || (old.height() - bounds.height()).abs() > 0.5)
        {
            let rx = ((self.cursor.x - old.left()) / old.width()).clamp(0.0, 1.0);
            let ry = ((self.cursor.y - old.top()) / old.height()).clamp(0.0, 1.0);
            self.cursor = Pos2::new(
                bounds.left() + rx * bounds.width(),
                bounds.top() + ry * bounds.height(),
            );
        }
        self.clamp_cursor();
    }

    pub fn cursor(&self) -> Pos2 {
        self.cursor
    }

    pub fn is_dragging(&self) -> bool {
        self.drag_held
    }

    /// True while a finger is down or the menu gesture waits for release.
    pub fn in_progress(&self) -> bool {
        self.track_pointer.is_some() || self.awaiting_release
    }

    /// Hint is shown while enabled (mouse mode + showHint + toolbar expanded)
    /// and no finger touches the screen.
    pub fn hint_visible(&self) -> bool {
        self.hint_enabled && self.track_pointer.is_none() && !self.awaiting_release
    }

    pub fn set_hint_enabled(&mut self, enabled: bool) {
        self.hint_enabled = enabled;
    }

    pub fn set_cursor_scale(&mut self, scale: f32) {
        self.cursor_scale = scale.clamp(0.4, 3.0);
    }

    fn flash(&self, now: Instant) -> Option<(Pos2, ClickButton, f32)> {
        let (until, pos, button) = self.flash?;
        if now >= until {
            return None;
        }
        let remaining = until.saturating_duration_since(now).as_secs_f32();
        let t = 1.0 - remaining / (FLASH_MS as f32 / 1000.0);
        Some((pos, button, t.clamp(0.0, 1.0)))
    }

    fn clamp_cursor(&mut self) {
        self.cursor.x = self.cursor.x.clamp(self.bounds.left(), self.bounds.right());
        self.cursor.y = self.cursor.y.clamp(self.bounds.top(), self.bounds.bottom());
    }

    fn click(&mut self, button: ClickButton, now: Instant, out: &mut Vec<GestureAction>) {
        out.push(GestureAction::Click(self.cursor, button));
        self.flash = Some((
            now + Duration::from_millis(FLASH_MS),
            self.cursor,
            button,
        ));
    }

    fn end_drag(&mut self, out: &mut Vec<GestureAction>) {
        if !self.drag_held {
            return;
        }
        self.drag_held = false;
        out.push(GestureAction::DragEnd(self.cursor));
    }

    fn reset_gesture(&mut self) {
        self.track_pointer = None;
        self.multi_pointer = None;
        self.two_finger = false;
        self.moved = false;
        self.drag_cancelled = false;
        self.drag_held = false;
        self.multi_moved = false;
        self.wheel_accum = 0.0;
    }

    /// Drop the current gesture, releasing a held left button if needed
    /// (focus loss, modal taking over, etc.).
    pub fn release_all(&mut self, out: &mut Vec<GestureAction>) {
        self.end_drag(out);
        self.reset_gesture();
        self.down_ids.clear();
        self.awaiting_release = false;
    }

    /// Feed one finger event. All finger events of a frame must be passed in
    /// order before the collected actions are sent to the engine.
    pub fn on_touch(
        &mut self,
        id: u64,
        phase: TouchPhase,
        pos: Pos2,
        now: Instant,
        out: &mut Vec<GestureAction>,
    ) {
        if self.awaiting_release {
            match phase {
                TouchPhase::Start => {
                    if !self.down_ids.contains(&id) {
                        self.down_ids.push(id);
                    }
                }
                TouchPhase::End | TouchPhase::Cancel => {
                    self.down_ids.retain(|t| *t != id);
                    if self.down_ids.is_empty() {
                        self.awaiting_release = false;
                    }
                }
                TouchPhase::Move => {}
            }
            return;
        }
        match phase {
            TouchPhase::Start => self.on_start(id, pos, now, out),
            TouchPhase::Move => self.on_move(id, pos, now, out),
            TouchPhase::End => self.on_end(id, now, out),
            TouchPhase::Cancel => self.on_cancel(out),
        }
    }

    fn on_start(&mut self, id: u64, pos: Pos2, now: Instant, out: &mut Vec<GestureAction>) {
        if self.track_pointer.is_none() {
            self.track_pointer = Some(id);
            self.down = pos;
            self.last = pos;
            self.track_pos = pos;
            self.down_time = now;
            self.moved = false;
            self.drag_cancelled = false;
            self.drag_held = false;
            self.two_finger = false;
            self.multi_pointer = None;
            self.multi_moved = false;
            self.wheel_accum = 0.0;
            self.wheel_anchor = pos.y;
        } else if !self.two_finger {
            // Second finger: leave drag mode (release the left button) and
            // switch to the two-finger gesture (right click / wheel).
            self.end_drag(out);
            self.two_finger = true;
            self.multi_pointer = Some(id);
            self.multi_pos = pos;
            self.multi_down_time = Some(now);
            // A first finger that already moved cannot form a two-finger tap.
            self.multi_moved = self.moved;
            // Anchor on the average of both fingers so scrolling follows
            // their combined movement.
            self.wheel_anchor = (self.last.y + pos.y) * 0.5;
            self.wheel_accum = 0.0;
        } else {
            // Third finger while two are down: open the in-game menu and
            // swallow the rest of this gesture until all fingers lift.
            let mut ids: Vec<u64> = self
                .track_pointer
                .into_iter()
                .chain(self.multi_pointer)
                .collect();
            if !ids.contains(&id) {
                ids.push(id);
            }
            self.end_drag(out);
            self.reset_gesture();
            self.down_ids = ids;
            self.awaiting_release = true;
            out.push(GestureAction::ShowMenu);
        }
    }

    fn on_move(&mut self, id: u64, pos: Pos2, now: Instant, out: &mut Vec<GestureAction>) {
        if self.two_finger {
            let is_track = self.track_pointer == Some(id);
            let is_multi = self.multi_pointer == Some(id);
            if !is_track && !is_multi {
                return;
            }
            if is_track {
                self.track_pos = pos;
                self.last = pos;
            } else {
                self.multi_pos = pos;
            }
            let y = if self.track_pointer.is_some() && self.multi_pointer.is_some() {
                (self.track_pos.y + self.multi_pos.y) * 0.5
            } else {
                pos.y
            };
            let dy = y - self.wheel_anchor;
            self.wheel_anchor = y;
            if dy.abs() > WHEEL_SLOP {
                self.multi_moved = true;
            }
            self.wheel_accum += dy;
            while self.wheel_accum >= WHEEL_STEP {
                out.push(GestureAction::Wheel(1));
                self.wheel_accum -= WHEEL_STEP;
                self.multi_moved = true;
            }
            while self.wheel_accum <= -WHEEL_STEP {
                out.push(GestureAction::Wheel(-1));
                self.wheel_accum += WHEEL_STEP;
                self.multi_moved = true;
            }
            return;
        }
        if self.track_pointer != Some(id) {
            return;
        }
        let dx = pos.x - self.last.x;
        let dy = pos.y - self.last.y;
        self.last = pos;
        self.track_pos = pos;

        let total_x = pos.x - self.down.x;
        let total_y = pos.y - self.down.y;
        let total2 = total_x * total_x + total_y * total_y;
        let held = elapsed_ms(self.down_time, now);

        // Hold still for LONG_PRESS_MS, then move: hold the left button and
        // drag (sliders / scroll bars). Fingers that moved earlier never
        // start a long-press drag.
        if !self.drag_held
            && !self.drag_cancelled
            && !self.moved
            && held >= LONG_PRESS_MS
            && total2 > DRAG_START * DRAG_START
        {
            self.drag_held = true;
            self.moved = true;
            out.push(GestureAction::DragStart(self.cursor));
        } else if !self.drag_held && !self.moved && total2 > DRAG_START * DRAG_START {
            self.drag_cancelled = true;
            self.moved = true;
        }
        // Leaving the touchpad jitter radius always cancels a tap.
        if total2 > TAP_SLOP * TAP_SLOP {
            self.moved = true;
        }

        self.cursor.x += dx * CURSOR_SPEED;
        self.cursor.y += dy * CURSOR_SPEED;
        self.clamp_cursor();
        if self.drag_held {
            out.push(GestureAction::DragMove(self.cursor));
        } else {
            out.push(GestureAction::Move(self.cursor));
        }
    }

    fn on_end(&mut self, id: u64, now: Instant, out: &mut Vec<GestureAction>) {
        if self.multi_pointer == Some(id) {
            // Second finger lifted first: a short, motionless two-finger
            // touch clicks the right button; then keep tracking the remaining
            // finger without synthesizing a left click when it lifts.
            let multi_held = self
                .multi_down_time
                .map(|t| elapsed_ms(t, now))
                .unwrap_or(u64::MAX);
            if !self.multi_moved && multi_held <= MULTI_TAP_MAX_MS {
                self.click(ClickButton::Right, now, out);
            }
            self.multi_pointer = None;
            self.two_finger = false;
            self.moved = true;
            return;
        }
        if self.track_pointer == Some(id) {
            self.finish_track_gesture(now, out);
        }
    }

    fn finish_track_gesture(&mut self, now: Instant, out: &mut Vec<GestureAction>) {
        let held = elapsed_ms(self.down_time, now);
        if self.two_finger {
            let multi_held = self
                .multi_down_time
                .map(|t| elapsed_ms(t, now))
                .unwrap_or(u64::MAX);
            if !self.multi_moved && multi_held <= MULTI_TAP_MAX_MS {
                self.click(ClickButton::Right, now, out);
            }
        } else if self.drag_held {
            self.end_drag(out);
        } else if !self.moved && held <= TAP_MAX_MS {
            self.click(ClickButton::Left, now, out);
        }
        self.reset_gesture();
    }

    fn on_cancel(&mut self, out: &mut Vec<GestureAction>) {
        self.end_drag(out);
        self.reset_gesture();
    }

    /// Draw the virtual cursor, drag ring, click flash and hint over the game
    /// canvas. Returns `true` while a click flash still needs repaints.
    pub fn paint(&self, painter: &Painter, canvas: Rect, now: Instant) -> bool {
        if !self.placed {
            return false;
        }
        if self.hint_visible() {
            painter.text(
                Pos2::new(canvas.center().x, canvas.bottom() - 8.0),
                Align2::CENTER_BOTTOM,
                HINT_TEXT,
                FontId::proportional(11.0),
                Color32::from_rgba_unmultiplied(232, 237, 245, 153),
            );
        }
        if self.drag_held {
            painter.circle_filled(
                self.cursor,
                16.0,
                Color32::from_rgba_unmultiplied(127, 182, 255, 0x33),
            );
            painter.circle_stroke(
                self.cursor,
                16.0,
                Stroke::new(2.0, Color32::from_rgba_unmultiplied(127, 182, 255, 0xCC)),
            );
        }
        // Cursor arrow: NimbusVN's 7-point outline, split into convex pieces
        // for the white fill plus one closed outline stroke.
        const ARROW: [(f32, f32); 7] = [
            (0.0, 0.0),
            (0.0, 18.0),
            (4.6, 13.4),
            (7.4, 19.6),
            (10.2, 18.2),
            (7.4, 12.2),
            (13.2, 12.2),
        ];
        let s = 1.6 * self.cursor_scale;
        let p: Vec<Pos2> = ARROW
            .iter()
            .map(|&(x, y)| self.cursor + Vec2::new(x * s, y * s))
            .collect();
        for idx in [[0usize, 1, 2], [0, 2, 3], [0, 3, 4], [5, 6, 0], [0, 4, 5]] {
            let poly: Vec<Pos2> = idx.iter().map(|&i| p[i]).collect();
            painter.add(egui::Shape::convex_polygon(
                poly,
                Color32::WHITE,
                Stroke::NONE,
            ));
        }
        painter.add(egui::Shape::closed_line(
            p,
            Stroke::new(1.6, Color32::from_rgba_unmultiplied(0x1A, 0x1D, 0x22, 0xCC)),
        ));

        if let Some((pos, button, t)) = self.flash(now) {
            let radius = 9.0 + 20.0 * t;
            let alpha = (150.0 * (1.0 - t)) as u8;
            if alpha > 0 {
                let (r, g, b) = match button {
                    ClickButton::Left => (0x7F, 0xB6, 0xFF),
                    ClickButton::Right => (0xFF, 0x7A, 0x7A),
                };
                painter.circle_stroke(
                    pos,
                    radius,
                    Stroke::new(2.0, Color32::from_rgba_unmultiplied(r, g, b, alpha)),
                );
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tm() -> TouchMouse {
        let mut m = TouchMouse::new();
        m.set_bounds(Rect::from_min_max(Pos2::ZERO, Pos2::new(400.0, 300.0)));
        m
    }

    fn ms(base: Instant, n: u64) -> Instant {
        base + Duration::from_millis(n)
    }

    #[test]
    fn tap_clicks_left_at_cursor() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 50.0), t0, &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(100.0, 50.0), ms(t0, 120), &mut out);
        let clicks: Vec<_> = out
            .iter()
            .filter(|a| matches!(a, GestureAction::Click(..)))
            .collect();
        assert_eq!(clicks, vec![&GestureAction::Click(Pos2::new(200.0, 150.0), ClickButton::Left)]);
        assert!(!m.is_dragging());
    }

    #[test]
    fn small_jitter_tap_clicks_at_slightly_moved_cursor() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 50.0), t0, &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(102.0, 50.0), ms(t0, 60), &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(102.0, 50.0), ms(t0, 120), &mut out);
        // Tiny jitter still counts as a tap; the cursor followed the finger.
        assert!(out.contains(&GestureAction::Click(Pos2::new(203.1, 150.0), ClickButton::Left)));
    }

    #[test]
    fn long_press_needed_for_tap_gap() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 50.0), t0, &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(100.0, 50.0), ms(t0, 400), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn drag_moves_cursor_without_click() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(110.0, 100.0), ms(t0, 40), &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(120.0, 110.0), ms(t0, 80), &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(120.0, 110.0), ms(t0, 120), &mut out);
        assert!(!out.iter().any(|a| matches!(a, GestureAction::Click(..))));
        assert!(!out.iter().any(|a| matches!(a, GestureAction::DragStart(..))));
        // 20 * 1.55 = 31 in x, 10 * 1.55 = 15.5 in y from the centre.
        assert_eq!(m.cursor(), Pos2::new(231.0, 165.5));
        assert!(out.iter().any(|a| matches!(a, GestureAction::Move(p) if *p == m.cursor())));
    }

    #[test]
    fn cursor_clamps_to_bounds() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(1000.0, -500.0), ms(t0, 30), &mut out);
        assert_eq!(m.cursor(), Pos2::new(400.0, 0.0));
    }

    #[test]
    fn long_press_drag_holds_left_button() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(102.0, 100.0), ms(t0, 400), &mut out);
        assert!(!out.iter().any(|a| matches!(a, GestureAction::DragStart(..))));
        m.on_touch(1, TouchPhase::Move, Pos2::new(120.0, 100.0), ms(t0, 520), &mut out);
        let start = out
            .iter()
            .position(|a| matches!(a, GestureAction::DragStart(..)))
            .expect("drag start");
        // Press happens at the old cursor position, then the cursor moves.
        // The 2-point jitter moved the cursor by 2 * 1.55 = 3.1 points first.
        assert_eq!(out[start], GestureAction::DragStart(Pos2::new(203.1, 150.0)));
        assert!(out[start + 1..]
            .iter()
            .any(|a| matches!(a, GestureAction::DragMove(..))));
        assert!(m.is_dragging());
        m.on_touch(1, TouchPhase::End, Pos2::new(120.0, 100.0), ms(t0, 600), &mut out);
        assert!(matches!(out.last(), Some(GestureAction::DragEnd(_))));
        assert!(!out.iter().any(|a| matches!(a, GestureAction::Click(..))));
        assert!(!m.is_dragging());
    }

    #[test]
    fn early_move_cancels_long_press() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(110.0, 100.0), ms(t0, 100), &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(130.0, 100.0), ms(t0, 700), &mut out);
        assert!(!out.iter().any(|a| matches!(a, GestureAction::DragStart(..))));
        m.on_touch(1, TouchPhase::End, Pos2::new(130.0, 100.0), ms(t0, 750), &mut out);
        assert!(!out.iter().any(|a| matches!(a, GestureAction::Click(..))));
        assert!(out.iter().all(|a| !matches!(a, GestureAction::DragEnd(_))));
    }

    #[test]
    fn two_finger_tap_right_clicks() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(2, TouchPhase::Start, Pos2::new(150.0, 100.0), ms(t0, 20), &mut out);
        m.on_touch(2, TouchPhase::End, Pos2::new(150.0, 100.0), ms(t0, 90), &mut out);
        assert!(out.contains(&GestureAction::Click(Pos2::new(200.0, 150.0), ClickButton::Right)));
        let n = out.len();
        m.on_touch(1, TouchPhase::End, Pos2::new(100.0, 100.0), ms(t0, 130), &mut out);
        assert_eq!(out.len(), n, "remaining finger must not left-click");
        assert!(!m.in_progress());
    }

    #[test]
    fn two_finger_tap_when_first_finger_lifts_first() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(2, TouchPhase::Start, Pos2::new(150.0, 100.0), ms(t0, 20), &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(100.0, 100.0), ms(t0, 90), &mut out);
        assert!(out.contains(&GestureAction::Click(Pos2::new(200.0, 150.0), ClickButton::Right)));
        let n = out.len();
        m.on_touch(2, TouchPhase::Move, Pos2::new(180.0, 100.0), ms(t0, 120), &mut out);
        m.on_touch(2, TouchPhase::End, Pos2::new(180.0, 100.0), ms(t0, 150), &mut out);
        assert_eq!(out.len(), n, "leftover finger is ignored");
        assert_eq!(m.cursor(), Pos2::new(200.0, 150.0));
    }

    #[test]
    fn two_finger_slide_scrolls_wheel() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(2, TouchPhase::Start, Pos2::new(150.0, 100.0), ms(t0, 20), &mut out);
        // Fingers slide down 80 points in total -> avg moves 40 -> one notch.
        m.on_touch(1, TouchPhase::Move, Pos2::new(100.0, 180.0), ms(t0, 50), &mut out);
        m.on_touch(2, TouchPhase::Move, Pos2::new(150.0, 180.0), ms(t0, 60), &mut out);
        assert!(out.contains(&GestureAction::Wheel(1)));
        assert!(!out.iter().any(|a| matches!(a, GestureAction::Move(..))));
        // Lifting after scrolling must not synthesize a right click.
        m.on_touch(2, TouchPhase::End, Pos2::new(150.0, 180.0), ms(t0, 80), &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(100.0, 180.0), ms(t0, 100), &mut out);
        assert!(!out.iter().any(|a| matches!(a, GestureAction::Click(..))));
        assert!(!m.in_progress());
        assert_eq!(m.cursor(), Pos2::new(200.0, 150.0));
    }

    #[test]
    fn two_finger_slide_up_scrolls_up() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 200.0), t0, &mut out);
        m.on_touch(2, TouchPhase::Start, Pos2::new(150.0, 200.0), ms(t0, 20), &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(100.0, 110.0), ms(t0, 50), &mut out);
        m.on_touch(2, TouchPhase::Move, Pos2::new(150.0, 110.0), ms(t0, 60), &mut out);
        assert!(out.contains(&GestureAction::Wheel(-1)));
    }

    #[test]
    fn small_two_finger_jitter_still_right_clicks() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(2, TouchPhase::Start, Pos2::new(150.0, 100.0), ms(t0, 20), &mut out);
        m.on_touch(2, TouchPhase::Move, Pos2::new(150.0, 102.0), ms(t0, 40), &mut out);
        m.on_touch(2, TouchPhase::End, Pos2::new(150.0, 102.0), ms(t0, 90), &mut out);
        assert!(out.contains(&GestureAction::Click(Pos2::new(200.0, 150.0), ClickButton::Right)));
    }

    #[test]
    fn second_finger_releases_long_press_drag() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(120.0, 100.0), ms(t0, 600), &mut out);
        assert!(m.is_dragging());
        m.on_touch(2, TouchPhase::Start, Pos2::new(150.0, 100.0), ms(t0, 700), &mut out);
        assert!(!m.is_dragging());
        assert!(matches!(out.last(), Some(GestureAction::DragEnd(_))));
        // The second finger joined after movement, so no right click.
        m.on_touch(2, TouchPhase::End, Pos2::new(150.0, 100.0), ms(t0, 720), &mut out);
        assert!(!out.iter().any(|a| matches!(a, GestureAction::Click(..))));
    }

    #[test]
    fn three_fingers_open_menu_and_swallow_gesture() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(2, TouchPhase::Start, Pos2::new(150.0, 100.0), ms(t0, 15), &mut out);
        m.on_touch(3, TouchPhase::Start, Pos2::new(200.0, 100.0), ms(t0, 30), &mut out);
        assert!(out.contains(&GestureAction::ShowMenu));
        assert!(m.in_progress());
        // Lifting fingers must not click; input stays swallowed until all lift.
        m.on_touch(3, TouchPhase::End, Pos2::new(200.0, 100.0), ms(t0, 60), &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(100.0, 100.0), ms(t0, 70), &mut out);
        assert!(m.in_progress(), "one finger still down");
        m.on_touch(2, TouchPhase::End, Pos2::new(150.0, 100.0), ms(t0, 80), &mut out);
        assert!(out.iter().all(|a| matches!(a, GestureAction::ShowMenu)));
        assert!(!m.in_progress());
        // A fresh tap works afterwards.
        out.clear();
        m.on_touch(4, TouchPhase::Start, Pos2::new(10.0, 10.0), ms(t0, 500), &mut out);
        m.on_touch(4, TouchPhase::End, Pos2::new(10.0, 10.0), ms(t0, 560), &mut out);
        assert!(out.contains(&GestureAction::Click(Pos2::new(200.0, 150.0), ClickButton::Left)));
    }

    #[test]
    fn three_fingers_during_scroll_cancel_gesture() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(2, TouchPhase::Start, Pos2::new(150.0, 100.0), ms(t0, 15), &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(100.0, 160.0), ms(t0, 40), &mut out);
        m.on_touch(3, TouchPhase::Start, Pos2::new(200.0, 100.0), ms(t0, 60), &mut out);
        assert!(out.contains(&GestureAction::ShowMenu));
        // The remaining fingers lifting must not right-click.
        let n = out.len();
        m.on_touch(2, TouchPhase::End, Pos2::new(150.0, 100.0), ms(t0, 90), &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(100.0, 160.0), ms(t0, 100), &mut out);
        m.on_touch(3, TouchPhase::End, Pos2::new(200.0, 100.0), ms(t0, 110), &mut out);
        assert_eq!(out.len(), n);
        assert!(!out.iter().any(|a| matches!(a, GestureAction::Click(..))));
    }

    #[test]
    fn release_all_ends_held_drag() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(130.0, 100.0), ms(t0, 600), &mut out);
        assert!(m.is_dragging());
        out.clear();
        m.release_all(&mut out);
        assert_eq!(out, vec![GestureAction::DragEnd(m.cursor())]);
        assert!(!m.is_dragging());
        assert!(!m.in_progress());
        // Stale move/end of the abandoned finger is ignored.
        out.clear();
        m.on_touch(1, TouchPhase::End, Pos2::new(130.0, 100.0), ms(t0, 650), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn cancel_releases_drag() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), t0, &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(130.0, 100.0), ms(t0, 600), &mut out);
        assert!(m.is_dragging());
        out.clear();
        m.on_touch(1, TouchPhase::Cancel, Pos2::new(130.0, 100.0), ms(t0, 620), &mut out);
        assert!(matches!(out.first(), Some(GestureAction::DragEnd(_))));
        assert!(!m.is_dragging());
        assert!(!m.in_progress());
    }

    #[test]
    fn bounds_change_keeps_cursor_inside() {
        let mut m = tm();
        assert_eq!(m.cursor(), Pos2::new(200.0, 150.0));
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), Instant::now(), &mut Vec::new());
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Move, Pos2::new(200.0, 150.0), t0, &mut out);
        m.set_bounds(Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(100.0, 100.0)));
        assert!(m.cursor().x <= 100.0 && m.cursor().y <= 100.0);
    }

    #[test]
    fn rotation_recentres_cursor_in_new_bounds() {
        // Portrait window: canvas 360x202 centred at (180, 398).
        let mut m = TouchMouse::new();
        m.set_bounds(Rect::from_min_max(Pos2::new(0.0, 297.0), Pos2::new(360.0, 499.5)));
        assert_eq!(m.cursor(), Pos2::new(180.0, 398.25));
        // Rotate to landscape: canvas 640x360 centred at (63, 0)-(703, 360).
        m.set_bounds(Rect::from_min_max(Pos2::new(63.0, 0.0), Pos2::new(703.0, 360.0)));
        assert_eq!(m.cursor(), Pos2::new(383.0, 180.0));
        // Same-size calls (every frame) do not drift the cursor.
        m.on_touch(1, TouchPhase::Start, Pos2::new(100.0, 100.0), Instant::now(), &mut Vec::new());
        let mut out = Vec::new();
        let t0 = Instant::now();
        m.on_touch(1, TouchPhase::Move, Pos2::new(130.0, 100.0), t0, &mut out);
        let moved = m.cursor();
        m.set_bounds(Rect::from_min_max(Pos2::new(63.0, 0.0), Pos2::new(703.0, 360.0)));
        assert_eq!(m.cursor(), moved);
    }

    #[test]
    fn hint_follows_enable_flag_and_touch_state() {
        let mut m = tm();
        let t0 = Instant::now();
        assert!(!m.hint_visible(), "hint is off until mouse mode enables it");
        m.set_hint_enabled(true);
        assert!(m.hint_visible());
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(10.0, 10.0), t0, &mut out);
        assert!(!m.hint_visible(), "hidden while a finger is down");
        m.on_touch(1, TouchPhase::End, Pos2::new(10.0, 10.0), ms(t0, 60), &mut out);
        assert!(m.hint_visible());
        m.set_hint_enabled(false);
        assert!(!m.hint_visible());
    }

    #[test]
    fn reset_recentres_cursor() {
        let mut m = tm();
        let t0 = Instant::now();
        let mut out = Vec::new();
        m.on_touch(1, TouchPhase::Start, Pos2::new(10.0, 10.0), t0, &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(10.0, 10.0), ms(t0, 60), &mut out);
        m.on_touch(1, TouchPhase::Start, Pos2::new(10.0, 10.0), ms(t0, 200), &mut out);
        m.on_touch(1, TouchPhase::Move, Pos2::new(60.0, 60.0), ms(t0, 250), &mut out);
        m.on_touch(1, TouchPhase::End, Pos2::new(60.0, 60.0), ms(t0, 290), &mut out);
        assert_ne!(m.cursor(), Pos2::new(200.0, 150.0));
        m.reset();
        m.set_hint_enabled(true);
        assert!(m.hint_visible());
        m.set_bounds(Rect::from_min_max(Pos2::ZERO, Pos2::new(400.0, 300.0)));
        assert_eq!(m.cursor(), Pos2::new(200.0, 150.0));
    }
}
