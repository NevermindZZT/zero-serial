use crate::model::UiTheme;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin,
    RichText, Stroke, TextStyle,
};
use std::sync::Arc;

pub const CONTROL_HEIGHT: f32 = 32.0;
pub const INPUT_MARGIN_X: i8 = 10;
pub const INPUT_MARGIN_Y: i8 = 6;

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub mica_bg: Color32,
    pub chrome_bg: Color32,
    pub card_bg: Color32,
    pub card_alt_bg: Color32,
    pub card_hover_bg: Color32,
    pub card_selected_bg: Color32,
    pub card_border: Color32,
    pub input_bg: Color32,
    pub control_bg: Color32,
    pub control_hover_bg: Color32,
    pub control_active_bg: Color32,
    pub control_border: Color32,
    pub control_hover_border: Color32,
    pub accent: Color32,
    pub accent_fill: Color32,
    pub accent_fill_hover: Color32,
    pub accent_text: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub badge_bg: Color32,
    pub hex_badge_bg: Color32,
    pub hex_badge_fg: Color32,
    pub divider: Color32,
    pub success: Color32,
    pub error: Color32,
    pub warning: Color32,
}

pub fn palette(theme: UiTheme) -> ThemePalette {
    match theme {
        UiTheme::WinUiDark => ThemePalette {
            is_dark: true,
            mica_bg: Color32::from_rgb(32, 32, 32),
            chrome_bg: Color32::from_rgb(38, 38, 38),
            card_bg: Color32::from_rgb(43, 43, 43),
            card_alt_bg: Color32::from_rgb(37, 37, 37),
            card_hover_bg: Color32::from_rgb(51, 51, 51),
            card_selected_bg: Color32::from_rgb(45, 55, 68),
            card_border: Color32::from_rgb(56, 56, 56),
            input_bg: Color32::from_rgb(34, 34, 34),
            control_bg: Color32::from_rgb(48, 48, 48),
            control_hover_bg: Color32::from_rgb(58, 58, 58),
            control_active_bg: Color32::from_rgb(40, 40, 40),
            control_border: Color32::from_rgb(68, 68, 68),
            control_hover_border: Color32::from_rgb(92, 92, 92),
            accent: Color32::from_rgb(96, 205, 255),
            accent_fill: Color32::from_rgb(0, 120, 212),
            accent_fill_hover: Color32::from_rgb(24, 134, 220),
            accent_text: Color32::WHITE,
            text_primary: Color32::from_rgb(243, 243, 243),
            text_secondary: Color32::from_rgb(176, 176, 176),
            text_muted: Color32::from_rgb(126, 126, 126),
            badge_bg: Color32::from_rgb(56, 56, 56),
            hex_badge_bg: Color32::from_rgb(68, 53, 36),
            hex_badge_fg: Color32::from_rgb(248, 198, 114),
            divider: Color32::from_rgb(52, 52, 52),
            success: Color32::from_rgb(108, 203, 95),
            error: Color32::from_rgb(255, 153, 164),
            warning: Color32::from_rgb(252, 225, 0),
        },
        UiTheme::WinUiLight => ThemePalette {
            is_dark: false,
            mica_bg: Color32::from_rgb(243, 243, 243),
            chrome_bg: Color32::from_rgb(236, 236, 236),
            card_bg: Color32::from_rgb(255, 255, 255),
            card_alt_bg: Color32::from_rgb(249, 249, 249),
            card_hover_bg: Color32::from_rgb(246, 248, 252),
            card_selected_bg: Color32::from_rgb(232, 242, 252),
            card_border: Color32::from_rgb(224, 224, 224),
            input_bg: Color32::from_rgb(255, 255, 255),
            control_bg: Color32::from_rgb(251, 251, 251),
            control_hover_bg: Color32::from_rgb(243, 245, 249),
            control_active_bg: Color32::from_rgb(235, 239, 245),
            control_border: Color32::from_rgb(209, 209, 209),
            control_hover_border: Color32::from_rgb(165, 165, 165),
            accent: Color32::from_rgb(0, 95, 184),
            accent_fill: Color32::from_rgb(0, 95, 184),
            accent_fill_hover: Color32::from_rgb(20, 110, 196),
            accent_text: Color32::WHITE,
            text_primary: Color32::from_rgb(24, 24, 24),
            text_secondary: Color32::from_rgb(95, 95, 95),
            text_muted: Color32::from_rgb(125, 125, 125),
            badge_bg: Color32::from_rgb(236, 238, 242),
            hex_badge_bg: Color32::from_rgb(255, 242, 222),
            hex_badge_fg: Color32::from_rgb(157, 93, 0),
            divider: Color32::from_rgb(226, 226, 226),
            success: Color32::from_rgb(15, 123, 15),
            error: Color32::from_rgb(196, 43, 28),
            warning: Color32::from_rgb(157, 93, 0),
        },
        UiTheme::TokyoNight => ThemePalette {
            is_dark: true,
            mica_bg: Color32::from_rgb(26, 27, 38),
            chrome_bg: Color32::from_rgb(31, 33, 46),
            card_bg: Color32::from_rgb(36, 40, 59),
            card_alt_bg: Color32::from_rgb(32, 35, 52),
            card_hover_bg: Color32::from_rgb(44, 50, 74),
            card_selected_bg: Color32::from_rgb(46, 56, 86),
            card_border: Color32::from_rgb(52, 59, 88),
            input_bg: Color32::from_rgb(29, 32, 48),
            control_bg: Color32::from_rgb(41, 46, 66),
            control_hover_bg: Color32::from_rgb(52, 59, 88),
            control_active_bg: Color32::from_rgb(35, 39, 56),
            control_border: Color32::from_rgb(65, 72, 104),
            control_hover_border: Color32::from_rgb(100, 114, 164),
            accent: Color32::from_rgb(122, 162, 247),
            accent_fill: Color32::from_rgb(61, 89, 161),
            accent_fill_hover: Color32::from_rgb(76, 108, 192),
            accent_text: Color32::WHITE,
            text_primary: Color32::from_rgb(192, 202, 245),
            text_secondary: Color32::from_rgb(154, 165, 206),
            text_muted: Color32::from_rgb(107, 115, 148),
            badge_bg: Color32::from_rgb(48, 55, 82),
            hex_badge_bg: Color32::from_rgb(62, 51, 39),
            hex_badge_fg: Color32::from_rgb(224, 175, 104),
            divider: Color32::from_rgb(46, 52, 77),
            success: Color32::from_rgb(158, 206, 106),
            error: Color32::from_rgb(247, 118, 142),
            warning: Color32::from_rgb(224, 175, 104),
        },
    }
}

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
    let p = palette(theme);
    let mut visuals = if p.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.panel_fill = p.mica_bg;
    visuals.window_fill = p.card_bg;
    visuals.faint_bg_color = p.card_alt_bg;
    visuals.extreme_bg_color = p.input_bg;
    visuals.window_stroke = Stroke::new(1.0_f32, p.card_border);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.override_text_color = Some(p.text_primary);

    visuals.selection.bg_fill = p.card_selected_bg;
    visuals.selection.stroke = Stroke::new(1.5_f32, p.accent);

    visuals.widgets.noninteractive.bg_fill = p.card_bg;
    visuals.widgets.noninteractive.weak_bg_fill = p.card_bg;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.divider);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(5);

    visuals.widgets.inactive.bg_fill = p.control_bg;
    visuals.widgets.inactive.weak_bg_fill = p.control_bg;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.control_border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(5);

    visuals.widgets.hovered.bg_fill = p.control_hover_bg;
    visuals.widgets.hovered.weak_bg_fill = p.control_hover_bg;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.control_hover_border);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(5);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = p.control_active_bg;
    visuals.widgets.active.weak_bg_fill = p.control_active_bg;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(5);

    visuals.widgets.open.bg_fill = p.control_hover_bg;
    visuals.widgets.open.weak_bg_fill = p.control_hover_bg;
    visuals.widgets.open.bg_stroke = Stroke::new(1.5_f32, p.accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.open.corner_radius = CornerRadius::same(5);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(12.0, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(14.5, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(14.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(21.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(13.5, FontFamily::Monospace),
    );

    style.spacing.interact_size = egui::vec2(44.0, CONTROL_HEIGHT);
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.button_padding = egui::vec2(14.0, 6.5);
    style.spacing.icon_width = 16.0;
    style.spacing.icon_width_inner = 9.0;
    style.spacing.icon_spacing = 6.0;
    style.spacing.text_edit_width = 240.0;
    style.spacing.combo_width = 170.0;
    style.spacing.scroll.floating = false;
    style.spacing.scroll.bar_width = 7.0;
    style.spacing.scroll.bar_inner_margin = 6.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.scroll.handle_min_length = 32.0;
    ctx.set_style(style);
}

pub fn singleline_input<'t>(
    text: &'t mut dyn egui::TextBuffer,
    total_width: f32,
) -> egui::TextEdit<'t> {
    let inner_w = (total_width - f32::from(INPUT_MARGIN_X) * 2.0).max(40.0);
    egui::TextEdit::singleline(text)
        .desired_width(inner_w)
        .min_size(egui::vec2(0.0, CONTROL_HEIGHT))
        .margin(Margin::symmetric(INPUT_MARGIN_X, INPUT_MARGIN_Y))
        .vertical_align(Align::Center)
}

pub fn multiline_input<'t>(
    text: &'t mut dyn egui::TextBuffer,
    total_width: f32,
    rows: usize,
) -> egui::TextEdit<'t> {
    let inner_w = (total_width - f32::from(INPUT_MARGIN_X) * 2.0).max(80.0);
    egui::TextEdit::multiline(text)
        .desired_rows(rows)
        .desired_width(inner_w)
        .margin(Margin::symmetric(INPUT_MARGIN_X, 8))
}

