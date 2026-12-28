//! Mobile virtual controls (NimbusVN-style overlay): optional virtual mouse
//! and virtual keyboard on top of direct touch input.
//!
//! Touch stays the default input mode. The virtual keyboard and the virtual
//! mouse are two independent, persisted toggles (toolbar `鼠标` / `键盘`):
//! * touch mode (both off): every finger is passed through to the engine;
//! * virtual keyboard on: fingers landing on a key press/release the mapped
//!   key (several keys can be held at once); other fingers keep their mode;
//! * virtual mouse on: fingers outside the keyboard drive the touchpad cursor
//!   in [`crate::gesture::TouchMouse`] (keyboard keys win over the mouse).
//!
//! The virtual keyboard mirrors NimbusVN's `GamepadView` / `VirtualKey` /
//! `KeyCatalog`: default keys (d-pad, A/B/X/Y, L/R, 菜单/跳过), normalized
//! positions, per-key scale, and an edit-layout mode where keys can be
//! dragged, resized, deleted and added from the key catalog.

use std::collections::HashMap;
use std::path::Path;
use crate::time::{SystemTime, UNIX_EPOCH};

use egui::{Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use serde::{Deserialize, Serialize};

use crate::engine::EngineCommand;

pub const SHAPE_CIRCLE: u8 = 0;
pub const SHAPE_PILL: u8 = 1;
pub const SHAPE_DPAD: u8 = 2;

pub const KEY_MIN_SCALE: f32 = 0.4;
pub const KEY_MAX_SCALE: f32 = 2.5;

/// D-pad direction names (index order: up, down, left, right).
pub const DPAD_DIRS: [&str; 4] = ["UP", "DOWN", "LEFT", "RIGHT"];

const PALETTE: [u32; 8] = [
    0xFF62D68B, 0xFFFF7A7A, 0xFF5AB0FF, 0xFFFFC94D, 0xFFB98CFF, 0xFF6FE3D6, 0xFFFF9F6B,
    0xFF9AA8FF,
];

// ---------------------------------------------------------------------------
// Key catalog (mappable physical keys -> Windows VK codes used by the engine)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct KeyDef {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub vk: i64,
}

