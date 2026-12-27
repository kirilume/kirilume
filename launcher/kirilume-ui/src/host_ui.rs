//! egui modals for host-provided interactive UI: message box (System.inform),
//! input box (System.inputString) and the in-game menu (Window.menu popup).
//! Rendered over the game view; the engine worker thread is blocked waiting
//! for the answer.

use std::time::Instant;

use egui::{Align2, Color32, CornerRadius, Margin, RichText, Sense, Stroke, Vec2};

use crate::engine::{HostUiAnswer, HostUiRequest, UiMenuItem};
use crate::theme;

pub struct HostUiDialog {
    pub id: u64,
    pub request: HostUiRequest,
    pub input_text: String,
    pub menu_stack: Vec<usize>,
    pub focus_pending: bool,
    #[allow(dead_code)]
    pub opened_at: Instant,
}

impl HostUiDialog {
    pub fn new(id: u64, request: HostUiRequest) -> Self {
        let input_text = match &request {
            HostUiRequest::Input { initial, .. } => initial.clone(),
            _ => String::new(),
        };
        Self {
            id,
            request,
            input_text,
            menu_stack: Vec::new(),
            focus_pending: true,
            opened_at: Instant::now(),
        }
    }
}

/// KAG3 captions carry Win32 mnemonics ("(&S)") and tab-separated shortcuts.
pub fn clean_caption(caption: &str) -> (String, String) {
    let (main, shortcut) = match caption.split_once('\t') {
        Some((a, b)) => (a, b.trim().to_string()),
        None => (caption, String::new()),
    };
    (main.replace('&', "").trim().to_string(), shortcut)
}

fn header(ui: &mut egui::Ui, title: &str, back: Option<&mut bool>, close: &mut bool) {
    egui::Sides::new().show(
        ui,
        |ui| {
            if let Some(back) = back {
                if ui.button(RichText::new("‹ 返回").color(theme::MUTED)).clicked() {
                    *back = true;
                }
            }
            ui.label(RichText::new(title).size(16.5).strong().color(theme::TEXT));
        },
        |ui| {
            if ui.button(RichText::new("×").size(18.0).color(theme::MUTED)).clicked() {
                *close = true;
            }
        },
    );
}

