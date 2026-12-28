//! egui overlays for the mobile virtual controls: the floating toolbar
//! (`鼠标 / 键盘 / 输入法 / 设置 / 收起`), the settings panel, the key-mapping
//! picker, the edit-layout bar and the IME text bar.
//!
//! Touch input to these overlays is regular egui pointer interaction; the
//! game view's raw-touch router ignores fingers whose start position lies in
//! the rects returned here.

use egui::{Align2, Color32, CornerRadius, FontId, Margin, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Vec2};

use crate::engine::EngineCommand;
use crate::theme;
use crate::vinput::{
    catalog_group, catalog_groups, key_label, VirtualKey, VirtualKeyboard, VInputPrefs,
    KEY_MAX_SCALE, KEY_MIN_SCALE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickTarget {
    /// Change the catalog key mapped to a normal virtual key.
    Key(usize),
    /// Change the catalog key mapped to a d-pad direction (0..4).
    Dpad(usize),
    /// Pick a catalog key for a new virtual key.
    AddKey,
}

pub struct VPanelState {
    pub settings_open: bool,
    pub picking: Option<PickTarget>,
    pub edit_mode: bool,
    /// Soft-keyboard text bar for typing into the game.
    pub ime_active: bool,
    pub ime_text: String,
    /// Number of chars of `ime_text` already forwarded to the game.
    pub ime_sent: usize,
    pub ime_focus_pending: bool,
}

impl Default for VPanelState {
    fn default() -> Self {
        Self {
            settings_open: false,
            picking: None,
            edit_mode: false,
            ime_active: false,
            ime_text: String::new(),
            ime_sent: 0,
            ime_focus_pending: false,
        }
    }
}

/// Side effects the caller applies after drawing the overlays.
#[derive(Default)]
pub struct VUiOutcome {
    /// Virtual mouse was switched off / edit layout started: release the cursor.
    pub release_mouse: bool,
    /// Persist `VInputPrefs` to `vinput.json`.
    pub save: bool,
}

fn toolbar_btn(ui: &mut egui::Ui, label: &str, active: bool, min_w: f32, font: f32) -> egui::Response {
    let text_color = if active {
        Color32::from_rgb(0xA9, 0xCC, 0xFF)
    } else {
        Color32::from_rgb(0xE7, 0xEB, 0xF2)
    };
    let btn = egui::Button::new(RichText::new(label).size(font).color(text_color))
        .fill(if active {
            Color32::from_rgba_unmultiplied(0x2E, 0x6B, 0xD6, 0x33)
        } else {
            Color32::TRANSPARENT
        })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(15))
        .min_size(Vec2::new(min_w, 30.0));
    ui.add(btn)
}

/// Floating toolbar at the top-right: `鼠标 键盘 输入法 设置 收起`, collapsed
/// to a circular `≡` handle.
pub fn show_toolbar(
    ctx: &egui::Context,
    prefs: &mut VInputPrefs,
    panel: &mut VPanelState,
    kb: &mut VirtualKeyboard,
    cmds: &mut Vec<EngineCommand>,
    out: &mut VUiOutcome,
) -> Rect {
    let mut clicked: Option<&'static str> = None;
    let resp = egui::Area::new(egui::Id::unique("vinput-toolbar"))
        .order(egui::Order::Foreground)
        .anchor(Align2::RIGHT_TOP, [-12.0, -10.0])
        .show(ctx, |ui| {
            ui.spacing_mut().button_padding = Vec2::new(9.0, 4.0);
            ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(0x18, 0x1C, 0x22, 0xD9))
                .stroke(Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 0x33),
                ))
                .corner_radius(CornerRadius::same(19))
                .inner_margin(Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if prefs.collapsed {
                            if toolbar_btn(ui, "≡", false, 30.0, 18.0).clicked() {
                                clicked = Some("expand");
                            }
                        } else {
                            if toolbar_btn(ui, "鼠标", prefs.mouse_on, 0.0, 12.5).clicked() {
                                clicked = Some("mouse");
                            }
                            if toolbar_btn(ui, "键盘", prefs.keyboard_on, 0.0, 12.5).clicked() {
                                clicked = Some("keyboard");
                            }
                            if toolbar_btn(ui, "输入法", panel.ime_active, 0.0, 12.5).clicked() {
                                clicked = Some("ime");
                            }
                            if toolbar_btn(ui, "设置", panel.settings_open, 0.0, 12.5).clicked() {
                                clicked = Some("settings");
                            }
                            if toolbar_btn(ui, "收起", false, 0.0, 12.5).clicked() {
                                clicked = Some("collapse");
                            }
                        }
                    });
                });
        });
    match clicked {
        Some("expand") => {
            prefs.collapsed = false;
            out.save = true;
        }
        Some("collapse") => {
            prefs.collapsed = true;
            panel.settings_open = false;
            panel.picking = None;
            out.save = true;
        }
        Some("mouse") => {
            prefs.mouse_on = !prefs.mouse_on;
            if !prefs.mouse_on {
                out.release_mouse = true;
            }
            out.save = true;
        }
        Some("keyboard") => {
            prefs.keyboard_on = !prefs.keyboard_on;
            if !prefs.keyboard_on {
                kb.release_all(cmds);
                kb.clear_edit();
                panel.edit_mode = false;
            }
            out.save = true;
        }
        Some("ime") => {
            panel.ime_active = !panel.ime_active;
            panel.ime_text.clear();
            panel.ime_sent = 0;
            if panel.ime_active {
                panel.ime_focus_pending = true;
            }
        }
        Some("settings") => {
            panel.settings_open = !panel.settings_open;
            if panel.settings_open {
                panel.picking = None;
            }
        }
        _ => {}
    }
    resp.response.rect
}