static CATALOG: &[KeyDef] = &[
    KeyDef { id: "UP", label: "↑", group: "方向", vk: 38 },
    KeyDef { id: "DOWN", label: "↓", group: "方向", vk: 40 },
    KeyDef { id: "LEFT", label: "←", group: "方向", vk: 37 },
    KeyDef { id: "RIGHT", label: "→", group: "方向", vk: 39 },
    KeyDef { id: "ENTER", label: "Enter", group: "确认 / 取消", vk: 13 },
    KeyDef { id: "SPACE", label: "Space", group: "确认 / 取消", vk: 32 },
    KeyDef { id: "ESCAPE", label: "Esc", group: "确认 / 取消", vk: 27 },
    KeyDef { id: "TAB", label: "Tab", group: "确认 / 取消", vk: 9 },
    KeyDef { id: "CTRL", label: "Ctrl", group: "功能", vk: 17 },
    KeyDef { id: "SHIFT", label: "Shift", group: "功能", vk: 16 },
    KeyDef { id: "ALT", label: "Alt", group: "功能", vk: 18 },
    KeyDef { id: "PAGE_UP", label: "PgUp", group: "功能", vk: 33 },
    KeyDef { id: "PAGE_DOWN", label: "PgDn", group: "功能", vk: 34 },
    KeyDef { id: "HOME", label: "Home", group: "功能", vk: 36 },
    KeyDef { id: "END", label: "End", group: "功能", vk: 35 },
    KeyDef { id: "INSERT", label: "Ins", group: "功能", vk: 45 },
    KeyDef { id: "DELETE", label: "Del", group: "功能", vk: 46 },
    KeyDef { id: "BACKSPACE", label: "退格", group: "功能", vk: 8 },
    KeyDef { id: "F1", label: "F1", group: "F 键", vk: 112 },
    KeyDef { id: "F2", label: "F2", group: "F 键", vk: 113 },
    KeyDef { id: "F3", label: "F3", group: "F 键", vk: 114 },
    KeyDef { id: "F4", label: "F4", group: "F 键", vk: 115 },
    KeyDef { id: "F5", label: "F5", group: "F 键", vk: 116 },
    KeyDef { id: "F6", label: "F6", group: "F 键", vk: 117 },
    KeyDef { id: "F7", label: "F7", group: "F 键", vk: 118 },
    KeyDef { id: "F8", label: "F8", group: "F 键", vk: 119 },
    KeyDef { id: "F9", label: "F9", group: "F 键", vk: 120 },
    KeyDef { id: "F10", label: "F10", group: "F 键", vk: 121 },
    KeyDef { id: "F11", label: "F11", group: "F 键", vk: 122 },
    KeyDef { id: "F12", label: "F12", group: "F 键", vk: 123 },
    KeyDef { id: "A", label: "A", group: "字母", vk: 65 },
    KeyDef { id: "B", label: "B", group: "字母", vk: 66 },
    KeyDef { id: "C", label: "C", group: "字母", vk: 67 },
    KeyDef { id: "D", label: "D", group: "字母", vk: 68 },
    KeyDef { id: "E", label: "E", group: "字母", vk: 69 },
    KeyDef { id: "F", label: "F", group: "字母", vk: 70 },
    KeyDef { id: "G", label: "G", group: "字母", vk: 71 },
    KeyDef { id: "H", label: "H", group: "字母", vk: 72 },
    KeyDef { id: "I", label: "I", group: "字母", vk: 73 },
    KeyDef { id: "J", label: "J", group: "字母", vk: 74 },
    KeyDef { id: "K", label: "K", group: "字母", vk: 75 },
    KeyDef { id: "L", label: "L", group: "字母", vk: 76 },
    KeyDef { id: "M", label: "M", group: "字母", vk: 77 },
    KeyDef { id: "N", label: "N", group: "字母", vk: 78 },
    KeyDef { id: "O", label: "O", group: "字母", vk: 79 },
    KeyDef { id: "P", label: "P", group: "字母", vk: 80 },
    KeyDef { id: "Q", label: "Q", group: "字母", vk: 81 },
    KeyDef { id: "R", label: "R", group: "字母", vk: 82 },
    KeyDef { id: "S", label: "S", group: "字母", vk: 83 },
    KeyDef { id: "T", label: "T", group: "字母", vk: 84 },
    KeyDef { id: "U", label: "U", group: "字母", vk: 85 },
    KeyDef { id: "V", label: "V", group: "字母", vk: 86 },
    KeyDef { id: "W", label: "W", group: "字母", vk: 87 },
    KeyDef { id: "X", label: "X", group: "字母", vk: 88 },
    KeyDef { id: "Y", label: "Y", group: "字母", vk: 89 },
    KeyDef { id: "Z", label: "Z", group: "字母", vk: 90 },
    KeyDef { id: "0", label: "0", group: "数字", vk: 48 },
    KeyDef { id: "1", label: "1", group: "数字", vk: 49 },
    KeyDef { id: "2", label: "2", group: "数字", vk: 50 },
    KeyDef { id: "3", label: "3", group: "数字", vk: 51 },
    KeyDef { id: "4", label: "4", group: "数字", vk: 52 },
    KeyDef { id: "5", label: "5", group: "数字", vk: 53 },
    KeyDef { id: "6", label: "6", group: "数字", vk: 54 },
    KeyDef { id: "7", label: "7", group: "数字", vk: 55 },
    KeyDef { id: "8", label: "8", group: "数字", vk: 56 },
    KeyDef { id: "9", label: "9", group: "数字", vk: 57 },
];

pub fn catalog() -> &'static [KeyDef] {
    CATALOG
}

pub fn key_def(id: &str) -> Option<&'static KeyDef> {
    CATALOG.iter().find(|k| k.id == id)
}

pub fn key_label(id: &str) -> &'static str {
    key_def(id).map(|k| k.label).unwrap_or("—")
}

pub fn catalog_groups() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for k in CATALOG {
        if !out.contains(&k.group) {
            out.push(k.group);
        }
    }
    out
}

pub fn catalog_group(group: &str) -> Vec<&'static KeyDef> {
    CATALOG.iter().filter(|k| k.group == group).collect()
}