pub fn chrome_header_frame(p: &ThemePalette) -> egui::Frame {
    egui::Frame::NONE
        .fill(p.chrome_bg)
        .stroke(Stroke::new(1.0_f32, p.divider))
        .inner_margin(Margin::symmetric(18, 12))
}

pub fn chrome_footer_frame(p: &ThemePalette) -> egui::Frame {
    egui::Frame::NONE
        .fill(p.chrome_bg)
        .stroke(Stroke::new(1.0_f32, p.divider))
        .inner_margin(Margin::symmetric(18, 12))
}

pub fn card_frame(p: &ThemePalette) -> egui::Frame {
    egui::Frame::NONE
        .fill(p.card_bg)
        .stroke(Stroke::new(1.0_f32, p.card_border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(16, 14))
}

pub fn winui_card<R>(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add_contents(ui)
    })
}

pub fn accent_button(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    enabled: bool,
    label: &str,
) -> egui::Response {
    let btn = egui::Button::new(RichText::new(label).color(p.accent_text).strong())
        .fill(p.accent_fill)
        .stroke(Stroke::new(1.0_f32, p.accent_fill_hover))
        .corner_radius(CornerRadius::same(5))
        .min_size(egui::vec2(0.0, CONTROL_HEIGHT));
    ui.add_enabled(enabled, btn)
}