fn kv_row(ui: &mut egui::Ui, left: &str, right: &str, right_color: Color32) -> bool {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(255, 255, 255, 14),
        );
    }
    let p = ui.painter_at(rect);
    p.text(
        Pos2::new(rect.left() + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        left,
        FontId::proportional(14.0),
        Color32::from_rgb(0xE7, 0xEB, 0xF2),
    );
    let galley = p.layout_no_wrap(right.to_string(), FontId::proportional(12.5), right_color);
    let chip_w = galley.size().x + 18.0;
    let chip = Rect::from_center_size(
        Pos2::new(rect.right() - 6.0 - chip_w * 0.5, rect.center().y),
        Vec2::new(chip_w, 22.0),
    );
    p.rect_filled(
        chip,
        CornerRadius::same(8),
        Color32::from_rgba_unmultiplied(0x2E, 0x6B, 0xD6, 0x33),
    );
    p.text(
        chip.center(),
        Align2::CENTER_CENTER,
        right,
        FontId::proportional(12.5),
        right_color,
    );
    resp.clicked()
}

fn dim_screen(ctx: &egui::Context, id: &str, viewport: Rect, alpha: u8) {
    egui::Area::new(egui::Id::unique(id))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(viewport.size(), Sense::hover());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0x0B, 0x0D, 0x10, alpha));
        });
}