pub fn key_vk(id: &str) -> i64 {
    key_def(id).map(|k| k.vk).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Virtual keys & preferences
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VirtualKey {
    pub id: String,
    /// Catalog key id (`ENTER`, `SPACE`, ...); unused by the d-pad.
    pub key: String,
    pub label: String,
    /// Normalized position inside the game view (0..1).
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub shape: u8,
    /// ARGB colour (0xFFRRGGBB).
    pub color: u32,
}

impl Default for VirtualKey {
    fn default() -> Self {
        Self {
            id: "k".to_string(),
            key: "ENTER".to_string(),
            label: "?".to_string(),
            x: 0.5,
            y: 0.5,
            scale: 1.0,
            shape: SHAPE_CIRCLE,
            color: PALETTE[0],
        }
    }
}

impl VirtualKey {
    pub fn is_dpad(&self) -> bool {
        self.shape == SHAPE_DPAD
    }

    /// Built-in default layout (same as NimbusVN's `VirtualKey.defaults`).
    pub fn defaults() -> Vec<VirtualKey> {
        let mk = |id: &str, key: &str, label: &str, x: f32, y: f32, shape: u8, color: u32| {
            VirtualKey {
                id: id.to_string(),
                key: key.to_string(),
                label: label.to_string(),
                x,
                y,
                scale: 1.0,
                shape,
                color,
            }
        };
        vec![
            mk("dpad", "", "方向盘", 0.105, 0.620, SHAPE_DPAD, 0xFF4A9EFF),
            mk("A", "ENTER", "A", 0.953, 0.640, SHAPE_CIRCLE, 0xFF62D68B),
            mk("B", "ESCAPE", "B", 0.875, 0.755, SHAPE_CIRCLE, 0xFFFF7A7A),
            mk("X", "CTRL", "X", 0.797, 0.640, SHAPE_CIRCLE, 0xFF5AB0FF),
            mk("Y", "SPACE", "Y", 0.875, 0.525, SHAPE_CIRCLE, 0xFFFFC94D),
            mk("L", "PAGE_UP", "L", 0.787, 0.425, SHAPE_CIRCLE, 0xFF6FA8FF),
            mk("R", "PAGE_DOWN", "R", 0.963, 0.425, SHAPE_CIRCLE, 0xFF6FA8FF),
            mk("MENU", "TAB", "菜单", 0.120, 0.100, SHAPE_PILL, 0xFFB9C4D4),
            mk("SKIP", "CTRL", "跳过", 0.205, 0.100, SHAPE_PILL, 0xFFB9C4D4),
        ]
    }

    /// New key from the catalog: pills for long labels, offset from centre.
    pub fn create(key: &str, count: usize) -> VirtualKey {
        let label = key_label(key);
        let shape = if label.chars().count() > 2 {
            SHAPE_PILL
        } else {
            SHAPE_CIRCLE
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let color = PALETTE[(key.bytes().map(|b| b as usize).sum::<usize>() + count) % PALETTE.len()];
        VirtualKey {
            id: format!("k{}_{}", now, count),
            key: key.to_string(),
            label: label.to_string(),
            x: 0.42 + (count % 4) as f32 * 0.045,
            y: 0.50 + (count % 3) as f32 * 0.05,
            scale: 1.0,
            shape,
            color,
        }
    }
}

/// D-pad direction -> catalog key id mapping.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DpadMap {
    pub up: String,
    pub down: String,
    pub left: String,
    pub right: String,
}

impl Default for DpadMap {
    fn default() -> Self {
        Self {
            up: "UP".into(),
            down: "DOWN".into(),
            left: "LEFT".into(),
            right: "RIGHT".into(),
        }
    }
}

impl DpadMap {
    pub fn get(&self, dir: usize) -> &str {
        match dir {
            0 => &self.up,
            1 => &self.down,
            2 => &self.left,
            _ => &self.right,
        }
    }

    pub fn set(&mut self, dir: usize, key: &str) {
        match dir {
            0 => self.up = key.to_string(),
            1 => self.down = key.to_string(),
            2 => self.left = key.to_string(),
            _ => self.right = key.to_string(),
        }
    }
}

fn default_keys() -> Vec<VirtualKey> {
    VirtualKey::defaults()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VInputPrefs {
    /// Show the on-screen key pad (virtual keyboard).
    pub keyboard_on: bool,
    /// Show the virtual touchpad mouse (gesture cursor).
    pub mouse_on: bool,
    /// Show the floating toolbar in the top-right corner of the game view
    /// (mouse / keyboard / IME / settings / collapse). Can be re-enabled from
    /// the launcher's Settings page.
    pub show_toolbar: bool,
    /// Toolbar collapsed to the circular `≡` handle.
    pub collapsed: bool,
    /// Overlay opacity (0.3..1.0).
    pub opacity: f32,
    /// Global keyboard scale (0.8..1.4).
    pub scale: f32,
    /// Virtual cursor scale (0.7..1.6).
    pub mouse_scale: f32,
    /// Show the mouse gesture hint line above the bottom edge.
    pub show_hint: bool,
    #[serde(default = "default_keys")]
    pub keys: Vec<VirtualKey>,
    #[serde(default)]
    pub dpad: DpadMap,
}

impl Default for VInputPrefs {
    fn default() -> Self {
        Self {
            keyboard_on: false,
            mouse_on: false,
            show_toolbar: true,
            collapsed: false,
            opacity: 0.85,
            scale: 1.0,
            mouse_scale: 1.0,
            show_hint: true,
            keys: default_keys(),
            dpad: DpadMap::default(),
        }
    }
}

impl VInputPrefs {
    /// Load `<data_dir>/vinput.json`; missing/corrupt files fall back to the
    /// defaults (new fields added later also default gracefully).
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("vinput.json");
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) {
        let path = data_dir.join("vinput.json");
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    /// Key id used for one d-pad direction.
    pub fn dpad_key(&self, dir: usize) -> &str {
        self.dpad.get(dir)
    }

}

// ---------------------------------------------------------------------------
// Geometry / hit-testing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct KeyGeom {
    pub x: f32,
    pub y: f32,
    pub r: f32,
}

impl KeyGeom {
    pub fn center(&self) -> Pos2 {
        Pos2::new(self.x, self.y)
    }

    pub fn pill_half_w(&self) -> f32 {
        self.r * 2.05
    }
}

fn base_radius(key: &VirtualKey) -> f32 {
    if key.shape == SHAPE_DPAD {
        0.165
    } else if key.shape == SHAPE_PILL {
        0.034
    } else {
        0.060
    }
}

/// Position/size of a key inside the game view rect (logical points).
pub fn key_geom(rect: Rect, prefs: &VInputPrefs, key: &VirtualKey) -> KeyGeom {
    let min_size = rect.width().min(rect.height());
    KeyGeom {
        x: rect.left() + key.x * rect.width(),
        y: rect.top() + key.y * rect.height(),
        r: base_radius(key) * min_size * prefs.scale * key.scale,
    }
}

/// Topmost key under `pos` (later keys are drawn on top, like NimbusVN).
pub fn hit_test(rect: Rect, prefs: &VInputPrefs, pos: Pos2) -> Option<usize> {
    for (i, key) in prefs.keys.iter().enumerate().rev() {
        let g = key_geom(rect, prefs, key);
        if key.shape == SHAPE_PILL {
            let hw = g.pill_half_w();
            if (pos.x - g.x).abs() <= hw && (pos.y - g.y).abs() <= g.r {
                return Some(i);
            }
        } else {
            let dx = pos.x - g.x;
            let dy = pos.y - g.y;
            if dx * dx + dy * dy <= g.r * g.r {
                return Some(i);
            }
        }
    }
    None
}

/// D-pad direction under `pos` (0 up, 1 down, 2 left, 3 right), or `None`
/// inside the centre dead zone.
pub fn dpad_direction(g: KeyGeom, pos: Pos2) -> Option<usize> {
    let dx = pos.x - g.x;
    let dy = pos.y - g.y;
    let dead = g.r * 0.16;
    if dx * dx + dy * dy < dead * dead {
        return None;
    }
    if dx.abs() > dy.abs() {
        Some(if dx > 0.0 { 3 } else { 2 })
    } else {
        Some(if dy > 0.0 { 1 } else { 0 })
    }
}

// ---------------------------------------------------------------------------
// Keyboard runtime state (pressed keys, edit-layout selection)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct PressedKey {
    pub pointer: u64,
    pub key: usize,
    /// Active d-pad direction (0..4) for the d-pad; `None` for normal keys.
    pub dir: Option<usize>,
    /// VK code currently held down (`0` = none yet).
    pub vk: i64,
}

