//! Visual theme: dark "night sea" palette shared with the old launcher design,
//! plus a CJK fallback font loaded from the system.

use std::sync::Arc;

use egui::epaint::Shadow;
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Margin, Stroke, Visuals};

pub const BG: Color32 = Color32::from_rgb(9, 12, 22);
pub const PANEL: Color32 = Color32::from_rgb(16, 21, 37);
pub const PANEL_STRONG: Color32 = Color32::from_rgb(21, 27, 48);
pub const CARD: Color32 = Color32::from_rgb(23, 29, 52);
pub const BORDER: Color32 = Color32::from_rgb(38, 46, 78);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(60, 72, 116);
pub const TEXT: Color32 = Color32::from_rgb(238, 241, 255);
pub const MUTED: Color32 = Color32::from_rgb(165, 174, 203);
pub const DIM: Color32 = Color32::from_rgb(103, 112, 144);
pub const ACCENT: Color32 = Color32::from_rgb(34, 211, 238);
pub const ACCENT2: Color32 = Color32::from_rgb(129, 140, 248);
pub const ACCENT3: Color32 = Color32::from_rgb(192, 132, 252);
pub const SUCCESS: Color32 = Color32::from_rgb(52, 211, 153);
pub const DANGER: Color32 = Color32::from_rgb(248, 113, 113);
pub const WARN: Color32 = Color32::from_rgb(251, 191, 36);

pub fn accent_for(seed: i64) -> Color32 {
    const PALETTE: [Color32; 5] = [ACCENT, ACCENT2, ACCENT3, SUCCESS, WARN];
    PALETTE[(seed.unsigned_abs() as usize) % PALETTE.len()]
}

/// Load a system CJK font as the fallback so Chinese text renders correctly.
pub fn install_fonts(ctx: &egui::Context) {
    #[cfg(any(target_arch = "wasm32", target_os = "ios"))]
    {
        // Browser / iOS build: bundle the engine CJK fallback so Chinese UI
        // text never depends on platform font paths.
        let bytes = include_bytes!("../../../crates/krkr-core/resources/DroidSansFallback.ttf").to_vec();
        let mut fonts = FontDefinitions::default();
        let data = FontData {
            index: 0,
            ..FontData::from_owned(bytes)
        };
        fonts.font_data.insert("cjk".to_string(), Arc::new(data));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("cjk".to_string());
        }
        ctx.set_fonts(fonts);
        return;
    }
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    const CANDIDATES: &[(&str, u32)] = &[
        ("C:/Windows/Fonts/msyh.ttc", 0),
        ("C:/Windows/Fonts/msyh.ttf", 0),
        ("C:/Windows/Fonts/simhei.ttf", 0),
        ("C:/Windows/Fonts/simsun.ttc", 0),
        ("/system/fonts/NotoSansCJK-Regular.ttc", 0),
        ("/system/fonts/NotoSansSC-Regular.otf", 0),
        ("/system/fonts/DroidSansFallbackFull.ttf", 0),
        ("/system/fonts/DroidSansFallback.ttf", 0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
        ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
        ("/usr/share/fonts/truetype/arphic/uming.ttc", 0),
        ("/System/Library/Fonts/PingFang.ttc", 0),
        ("/System/Library/Fonts/STHeiti Light.ttc", 0),
    ];
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    for (path, index) in CANDIDATES {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let mut fonts = FontDefinitions::default();
        let data = FontData {
            index: *index,
            ..FontData::from_owned(bytes)
        };
        fonts.font_data.insert("cjk".to_string(), Arc::new(data));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("cjk".to_string());
        }
        ctx.set_fonts(fonts);
        return;
    }
}

pub fn apply(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL_STRONG;
    visuals.faint_bg_color = CARD;
    visuals.extreme_bg_color = Color32::from_rgb(10, 13, 24);
    visuals.override_text_color = Some(TEXT);
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(14);
    visuals.window_shadow = Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 0,
        color: Color32::from_black_alpha(140),
    };
    visuals.window_fill = PANEL_STRONG;
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(129, 140, 248, 90);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT2);

    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = PANEL;
    widgets.noninteractive.weak_bg_fill = PANEL;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    widgets.noninteractive.corner_radius = CornerRadius::same(10);
    widgets.inactive.bg_fill = CARD;
    widgets.inactive.weak_bg_fill = CARD;
    widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    widgets.inactive.corner_radius = CornerRadius::same(9);
    widgets.hovered.bg_fill = Color32::from_rgb(30, 38, 66);
    widgets.hovered.weak_bg_fill = Color32::from_rgb(30, 38, 66);
    widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    widgets.hovered.corner_radius = CornerRadius::same(9);
    widgets.active.bg_fill = Color32::from_rgb(44, 54, 96);
    widgets.active.weak_bg_fill = Color32::from_rgb(44, 54, 96);
    widgets.active.bg_stroke = Stroke::new(1.0, ACCENT2);
    widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    widgets.active.corner_radius = CornerRadius::same(9);
    widgets.open.bg_fill = CARD;
    widgets.open.weak_bg_fill = CARD;
    widgets.open.corner_radius = CornerRadius::same(9);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.window_margin = Margin::same(14);
        style.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::new(22.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::new(14.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::new(14.0, FontFamily::Proportional),
        );
    });
}

/// Primary (gradient-accent) button.
pub fn primary_button(text: impl Into<egui::WidgetText>) -> egui::Button<'static> {
    egui::Button::new(text.into().color(Color32::from_rgb(8, 12, 24)).strong())
        .fill(ACCENT2)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(9))
}

/// Subtle outline/ghost button.
pub fn ghost_button(text: impl Into<egui::WidgetText>) -> egui::Button<'static> {
    egui::Button::new(text.into())
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(9))
}

pub fn danger_button(text: impl Into<egui::WidgetText>) -> egui::Button<'static> {
    egui::Button::new(text.into().color(DANGER))
        .fill(Color32::from_rgba_unmultiplied(248, 113, 113, 18))
        .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(248, 113, 113, 110)))
        .corner_radius(CornerRadius::same(9))
}
