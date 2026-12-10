use crate::model::UiTheme;
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke};
use std::sync::Arc;

pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let cjk_candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ];
    for path in cjk_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("cjk".to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .push("cjk".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("cjk".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &egui::Context, theme: UiTheme) {
    let mut visuals = match theme {
        UiTheme::WinUiLight => egui::Visuals::light(),
        UiTheme::WinUiDark | UiTheme::TokyoNight => egui::Visuals::dark(),
    };

    let (panel_fill, widget_bg, widget_hover, accent, text_color) = match theme {
        UiTheme::WinUiDark => (
            Color32::from_rgb(31, 31, 31),
            Color32::from_rgb(45, 45, 45),
            Color32::from_rgb(60, 60, 60),
            Color32::from_rgb(0, 120, 212),
            Color32::from_rgb(243, 243, 243),
        ),
        UiTheme::WinUiLight => (
            Color32::from_rgb(245, 245, 245),
            Color32::from_rgb(255, 255, 255),
            Color32::from_rgb(232, 236, 242),
            Color32::from_rgb(0, 103, 192),
            Color32::from_rgb(24, 24, 24),
        ),
        UiTheme::TokyoNight => (
            Color32::from_rgb(26, 27, 38),
            Color32::from_rgb(36, 40, 59),
            Color32::from_rgb(52, 59, 88),
            Color32::from_rgb(122, 162, 247),
            Color32::from_rgb(192, 202, 245),
        ),
    };

    visuals.panel_fill = panel_fill;
    visuals.window_fill = panel_fill;
    visuals.extreme_bg_color = widget_bg;
    visuals.selection.bg_fill = accent;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.noninteractive.bg_fill = widget_bg;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, text_color);
    visuals.widgets.inactive.bg_fill = widget_bg;
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.bg_fill = widget_hover;
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.bg_fill = accent;
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    ctx.set_style(style);
}