#[derive(Clone, Debug, Default)]
pub struct VirtualKeyboard {
    pub pressed: Vec<PressedKey>,
    pub edit_selected: Option<usize>,
    /// Finger dragging the selected key in edit-layout mode: (pointer, last pos).
    pub edit_drag: Option<(u64, Pos2)>,
}

impl VirtualKeyboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Leave edit-layout mode (clear selection and drag state).
    pub fn clear_edit(&mut self) {
        self.edit_selected = None;
        self.edit_drag = None;
    }

    pub fn is_pressed(&self, idx: usize) -> bool {
        self.pressed.iter().any(|p| p.key == idx)
    }

    pub fn pressed_dir(&self, idx: usize) -> Option<usize> {
        self.pressed.iter().find(|p| p.key == idx).and_then(|p| p.dir)
    }

    pub fn any_pressed(&self) -> bool {
        !self.pressed.is_empty()
    }

    fn dir_vk(prefs: &VInputPrefs, dir: usize) -> i64 {
        key_vk(prefs.dpad_key(dir))
    }

    /// Finger pressed on key `idx`: press it (or switch the d-pad direction).
    pub fn press(
        &mut self,
        pointer: u64,
        idx: usize,
        pos: Pos2,
        rect: Rect,
        prefs: &VInputPrefs,
        out: &mut Vec<EngineCommand>,
    ) {
        self.release_pointer(pointer, out);
        let Some(key) = prefs.keys.get(idx) else {
            return;
        };
        if key.is_dpad() {
            let g = key_geom(rect, prefs, key);
            let dir = dpad_direction(g, pos);
            let vk = dir.map(|d| Self::dir_vk(prefs, d)).unwrap_or(0);
            if vk != 0 {
                out.push(EngineCommand::KeyDown(vk, false));
            }
            self.pressed.push(PressedKey {
                pointer,
                key: idx,
                dir,
                vk,
            });
        } else {
            let vk = key_vk(&key.key);
            if vk != 0 {
                out.push(EngineCommand::KeyDown(vk, false));
            }
            self.pressed.push(PressedKey {
                pointer,
                key: idx,
                dir: None,
                vk,
            });
        }
    }

    /// Finger moved while holding a key: the d-pad follows the direction.
    pub fn move_pointer(
        &mut self,
        pointer: u64,
        pos: Pos2,
        rect: Rect,
        prefs: &VInputPrefs,
        out: &mut Vec<EngineCommand>,
    ) {
        let Some(p) = self.pressed.iter_mut().find(|p| p.pointer == pointer) else {
            return;
        };
        let is_dpad = prefs.keys.get(p.key).map(|k| k.is_dpad()).unwrap_or(false);
        if !is_dpad {
            return;
        }
        let g = key_geom(rect, prefs, &prefs.keys[p.key]);
        let new_dir = dpad_direction(g, pos);
        if new_dir == p.dir {
            return;
        }
        if p.vk != 0 {
            out.push(EngineCommand::KeyUp(p.vk));
        }
        p.dir = new_dir;
        p.vk = new_dir.map(|d| Self::dir_vk(prefs, d)).unwrap_or(0);
        if p.vk != 0 {
            out.push(EngineCommand::KeyDown(p.vk, false));
        }
    }

    /// Finger lifted: release its key.
    pub fn release_pointer(&mut self, pointer: u64, out: &mut Vec<EngineCommand>) {
        if let Some(pos) = self.pressed.iter().position(|p| p.pointer == pointer) {
            let p = self.pressed.remove(pos);
            if p.vk != 0 {
                out.push(EngineCommand::KeyUp(p.vk));
            }
        }
    }

    /// Release every held key (focus loss, mode switch, modal taking over).
    pub fn release_all(&mut self, out: &mut Vec<EngineCommand>) {
        for p in self.pressed.drain(..) {
            if p.vk != 0 {
                out.push(EngineCommand::KeyUp(p.vk));
            }
        }
    }

    /// Remove the selected key (edit layout) after releasing held keys.
    pub fn delete_selected(&mut self, prefs: &mut VInputPrefs, out: &mut Vec<EngineCommand>) {
        self.release_all(out);
        if let Some(idx) = self.edit_selected {
            if idx < prefs.keys.len() {
                prefs.keys.remove(idx);
            }
        }
        self.edit_selected = None;
        self.edit_drag = None;
    }

    /// Scale the selected key (edit layout).
    pub fn scale_selected(&mut self, prefs: &mut VInputPrefs, new_scale: f32) {
        if let Some(idx) = self.edit_selected {
            if let Some(key) = prefs.keys.get_mut(idx) {
                key.scale = new_scale.clamp(KEY_MIN_SCALE, KEY_MAX_SCALE);
            }
        }
    }

    // ---- edit-layout touch handling ----

    pub fn edit_start(
        &mut self,
        pointer: u64,
        pos: Pos2,
        rect: Rect,
        prefs: &mut VInputPrefs,
    ) -> bool {
        let hit = hit_test(rect, prefs, pos);
        self.edit_selected = hit;
        self.edit_drag = hit.map(|_| (pointer, pos));
        hit.is_some()
    }

    /// Drag the selected key while the same finger moves (edit layout).
    /// Returns true when the key position changed.
    pub fn edit_move(
        &mut self,
        pointer: u64,
        pos: Pos2,
        rect: Rect,
        prefs: &mut VInputPrefs,
    ) -> bool {
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return false;
        }
        let Some((drag_pointer, last)) = self.edit_drag else {
            return false;
        };
        if drag_pointer != pointer {
            return false;
        }
        self.edit_drag = Some((pointer, pos));
        let Some(idx) = self.edit_selected else {
            return false;
        };
        let Some(key) = prefs.keys.get_mut(idx) else {
            return false;
        };
        let dx = (pos.x - last.x) / rect.width();
        let dy = (pos.y - last.y) / rect.height();
        key.x = (key.x + dx).clamp(0.01, 0.99);
        key.y = (key.y + dy).clamp(0.01, 0.99);
        true
    }

    /// Finger lifted after dragging a key (edit layout).
    pub fn edit_end(&mut self, pointer: u64) -> bool {
        if matches!(self.edit_drag, Some((p, _)) if p == pointer) {
            self.edit_drag = None;
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

fn with_alpha(color: u32, mul: f32) -> Color32 {
    let a = (((color >> 24) & 0xFF) as f32 * mul).clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(
        ((color >> 16) & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        (color & 0xFF) as u8,
        a,
    )
}

fn argb_parts(color: u32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(
        ((color >> 16) & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        (color & 0xFF) as u8,
        alpha,
    )
}

fn draw_arrow(painter: &Painter, x: f32, y: f32, s: f32, dir: usize, color: Color32) {
    let pts: Vec<Pos2> = match dir {
        0 => vec![
            Pos2::new(x, y - s),
            Pos2::new(x - s * 0.78, y + s * 0.55),
            Pos2::new(x + s * 0.78, y + s * 0.55),
        ],
        1 => vec![
            Pos2::new(x, y + s),
            Pos2::new(x - s * 0.78, y - s * 0.55),
            Pos2::new(x + s * 0.78, y - s * 0.55),
        ],
        2 => vec![
            Pos2::new(x - s, y),
            Pos2::new(x + s * 0.55, y - s * 0.78),
            Pos2::new(x + s * 0.55, y + s * 0.78),
        ],
        _ => vec![
            Pos2::new(x + s, y),
            Pos2::new(x - s * 0.55, y - s * 0.78),
            Pos2::new(x - s * 0.55, y + s * 0.78),
        ],
    };
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Paint the virtual keyboard over the game view (NimbusVN `GamepadView`).
pub fn paint_keyboard(
    painter: &Painter,
    rect: Rect,
    prefs: &VInputPrefs,
    kb: &VirtualKeyboard,
    edit_mode: bool,
) {
    let alpha = prefs.opacity.clamp(0.25, 1.0);
    for (idx, key) in prefs.keys.iter().enumerate() {
        let g = key_geom(rect, prefs, key);
        if g.r <= 0.0 {
            continue;
        }
        let pressed = kb.is_pressed(idx);
        let accent = key.color;
        if edit_mode {
            let selected = kb.edit_selected == Some(idx);
            let pad = 6.0;
            let stroke = Stroke::new(
                if selected { 2.0 } else { 1.1 },
                if selected {
                    Color32::from_rgb(0xFF, 0xD3, 0x6E)
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 0x66)
                },
            );
            if key.shape == SHAPE_PILL {
                let hw = g.pill_half_w() + pad;
                let r = Rect::from_center_size(g.center(), Vec2::new(hw * 2.0, (g.r + pad) * 2.0));
                let pts = vec![
                    r.left_top(),
                    r.right_top(),
                    r.right_bottom(),
                    r.left_bottom(),
                    r.left_top(),
                ];
                painter.add(Shape::dashed_line(&pts, stroke, 7.0, 5.0));
            } else {
                let circle: Vec<Pos2> = (0..=24)
                    .map(|i| {
                        let a = i as f32 / 24.0 * std::f32::consts::TAU;
                        Pos2::new(g.x + (g.r + pad) * a.cos(), g.y + (g.r + pad) * a.sin())
                    })
                    .collect();
                painter.add(Shape::dashed_line(&circle, stroke, 7.0, 5.0));
            }
        }
        match key.shape {
            SHAPE_DPAD => {
                painter.circle_filled(
                    g.center(),
                    g.r,
                    with_alpha(0x55000000, alpha),
                );
                painter.circle_stroke(
                    g.center(),
                    g.r,
                    Stroke::new(2.0, argb_parts(accent, (190.0 * alpha) as u8)),
                );
                let s = g.r * 0.30;
                let off = g.r * 0.52;
                let active = kb.pressed_dir(idx);
                for dir in 0..4 {
                    let (dx, dy) = match dir {
                        0 => (0.0, -off),
                        1 => (0.0, off),
                        2 => (-off, 0.0),
                        _ => (off, 0.0),
                    };
                    let c = if pressed && active == Some(dir) {
                        argb_parts(accent, (230.0 * alpha) as u8)
                    } else {
                        with_alpha(0xB3EDF2FA, alpha)
                    };
                    draw_arrow(painter, g.x + dx, g.y + dy, s, dir, c);
                }
                painter.circle_filled(
                    g.center(),
                    g.r * 0.15,
                    argb_parts(accent, (70.0 * alpha) as u8),
                );
            }
            SHAPE_PILL => {
                let hw = g.pill_half_w();
                let r = Rect::from_center_size(g.center(), Vec2::new(hw * 2.0, g.r * 2.0));
                let fill = if pressed {
                    argb_parts(accent, (0x88 as f32 * alpha) as u8)
                } else {
                    with_alpha(0x66000000, alpha)
                };
                painter.rect_filled(r, CornerRadius::same(g.r as u8 + 1), fill);
                painter.rect_stroke(
                    r,
                    CornerRadius::same(g.r as u8 + 1),
                    Stroke::new(
                        1.5,
                        argb_parts(accent, ((if pressed { 255.0 } else { 190.0 }) * alpha) as u8),
                    ),
                    egui::StrokeKind::Inside,
                );
                let hh = g.r;
                let size = if key.label.chars().count() > 5 {
                    hh * 0.72
                } else {
                    hh * 0.95
                };
                painter.text(
                    g.center(),
                    Align2::CENTER_CENTER,
                    &key.label,
                    FontId::proportional(size.max(8.0)),
                    Color32::from_rgb(0xE8, 0xED, 0xF5),
                );
            }
            _ => {
                let fill = if pressed {
                    argb_parts(accent, (0x88 as f32 * alpha) as u8)
                } else {
                    with_alpha(0x66000000, alpha)
                };
                painter.circle_filled(g.center(), g.r, fill);
                painter.circle_stroke(
                    g.center(),
                    g.r,
                    Stroke::new(
                        2.0,
                        argb_parts(accent, ((if pressed { 255.0 } else { 205.0 }) * alpha) as u8),
                    ),
                );
                painter.text(
                    g.center(),
                    Align2::CENTER_CENTER,
                    &key.label,
                    FontId::proportional((g.r * 0.86).max(8.0)),
                    Color32::from_rgb(0xF2, 0xF5, 0xFA),
                );
            }
        }
    }
}

/// Where a finger landing on the game view is routed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchClaim {
    /// Consumed by egui UI (toolbar / settings / key picker / layout bar).
    Ui,
    /// Pressing a virtual keyboard key.
    Keyboard,
    /// Driving the virtual touchpad mouse.
    Mouse,
    /// Direct touch passed through to the game.
    Game,
}

/// Per-session claims for fingers currently on the screen.
#[derive(Clone, Debug, Default)]
pub struct TouchClaims {
    map: HashMap<u64, TouchClaim>,
}

impl TouchClaims {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn set(&mut self, id: u64, claim: TouchClaim) {
        self.map.insert(id, claim);
    }

    pub fn get(&self, id: u64) -> Option<TouchClaim> {
        self.map.get(&id).copied()
    }

    pub fn remove(&mut self, id: u64) -> Option<TouchClaim> {
        self.map.remove(&id)
    }

    /// Remove and return every finger currently claimed by `Game`.
    pub fn take_game_touches(&mut self) -> Vec<u64> {
        let mut out = Vec::new();
        self.map.retain(|id, claim| {
            if *claim == TouchClaim::Game {
                out.push(*id);
                false
            } else {
                true
            }
        });
        out
    }

    pub fn retain_without(&mut self, id: u64) {
        self.map.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> Rect {
        Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(760.0, 360.0))
    }

    #[test]
    fn default_keys_and_catalog_mapping() {
        let prefs = VInputPrefs::default();
        assert!(!prefs.keyboard_on && !prefs.mouse_on);
        assert_eq!(prefs.keys.len(), 9);
        let a = prefs.keys.iter().find(|k| k.id == "A").unwrap();
        assert_eq!(key_vk(&a.key), 13);
        let dpad = prefs.keys.iter().find(|k| k.is_dpad()).unwrap();
        assert_eq!(key_vk(prefs.dpad_key(0)), 38);
        assert_eq!(key_vk("PAGE_UP"), 33);
        assert_eq!(dpad.label, "方向盘");
    }

    #[test]
    fn hit_test_finds_keys_and_dpad_directions() {
        let prefs = VInputPrefs::default();
        let rect = view();
        let a_idx = prefs.keys.iter().position(|k| k.id == "A").unwrap();
        let a = key_geom(rect, &prefs, &prefs.keys[a_idx]);
        assert_eq!(hit_test(rect, &prefs, a.center()), Some(a_idx));
        assert_eq!(hit_test(rect, &prefs, Pos2::new(380.0, 200.0)), None);

        let dpad_idx = prefs.keys.iter().position(|k| k.is_dpad()).unwrap();
        let d = key_geom(rect, &prefs, &prefs.keys[dpad_idx]);
        assert_eq!(dpad_direction(d, Pos2::new(d.x, d.y - d.r * 0.7)), Some(0));
        assert_eq!(dpad_direction(d, Pos2::new(d.x + d.r * 0.7, d.y)), Some(3));
        assert_eq!(dpad_direction(d, d.center()), None);
    }

    #[test]
    fn keyboard_press_and_dpad_direction_switch() {
        let prefs = VInputPrefs::default();
        let rect = view();
        let mut kb = VirtualKeyboard::new();
        let mut out = Vec::new();

        let a_idx = prefs.keys.iter().position(|k| k.id == "A").unwrap();
        let a = key_geom(rect, &prefs, &prefs.keys[a_idx]);
        kb.press(7, a_idx, a.center(), rect, &prefs, &mut out);
        assert!(matches!(out[0], EngineCommand::KeyDown(13, false)));
        kb.release_pointer(7, &mut out);
        assert!(matches!(out[1], EngineCommand::KeyUp(13)));
        assert!(!kb.any_pressed());

        out.clear();
        let dpad_idx = prefs.keys.iter().position(|k| k.is_dpad()).unwrap();
        let d = key_geom(rect, &prefs, &prefs.keys[dpad_idx]);
        kb.press(1, dpad_idx, Pos2::new(d.x, d.y - d.r * 0.7), rect, &prefs, &mut out);
        assert!(matches!(out[0], EngineCommand::KeyDown(38, false)));
        out.clear();
        // Slide to the right: up released, right pressed.
        kb.move_pointer(1, Pos2::new(d.x + d.r * 0.7, d.y), rect, &prefs, &mut out);
        assert!(matches!(out[0], EngineCommand::KeyUp(38)));
        assert!(matches!(out[1], EngineCommand::KeyDown(39, false)));
        out.clear();
        kb.release_all(&mut out);
        assert!(matches!(out[0], EngineCommand::KeyUp(39)));
    }

    #[test]
    fn edit_layout_drags_scales_and_deletes() {
        let mut prefs = VInputPrefs::default();
        let rect = view();
        let mut kb = VirtualKeyboard::new();
        let a_idx = prefs.keys.iter().position(|k| k.id == "A").unwrap();
        let a = key_geom(rect, &prefs, &prefs.keys[a_idx]);
        assert!(kb.edit_start(3, a.center(), rect, &mut prefs));
        assert_eq!(kb.edit_selected, Some(a_idx));
        let before = (prefs.keys[a_idx].x, prefs.keys[a_idx].y);
        assert!(kb.edit_move(3, a.center() + Vec2::new(-76.0, -36.0), rect, &mut prefs));
        assert!((prefs.keys[a_idx].x - (before.0 - 0.1)).abs() < 1e-4);
        assert!((prefs.keys[a_idx].y - (before.1 - 0.1)).abs() < 1e-4);
        kb.scale_selected(&mut prefs, 5.0);
        assert_eq!(prefs.keys[a_idx].scale, KEY_MAX_SCALE);
        let mut out = Vec::new();
        kb.delete_selected(&mut prefs, &mut out);
        assert_eq!(prefs.keys.len(), 8);
        assert!(kb.edit_selected.is_none());
    }

    #[test]
    fn claims_track_game_touches() {
        let mut claims = TouchClaims::new();
        claims.set(1, TouchClaim::Game);
        claims.set(2, TouchClaim::Mouse);
        claims.set(3, TouchClaim::Game);
        claims.set(4, TouchClaim::Keyboard);
        assert_eq!(claims.get(2), Some(TouchClaim::Mouse));
        let game = claims.take_game_touches();
        assert_eq!(game.len(), 2);
        assert!(game.contains(&1) && game.contains(&3));
        assert_eq!(claims.get(2), Some(TouchClaim::Mouse));
        assert!(claims.remove(4).is_some());
    }

    #[test]
    fn prefs_roundtrip_and_defaults_for_missing_fields() {
        let prefs = VInputPrefs::default();
        let json = serde_json::to_string(&prefs).unwrap();
        let back: VInputPrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(back.keys.len(), 9);
        assert_eq!(back.dpad.up, "UP");
        // Old/partial configs fall back to defaults.
        let partial: VInputPrefs = serde_json::from_str(r#"{"mouseOn":true}"#).unwrap();
        assert!(partial.mouse_on);
        assert!(!partial.keyboard_on);
        assert_eq!(partial.keys.len(), 9);
        assert_eq!(partial.opacity, 0.85);
    }
}