/// Virtual-controls settings panel (scrollable card, fits landscape phones).
pub fn show_settings(
    ctx: &egui::Context,
    viewport: Rect,
    prefs: &mut VInputPrefs,
    panel: &mut VPanelState,
    kb: &mut VirtualKeyboard,
    cmds: &mut Vec<EngineCommand>,
    out: &mut VUiOutcome,
) -> Rect {
    if !panel.settings_open {
        return Rect::NOTHING;
    }
    dim_screen(ctx, "vinput-settings-dim", viewport, 0xE6);
    let card_w = (viewport.width() - 36.0).clamp(280.0, 400.0);
    let max_scroll_h = (viewport.height() - 56.0).clamp(140.0, 620.0);
    let mut close = false;
    let mut reset_all = false;
    let mut start_edit = false;
    let mut pick: Option<PickTarget> = None;

    let resp = egui::Area::new(egui::Id::unique("vinput-settings"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(0x1A, 0x1E, 0x24, 0xF2))
                .stroke(Stroke::new(1.0, Color32::from_rgb(0x34, 0x3B, 0x47)))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(card_w);
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    egui::Sides::new().show(
                        ui,
                        |ui| {
                            ui.label(
                                RichText::new("虚拟按键")
                                    .size(17.0)
                                    .strong()
                                    .color(theme::TEXT),
                            );
                        },
                        |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("关闭").size(12.5).color(theme::MUTED),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                close = true;
                            }
                        },
                    );
                    ui.label(
                        RichText::new("默认只是一套内置键位，位置、大小、增删都可以改")
                            .size(11.0)
                            .color(theme::DIM),
                    );
                    ScrollArea::vertical()
                        .max_height(max_scroll_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if ui
                                .checkbox(&mut prefs.show_toolbar, "显示悬浮工具条")
                                .changed()
                            {
                                out.save = true;
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new("隐藏后可在启动器「设置 → 手机虚拟控件」重新开启")
                                        .size(11.0)
                                        .color(theme::DIM),
                                )
                                .wrap(),
                            );
                            if ui.checkbox(&mut prefs.keyboard_on, "显示虚拟键盘").changed() {
                                if !prefs.keyboard_on {
                                    kb.release_all(cmds);
                                    kb.clear_edit();
                                }
                                out.save = true;
                            }
                            if ui.checkbox(&mut prefs.mouse_on, "显示虚拟鼠标").changed() {
                                if !prefs.mouse_on {
                                    out.release_mouse = true;
                                }
                                out.save = true;
                            }
                            if ui
                                .checkbox(&mut prefs.show_hint, "显示鼠标操作提示")
                                .changed()
                            {
                                out.save = true;
                            }
                            if kv_row(
                                ui,
                                "调整布局",
                                "点选后拖动 / 缩放 ›",
                                Color32::from_rgb(0x9A, 0xA4, 0xB2),
                            ) {
                                start_edit = true;
                            }
                            ui.label(
                                RichText::new("点选按键后拖动位置，底部滑杆调大小 / 删除")
                                    .size(11.0)
                                    .color(theme::DIM),
                            );
                            ui.add_space(2.0);
                            ui.add(
                                egui::Slider::new(&mut prefs.opacity, 0.3..=1.0)
                                    .text("透明度")
                                    .show_value(false),
                            );
                            ui.add(
                                egui::Slider::new(&mut prefs.scale, 0.8..=1.4)
                                    .text("手柄大小")
                                    .show_value(false),
                            );
                            ui.add(
                                egui::Slider::new(&mut prefs.mouse_scale, 0.7..=1.6)
                                    .text("光标大小")
                                    .show_value(false),
                            );
                            ui.separator();
                            egui::Sides::new().show(
                                ui,
                                |ui| {
                                    ui.label(
                                        RichText::new("键位映射")
                                            .size(13.0)
                                            .strong()
                                            .color(theme::TEXT),
                                    );
                                },
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("恢复默认键位")
                                                    .size(11.0)
                                                    .color(theme::ACCENT),
                                            )
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        kb.release_all(cmds);
                                        prefs.keys = VirtualKey::defaults();
                                        prefs.dpad = Default::default();
                                        kb.clear_edit();
                                        pick = None;
                                        out.save = true;
                                    }
                                },
                            );
                            ui.label(
                                RichText::new("点一行改目标按键；加号可以新增一个按键")
                                    .size(11.0)
                                    .color(theme::DIM),
                            );
                            let mut click_rows: Vec<PickTarget> = Vec::new();
                            let keys_snapshot = prefs.keys.clone();
                            let dpad_snapshot = prefs.dpad.clone();
                            for (idx, key) in keys_snapshot.iter().enumerate() {
                                if idx >= prefs.keys.len() {
                                    break;
                                }
                                if key.is_dpad() {
                                    for (d, name) in ["方向上", "方向下", "方向左", "方向右"]
                                        .iter()
                                        .enumerate()
                                    {
                                        if kv_row(
                                            ui,
                                            name,
                                            key_label(dpad_snapshot.get(d)),
                                            Color32::from_rgb(0x7F, 0xB6, 0xFF),
                                        ) {
                                            click_rows.push(PickTarget::Dpad(d));
                                        }
                                    }
                                } else if kv_row(
                                    ui,
                                    &key.label,
                                    key_label(&key.key),
                                    Color32::from_rgb(0x7F, 0xB6, 0xFF),
                                ) {
                                    click_rows.push(PickTarget::Key(idx));
                                }
                            }
                            if kv_row(
                                ui,
                                "＋ 添加按键",
                                "选择键位",
                                Color32::from_rgb(0x7F, 0xB6, 0xFF),
                            ) {
                                click_rows.push(PickTarget::AddKey);
                            }
                            if let Some(t) = click_rows.into_iter().last() {
                                pick = Some(t);
                            }
                            ui.add_space(4.0);
                            let (l, r) = egui::Sides::new().show(
                                ui,
                                |ui| {
                                    let mut a = false;
                                    if ui
                                        .add_sized(
                                            [ui.available_width(), 34.0],
                                            theme::ghost_button("重置全部"),
                                        )
                                        .clicked()
                                    {
                                        a = true;
                                    }
                                    a
                                },
                                |ui| {
                                    let mut a = false;
                                    if ui
                                        .add_sized(
                                            [ui.available_width(), 34.0],
                                            theme::primary_button("完成"),
                                        )
                                        .clicked()
                                    {
                                        a = true;
                                    }
                                    a
                                },
                            );
                            if l {
                                reset_all = true;
                            }
                            if r {
                                close = true;
                            }
                        });
                });
        });

    if let Some(t) = pick {
        panel.picking = Some(t);
    }
    if start_edit {
        panel.settings_open = false;
        panel.picking = None;
        panel.edit_mode = true;
        kb.clear_edit();
        kb.release_all(cmds);
        prefs.keyboard_on = true;
        prefs.collapsed = false;
        panel.ime_active = false;
        out.release_mouse = true;
        out.save = true;
    }
    if reset_all {
        kb.release_all(cmds);
        *prefs = VInputPrefs::default();
        kb.clear_edit();
        panel.picking = None;
        panel.edit_mode = false;
        out.release_mouse = true;
        out.save = true;
    }
    if close {
        panel.settings_open = false;
        panel.picking = None;
    }
    resp.response.rect
}