/// Render the modal overlay. Returns `Some(answer)` once the user responded.
pub fn show(ctx: &egui::Context, dlg: &mut HostUiDialog) -> Option<HostUiAnswer> {
    let request = dlg.request.clone();
    let mut answer: Option<HostUiAnswer> = None;

    // Esc (or Android Back): cancel input, go back/close menu, or pick the
    // trailing message button.
    let cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.key_pressed(egui::Key::BrowserBack));
    if cancel {
        match &request {
            HostUiRequest::Input { .. } => return Some(HostUiAnswer::Input(None)),
            HostUiRequest::Menu { .. } => {
                if dlg.menu_stack.is_empty() {
                    return Some(HostUiAnswer::Item(None));
                }
                dlg.menu_stack.pop();
            }
            HostUiRequest::Message { buttons, .. } => {
                let last = buttons.len().saturating_sub(1) as i64;
                return Some(HostUiAnswer::Index(last));
            }
        }
    }

    // Dimmed backdrop; clicking it cancels input / closes the menu.
    let screen = ctx.viewport_rect();
    egui::Area::new(egui::Id::new("kirilume-hud-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::Pos2::ZERO)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha(160));
            if resp.clicked() {
                match &request {
                    HostUiRequest::Input { .. } => answer = Some(HostUiAnswer::Input(None)),
                    HostUiRequest::Menu { .. } => {
                        if dlg.menu_stack.is_empty() {
                            answer = Some(HostUiAnswer::Item(None));
                        } else {
                            dlg.menu_stack.pop();
                        }
                    }
                    HostUiRequest::Message { .. } => {}
                }
            }
        });
    if answer.is_some() {
        return answer;
    }

    let panel_w = (screen.width() - 56.0).clamp(260.0, 430.0);
    let screen_h = screen.height();
    egui::Area::new(egui::Id::new("kirilume-hud-panel"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::PANEL_STRONG)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(panel_w);
                    match &request {
                        HostUiRequest::Message {
                            caption,
                            text,
                            buttons,
                        } => {
                            let mut back = false;
                            let mut close = false;
                            header(ui, caption, None, &mut close);
                            let _ = back;
                            egui::Frame::new()
                                .fill(Color32::from_rgb(10, 13, 24))
                                .stroke(Stroke::new(1.0, theme::BORDER))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::same(12))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(text).size(14.5).color(theme::TEXT),
                                        )
                                        .wrap(),
                                    );
                                });
                            ui.add_space(6.0);
                            if buttons.len() <= 2 {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        for (i, label) in buttons.iter().enumerate().rev() {
                                            let (cap, _) = clean_caption(label);
                                            let cap = if cap.is_empty() {
                                                format!("按钮 {}", i + 1)
                                            } else {
                                                cap
                                            };
                                            let clicked = if i == 0 {
                                                ui.add(theme::primary_button(cap)).clicked()
                                            } else {
                                                ui.add(theme::ghost_button(cap)).clicked()
                                            };
                                            if clicked {
                                                answer = Some(HostUiAnswer::Index(i as i64));
                                            }
                                        }
                                    },
                                );
                            } else {
                                ui.vertical(|ui| {
                                    for (i, label) in buttons.iter().enumerate() {
                                        let (cap, _) = clean_caption(label);
                                        let cap = if cap.is_empty() {
                                            format!("按钮 {}", i + 1)
                                        } else {
                                            cap
                                        };
                                        let btn = if i == 0 {
                                            theme::primary_button(cap)
                                        } else {
                                            theme::ghost_button(cap)
                                        };
                                        if ui
                                            .add_sized([ui.available_width(), 34.0], btn)
                                            .clicked()
                                        {
                                            answer = Some(HostUiAnswer::Index(i as i64));
                                        }
                                    }
                                });
                            }
                        }
                        HostUiRequest::Input {
                            caption,
                            prompt,
                            ..
                        } => {
                            let mut back = false;
                            let mut close = false;
                            header(
                                ui,
                                if caption.is_empty() { "输入" } else { caption },
                                None,
                                &mut close,
                            );
                            let _ = back;
                            if !prompt.is_empty() {
                                ui.label(RichText::new(prompt).color(theme::MUTED).size(13.5));
                            }
                            let edit = egui::TextEdit::singleline(&mut dlg.input_text)
                                .desired_width(f32::INFINITY)
                                .background_color(Color32::from_rgb(10, 13, 24))
                                .margin(Margin::symmetric(10, 9));
                            let resp = ui.add(edit);
                            if dlg.focus_pending {
                                resp.request_focus();
                                dlg.focus_pending = false;
                            }
                            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if resp.lost_focus() && enter {
                                answer = Some(HostUiAnswer::Input(Some(dlg.input_text.clone())));
                            }
                            ui.add_space(4.0);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add(theme::primary_button("确定")).clicked() {
                                    answer = Some(HostUiAnswer::Input(Some(dlg.input_text.clone())));
                                }
                                if ui.add(theme::ghost_button("取消")).clicked() {
                                    answer = Some(HostUiAnswer::Input(None));
                                }
                            });
                            if close {
                                answer = Some(HostUiAnswer::Input(None));
                            }
                        }
                        HostUiRequest::Menu { items } => {
                            // Resolve the current drill-down level.
                            let mut cur: &[UiMenuItem] = items;
                            let mut title = "游戏菜单".to_string();
                            for &idx in &dlg.menu_stack {
                                if let Some(it) = cur.get(idx) {
                                    let (cap, _) = clean_caption(&it.caption);
                                    if !cap.is_empty() {
                                        title = cap;
                                    }
                                    cur = &it.children;
                                }
                            }
                            let mut back = false;
                            let mut close = false;
                            header(
                                ui,
                                &title,
                                if dlg.menu_stack.is_empty() {
                                    None
                                } else {
                                    Some(&mut back)
                                },
                                &mut close,
                            );
                            if close {
                                answer = Some(HostUiAnswer::Item(None));
                            }
                            // Let the list use most of the viewport height so
                            // long game menus (e.g. KAG's right-click menu)
                            // show many rows on phones before scrolling.
                            let max_h = (screen_h - 96.0).clamp(140.0, 620.0);
                            egui::ScrollArea::vertical()
                                .max_height(max_h)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    if cur.is_empty() {
                                        ui.label(RichText::new("（菜单为空）").color(theme::DIM));
                                    }
                                    for (i, item) in cur.iter().enumerate() {
                                        if item.separator {
                                            ui.add_space(3.0);
                                            ui.separator();
                                            ui.add_space(1.0);
                                            continue;
                                        }
                                        let (cap, shortcut) = clean_caption(&item.caption);
                                        let mut label = String::new();
                                        if item.checked {
                                            label.push_str("✓  ");
                                        }
                                        label.push_str(&cap);
                                        if !shortcut.is_empty() {
                                            label.push_str(&format!("    {shortcut}"));
                                        }
                                        if !item.children.is_empty() {
                                            label.push_str("  ›");
                                        }
                                        let color = if !item.enabled {
                                            theme::DIM
                                        } else if item.checked {
                                            Color32::from_rgb(199, 210, 254)
                                        } else {
                                            theme::TEXT
                                        };
                                        let btn = egui::Button::new(
                                            RichText::new(label).color(color).size(14.0),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(8))
                                        .min_size(Vec2::new(ui.available_width(), 36.0));
                                        if ui.add_enabled(item.enabled, btn).clicked() {
                                            if !item.children.is_empty() {
                                                dlg.menu_stack.push(i);
                                            } else {
                                                answer = Some(HostUiAnswer::Item(Some(item.id)));
                                            }
                                        }
                                    }
                                });
                            if back {
                                dlg.menu_stack.pop();
                            }
                        }
                    }
                });
        });
    answer
}