pub fn pill_badge(ui: &mut egui::Ui, bg: Color32, fg: Color32, text: &str) {
    egui::Frame::NONE
        .fill(bg)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(fg));
        });
}

pub fn winui_nav_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    selected: bool,
    label: &str,
) -> egui::Response {
    let text_col = if selected {
        p.text_primary
    } else {
        p.text_secondary
    };
    let text = if selected {
        RichText::new(label).color(text_col).strong()
    } else {
        RichText::new(label).color(text_col)
    };
    let bg = if selected {
        p.card_bg
    } else {
        Color32::TRANSPARENT
    };
    let border = if selected {
        Stroke::new(1.0_f32, p.card_border)
    } else {
        Stroke::NONE
    };
    let resp = ui.add(
        egui::Button::new(text)
            .fill(bg)
            .stroke(border)
            .corner_radius(CornerRadius::same(5))
            .min_size(egui::vec2(0.0, CONTROL_HEIGHT + 2.0)),
    );
    if selected {
        let r = resp.rect;
        let line_y = r.bottom() - 2.0;
        let pad = (r.width() * 0.2).min(12.0);
        ui.painter().line_segment(
            [
                egui::pos2(r.left() + pad, line_y),
                egui::pos2(r.right() - pad, line_y),
            ],
            Stroke::new(2.5_f32, p.accent),
        );
    }
    resp
}