/// Key picker overlay: grouped chips from the key catalog.
pub fn show_key_picker(
    ctx: &egui::Context,
    viewport: Rect,
    prefs: &mut VInputPrefs,
    panel: &mut VPanelState,
    kb: &mut VirtualKeyboard,
    cmds: &mut Vec<EngineCommand>,
    out: &mut VUiOutcome,
) -> Rect {
    let Some(target) = panel.picking else {
        return Rect::NOTHING;
    };
    dim_screen(ctx, "vinput-picker-dim", viewport, 0xD0);
    let title = match target {
        PickTarget::Key(idx) => format!(
            "选择按键 · {}",
            prefs
                .keys
                .get(idx)
                .map(|k| k.label.clone())
                .unwrap_or_default()
        ),
        PickTarget::Dpad(d) => format!(
            "选择按键 · 方向{}",
            ["上", "下", "左", "右"].get(d).copied().unwrap_or("")
        ),
        PickTarget::AddKey => "添加按键".to_string(),
    };
    let card_w = (viewport.width() - 40.0).clamp(280.0, 440.0);
    let scroll_h = (viewport.height() - 96.0).clamp(110.0, 560.0);
    let mut chosen: Option<&'static str> = None;
    let mut cancel = false;

    let resp = egui::Area::new(egui::Id::unique("vinput-picker"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(0x1A, 0x1E, 0x24, 0xF5))
                .stroke(Stroke::new(1.0, Color32::from_rgb(0x34, 0x3B, 0x47)))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(card_w);
                    egui::Sides::new().show(
                        ui,
                        |ui| {
                            ui.label(
                                RichText::new(title.clone())
                                    .size(15.0)
                                    .strong()
                                    .color(theme::TEXT),
                            );
                        },
                        |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("取消").size(12.5).color(theme::MUTED),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                cancel = true;
                            }
                        },
                    );
                    ui.add_space(2.0);
                    ScrollArea::vertical()
                        .max_height(scroll_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            for group in catalog_groups() {
                                ui.label(
                                    RichText::new(group).size(11.5).color(theme::MUTED),
                                );
                                let keys = catalog_group(group);
                                let gap = 6.0;
                                let inner_w = ui.available_width();
                                let chip_w = ((inner_w - gap * 5.0) / 6.0).max(38.0);
                                for row in keys.chunks(6) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(gap, 6.0);
                                        for k in row {
                                            let btn = egui::Button::new(
                                                RichText::new(k.label)
                                                    .size(12.0)
                                                    .color(Color32::from_rgb(0xE7, 0xEB, 0xF2)),
                                            )
                                            .fill(Color32::from_rgb(0x2A, 0x30, 0x38))
                                            .stroke(Stroke::new(
                                                1.0,
                                                Color32::from_rgb(0x3A, 0x42, 0x50),
                                            ))
                                            .corner_radius(CornerRadius::same(8));
                                            if ui
                                                .add_sized([chip_w, 30.0], btn)
                                                .clicked()
                                            {
                                                chosen = Some(k.id);
                                            }
                                        }
                                    });
                                }
                                ui.add_space(4.0);
                            }
                        });
                });
        });

    if let Some(id) = chosen {
        match target {
            PickTarget::Key(idx) => {
                kb.release_all(cmds);
                if let Some(k) = prefs.keys.get_mut(idx) {
                    let old_label = key_label(&k.key);
                    k.key = id.to_string();
                    if k.label == old_label {
                        k.label = key_label(id).to_string();
                    }
                }
                out.save = true;
                panel.picking = None;
            }
            PickTarget::Dpad(d) => {
                kb.release_all(cmds);
                prefs.dpad.set(d, id);
                out.save = true;
                panel.picking = None;
            }
            PickTarget::AddKey => {
                kb.release_all(cmds);
                let idx = prefs.keys.len();
                prefs.keys.push(VirtualKey::create(id, idx));
                out.save = true;
                panel.picking = None;
                panel.settings_open = false;
                panel.edit_mode = true;
                panel.ime_active = false;
                kb.clear_edit();
                kb.edit_selected = Some(idx);
                prefs.keyboard_on = true;
                prefs.collapsed = false;
                out.release_mouse = true;
            }
        }
    }
    if cancel {
        panel.picking = None;
    }
    resp.response.rect
}

/// Bottom bar shown while editing the virtual keyboard layout.
pub fn show_layout_bar(
    ctx: &egui::Context,
    prefs: &mut VInputPrefs,
    panel: &mut VPanelState,
    kb: &mut VirtualKeyboard,
    cmds: &mut Vec<EngineCommand>,
    out: &mut VUiOutcome,
) -> Rect {
    if !panel.edit_mode {
        return Rect::NOTHING;
    }
    let mut delta: f32 = 0.0;
    let mut deleted = false;
    let mut done = false;
    let mut slider_val: f32 = 1.0;
    let mut slider_changed = false;
    let resp = egui::Area::new(egui::Id::unique("vinput-layout-bar"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, [0.0, -14.0])
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(0x1A, 0x1E, 0x24, 0xE6))
                .stroke(Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 0x33),
                ))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    ui.horizontal(|ui| {
                        let selected_label = kb
                            .edit_selected
                            .and_then(|i| prefs.keys.get(i))
                            .map(|k| k.label.clone());
                        let has_sel = selected_label.is_some();
                        slider_val = kb
                            .edit_selected
                            .and_then(|i| prefs.keys.get(i))
                            .map(|k| k.scale)
                            .unwrap_or(1.0);
                        ui.add_sized(
                            [72.0, 28.0],
                            egui::Label::new(
                                RichText::new(
                                    selected_label.unwrap_or_else(|| "点选一个按键".to_string()),
                                )
                                .size(12.5)
                                .color(theme::TEXT),
                            )
                            .truncate(),
                        );
                        if ui
                            .add_enabled(has_sel, egui::Button::new(RichText::new("−").size(16.0)))
                            .clicked()
                        {
                            delta = -0.05;
                        }
                        let sl = ui.add_enabled(
                            has_sel,
                            egui::Slider::new(&mut slider_val, KEY_MIN_SCALE..=KEY_MAX_SCALE)
                                .show_value(false),
                        );
                        if sl.changed() {
                            slider_changed = true;
                        }
                        if ui
                            .add_enabled(has_sel, egui::Button::new(RichText::new("+").size(16.0)))
                            .clicked()
                        {
                            delta = 0.05;
                        }
                        if ui
                            .add_enabled(
                                has_sel,
                                egui::Button::new(
                                    RichText::new("删除").size(12.5).color(Color32::from_rgb(0xFF, 0x9F, 0x9F)),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE),
                            )
                            .clicked()
                        {
                            deleted = true;
                        }
                        if ui.add(theme::primary_button("完成")).clicked() {
                            done = true;
                        }
                    });
                });
        });
    if slider_changed {
        kb.scale_selected(prefs, slider_val);
        out.save = true;
    }
    if delta != 0.0 {
        kb.scale_selected(prefs, slider_val + delta);
        out.save = true;
    }
    if deleted {
        kb.delete_selected(prefs, cmds);
        out.save = true;
    }
    if done {
        panel.edit_mode = false;
        kb.clear_edit();
        out.save = true;
    }
    resp.response.rect
}

/// Small IME text bar: focusing its text field opens the soft keyboard and
/// typed/committed text is forwarded to the game as `KeyPress`.
pub fn show_ime_bar(
    ctx: &egui::Context,
    panel: &mut VPanelState,
) -> Rect {
    if !panel.ime_active {
        return Rect::NOTHING;
    }
    let resp = egui::Area::new(egui::Id::unique("vinput-ime-bar"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_TOP, [0.0, 56.0])
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(0x18, 0x1C, 0x22, 0xE6))
                .stroke(Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 0x33),
                ))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("输入法").size(12.0).color(theme::MUTED));
                        let te = egui::TextEdit::singleline(&mut panel.ime_text)
                            .desired_width(220.0)
                            .hint_text("输入文字发送到游戏");
                        let r = ui.add(te);
                        if panel.ime_focus_pending {
                            r.request_focus();
                            panel.ime_focus_pending = false;
                        }
                        if ui.add(theme::ghost_button("关闭")).clicked() {
                            panel.ime_active = false;
                            panel.ime_text.clear();
                            panel.ime_sent = 0;
                        }
                    });
                });
        });
    resp.response.rect
}
