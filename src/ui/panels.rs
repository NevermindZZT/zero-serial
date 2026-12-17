use crate::config::Config;
use crate::highlight::{default_highlight_presets, parse_color_rgb, validate_rule};
use crate::instance::InstanceInfo;
use crate::ipc::{encode_quick_command_frames, escape_newline, unescape_text};
use crate::model::{
    FlowControlConfig, HighlightPreset, HighlightRule, LogFormat, ParityConfig, PortInfo,
    QuickCommand, RuntimeInfo, SerialProfile, SessionStatus, UiLanguage, UiTheme,
};
use crate::ui::i18n;
use crate::ui::ipc_bridge::{IpcBridge, PopupPanel, SnapshotData};
use crate::ui::theme::{self, ThemePalette};
use crate::wt;
use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};
use std::path::PathBuf;

pub const APP_VERSION_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));

pub const BAUDRATE_PRESETS: &[u32] = &[
    1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600, 1000000, 1500000,
    2000000,
];

pub const NEWLINE_ITEMS: &[(&str, &str)] = &[
    ("\\r\\n", "CRLF (\\r\\n)"),
    ("\\n", "LF (\\n)"),
    ("\\r", "CR (\\r)"),
    ("", "None"),
];

pub const LINE_DELAY_PRESETS: &[u64] = &[0, 20, 50, 100, 200, 300, 500, 1000];

pub const HIGHLIGHT_COLOR_SWATCHES: &[&str] = &[
    "#FF5C5C", "#FFC83D", "#FF9840", "#6CCB5F", "#56B6C2", "#61AFEF", "#C678DD", "#F3F3F3",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Profiles,
    QuickCmds,
    Highlights,
    McpService,
    LogsAndTerminal,
}

pub struct ConnectState {
    pub selected_profile: String,
    pub port: String,
    pub baudrate: String,
    pub bytesize: u8,
    pub parity: ParityConfig,
    pub stopbits: f32,
    pub flowcontrol: FlowControlConfig,
    pub newline_escaped: String,
    pub highlight_preset: Option<String>,
    pub status_msg: String,
    pub status_is_error: bool,
}

impl Default for ConnectState {
    fn default() -> Self {
        Self {
            selected_profile: String::new(),
            port: String::new(),
            baudrate: "115200".to_string(),
            bytesize: 8,
            parity: ParityConfig::None,
            stopbits: 1.0,
            flowcontrol: FlowControlConfig::None,
            newline_escaped: "\\r\\n".to_string(),
            highlight_preset: None,
            status_msg: String::new(),
            status_is_error: false,
        }
    }
}

pub struct QuickCmdsState {
    pub search: String,
    pub group_filter: Option<String>,
    pub selected_idx: usize,
    pub need_focus_search: bool,
    pub preview_float_height: f32,
    pub status_msg: String,
    pub status_is_error: bool,
}

impl Default for QuickCmdsState {
    fn default() -> Self {
        Self {
            search: String::new(),
            group_filter: None,
            selected_idx: 0,
            need_focus_search: true,
            preview_float_height: 120.0,
            status_msg: String::new(),
            status_is_error: false,
        }
    }
}

pub struct SettingsState {
    pub tab: SettingsTab,
    pub draft: Config,
    pub selected_profile_idx: usize,
    pub prof_baud_text: String,
    pub prof_newline_escaped: String,
    pub selected_cmd_idx: usize,
    pub cmd_newline_escaped: String,
    pub cmd_line_delay_text: String,
    pub selected_hl_preset_idx: usize,
    pub rx_cap_text: String,
    pub tx_queue_text: String,
    pub max_read_text: String,
    pub log_dir_text: String,
    pub show_token: bool,
    pub wt_settings_path: Option<PathBuf>,
    pub wt_path_checked: bool,
    pub feedback: String,
    pub feedback_is_error: bool,
}

impl SettingsState {
    pub fn from_config(cfg: &Config) -> Self {
        let mut s = Self {
            tab: SettingsTab::Profiles,
            draft: cfg.clone(),
            selected_profile_idx: 0,
            prof_baud_text: "115200".to_string(),
            prof_newline_escaped: "\\r\\n".to_string(),
            selected_cmd_idx: 0,
            cmd_newline_escaped: "\\r\\n".to_string(),
            cmd_line_delay_text: "0".to_string(),
            selected_hl_preset_idx: 0,
            rx_cap_text: cfg.service.rx_capacity.to_string(),
            tx_queue_text: cfg.service.tx_queue.to_string(),
            max_read_text: cfg.service.max_read_bytes.to_string(),
            log_dir_text: cfg
                .service
                .log_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            show_token: false,
            wt_settings_path: None,
            wt_path_checked: false,
            feedback: String::new(),
            feedback_is_error: false,
        };
        s.sync_profile_fields();
        s.sync_cmd_fields();
        s
    }

    pub fn ensure_wt_path(&mut self) {
        if !self.wt_path_checked {
            self.wt_settings_path = wt::find_wt_settings_path();
            self.wt_path_checked = true;
        }
    }

    pub fn sync_profile_fields(&mut self) {
        if let Some(p) = self.draft.profiles.get(self.selected_profile_idx) {
            self.prof_baud_text = p.baudrate.to_string();
            self.prof_newline_escaped = escape_newline(&p.newline);
        }
    }

    pub fn sync_cmd_fields(&mut self) {
        if let Some(c) = self.draft.quick_commands.get(self.selected_cmd_idx) {
            self.cmd_newline_escaped = escape_newline(&c.newline);
            self.cmd_line_delay_text = c.line_delay_ms.to_string();
        }
    }
}

pub struct PopupPanelsState {
    pub config: Config,
    pub ports: Vec<PortInfo>,
    pub status: Option<SessionStatus>,
    pub runtime: Option<RuntimeInfo>,
    pub log_path: Option<String>,
    pub instances: Vec<InstanceInfo>,
    pub connect: ConnectState,
    pub quick: QuickCmdsState,
    pub settings: SettingsState,
}

impl PopupPanelsState {
    pub fn from_snapshot(snap: SnapshotData) -> Self {
        let mut connect = ConnectState::default();
        if let Some(first) = snap.ports.first() {
            connect.port = first.port.clone();
        }
        connect.baudrate = snap.config.serial.baudrate.to_string();
        connect.bytesize = snap.config.serial.bytesize;
        connect.parity = snap.config.serial.parity;
        connect.stopbits = snap.config.serial.stopbits;
        connect.flowcontrol = snap.config.serial.flowcontrol;
        connect.newline_escaped = escape_newline(&snap.config.serial.newline);
        let t = i18n::tr(snap.config.ui.language);
        if let Some(st) = &snap.status {
            if st.state == "connected" {
                connect.status_msg = format!(
                    "{}{} @ {}",
                    t.connected_prefix,
                    st.port.as_deref().unwrap_or("?"),
                    st.baudrate.unwrap_or(0)
                );
                if let Some(p) = &st.port {
                    connect.port = p.clone();
                }
            } else {
                connect.status_msg = st.state.clone();
            }
        } else {
            connect.status_msg = t.disconnected.to_string();
        }
        let settings = SettingsState::from_config(&snap.config);
        Self {
            config: snap.config,
            ports: snap.ports,
            status: snap.status,
            runtime: snap.runtime,
            log_path: snap.log_path,
            instances: snap.instances,
            connect,
            quick: QuickCmdsState::default(),
            settings,
        }
    }

    pub fn apply_ports(&mut self, ports: Vec<PortInfo>) {
        self.ports = ports;
        if self.connect.port.is_empty() {
            if let Some(first) = self.ports.first() {
                self.connect.port = first.port.clone();
            }
        }
    }

    pub fn apply_instances(&mut self, instances: Vec<InstanceInfo>) {
        self.instances = instances;
    }

    pub fn apply_snapshot(&mut self, snap: SnapshotData, panel: PopupPanel) {
        self.config = snap.config;
        if !snap.ports.is_empty() {
            self.ports = snap.ports;
        }
        self.status = snap.status;
        self.runtime = snap.runtime;
        self.log_path = snap.log_path;
        if !snap.instances.is_empty() {
            self.instances = snap.instances;
        }

        if self.connect.port.is_empty() {
            if let Some(first) = self.ports.first() {
                self.connect.port = first.port.clone();
            }
        }
        let t = i18n::tr(self.config.ui.language);
        if let Some(st) = &self.status {
            if st.state == "connected" {
                self.connect.status_msg = format!(
                    "{}{} @ {}",
                    t.connected_prefix,
                    st.port.as_deref().unwrap_or("?"),
                    st.baudrate.unwrap_or(0)
                );
                self.connect.status_is_error = false;
            } else {
                self.connect.status_msg = st.state.clone();
                self.connect.status_is_error = false;
            }
        } else {
            self.connect.status_msg = t.disconnected.to_string();
            self.connect.status_is_error = false;
        }

        if panel == PopupPanel::QuickCmds {
            self.quick.need_focus_search = true;
            self.quick.status_msg.clear();
        } else if panel == PopupPanel::Settings {
            let prev_tab = self.settings.tab;
            let prev_p = self.settings.selected_profile_idx;
            let prev_c = self.settings.selected_cmd_idx;
            let prev_h = self.settings.selected_hl_preset_idx;
            self.settings = SettingsState::from_config(&self.config);
            self.settings.tab = prev_tab;
            if !self.settings.draft.profiles.is_empty() {
                self.settings.selected_profile_idx =
                    prev_p.min(self.settings.draft.profiles.len() - 1);
                self.settings.sync_profile_fields();
            }
            if !self.settings.draft.quick_commands.is_empty() {
                self.settings.selected_cmd_idx =
                    prev_c.min(self.settings.draft.quick_commands.len() - 1);
                self.settings.sync_cmd_fields();
            }
            if !self.settings.draft.highlight_presets.is_empty() {
                self.settings.selected_hl_preset_idx =
                    prev_h.min(self.settings.draft.highlight_presets.len() - 1);
            }
        }
    }
}

pub enum PanelAction {
    None,
    Close,
    SwitchPanel(PopupPanel),
}

fn toggle_language(
    ctx: &egui::Context,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
    panel: PopupPanel,
) {
    let next = state.config.ui.language.toggle();
    state.config.ui.language = next;
    state.settings.draft.ui.language = next;
    if let Ok(saved) = bridge.save_config(&state.config) {
        state.config = saved;
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Title(panel.title(next).to_string()));
}

fn toggle_quick_cmds_compact(state: &mut PopupPanelsState, bridge: &IpcBridge) {
    let next = !state.config.ui.quick_cmds_compact;
    state.config.ui.quick_cmds_compact = next;
    state.settings.draft.ui.quick_cmds_compact = next;
    if let Ok(saved) = bridge.save_config(&state.config) {
        state.config = saved;
    }
}

fn winui_toggle_button(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    active: bool,
    label: &str,
) -> egui::Response {
    let text = if active {
        RichText::new(label).color(p.accent).strong()
    } else {
        RichText::new(label).color(p.text_primary)
    };
    let fill = if active {
        p.card_selected_bg
    } else {
        p.control_bg
    };
    let border = if active {
        Stroke::new(1.0_f32, p.accent)
    } else {
        Stroke::new(1.0_f32, p.control_border)
    };
    ui.add(
        egui::Button::new(text)
            .fill(fill)
            .stroke(border)
            .corner_radius(CornerRadius::same(5))
            .min_size(egui::vec2(0.0, theme::CONTROL_HEIGHT)),
    )
}

fn render_quick_cmd_badges(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    lang: UiLanguage,
    cmd: &QuickCommand,
) {
    if !cmd.group.trim().is_empty() {
        theme::pill_badge(ui, p.badge_bg, p.text_secondary, cmd.group.trim());
    }
    if cmd.hex_mode {
        theme::pill_badge(ui, p.hex_badge_bg, p.hex_badge_fg, "HEX");
    } else {
        theme::pill_badge(ui, p.badge_bg, p.text_secondary, "TXT");
    }
    if cmd.line_delay_ms > 0 {
        let delay_tag = match lang {
            UiLanguage::ZhCn => format!("{}ms/行", cmd.line_delay_ms),
            UiLanguage::En => format!("{}ms/line", cmd.line_delay_ms),
        };
        theme::pill_badge(ui, p.card_selected_bg, p.accent, &delay_tag);
    }
}

fn format_compact_preview_payload(raw: &str, t: &i18n::Text) -> String {
    const MAX_LINES: usize = 12;
    const MAX_CHARS: usize = 800;

    let trimmed = raw.trim_end();
    if trimmed.is_empty() {
        return t.empty_payload.to_string();
    }

    let mut out = String::new();
    let mut char_count = 0usize;
    let mut truncated = false;
    for (idx, line) in trimmed.lines().enumerate() {
        if idx >= MAX_LINES {
            truncated = true;
            break;
        }
        if idx > 0 {
            out.push('\n');
            char_count += 1;
        }
        for ch in line.chars() {
            if char_count >= MAX_CHARS {
                truncated = true;
                break;
            }
            out.push(ch);
            char_count += 1;
        }
        if truncated {
            break;
        }
    }
    if truncated {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(t.preview_truncated_suffix);
    }
    out
}

fn render_quick_cmd_preview_float(
    ctx: &egui::Context,
    state: &mut PopupPanelsState,
    p: &ThemePalette,
    t: &i18n::Text,
    cmd: &QuickCommand,
    central_rect: egui::Rect,
    focused_rect: Option<egui::Rect>,
) {
    let float_w = (central_rect.width() * 0.56).clamp(280.0, 420.0);
    let float_x = (central_rect.right() - float_w - 22.0).max(central_rect.left() + 8.0);
    let min_y = central_rect.top() + 4.0;
    let max_y = (central_rect.bottom() - state.quick.preview_float_height - 4.0).max(min_y);
    let target_y = focused_rect.map(|r| r.top()).unwrap_or(min_y);
    let float_y = target_y.clamp(min_y, max_y);

    let frame = egui::Frame::NONE
        .fill(p.chrome_bg)
        .stroke(Stroke::new(
            1.0_f32,
            if p.is_dark {
                p.control_hover_border
            } else {
                p.card_border
            },
        ))
        .corner_radius(CornerRadius::same(8))
        .shadow(egui::Shadow {
            offset: [0, 6],
            blur: 16,
            spread: 0,
            color: egui::Color32::from_black_alpha(if p.is_dark { 120 } else { 38 }),
        })
        .inner_margin(Margin::symmetric(14, 10));

    let area_resp = egui::Area::new(egui::Id::new("quick_cmd_preview_float"))
        .order(egui::Order::Foreground)
        .interactable(false)
        .fixed_pos(egui::pos2(float_x, float_y))
        .show(ctx, |ui| {
            frame.show(ui, |ui| {
                let inner_w = (float_w - 28.0).max(200.0);
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    let title = if cmd.name.trim().is_empty() {
                        t.empty_payload
                    } else {
                        cmd.name.as_str()
                    };
                    ui.label(RichText::new(title).strong().color(p.text_primary));
                    render_quick_cmd_badges(ui, p, state.config.ui.language, cmd);
                });
                if !cmd.note.trim().is_empty() {
                    ui.add_space(3.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(cmd.note.trim()).small().color(p.text_muted),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(6.0);
                let payload = format_compact_preview_payload(&cmd.data, t);
                let payload_color = if cmd.data.trim_end().is_empty() {
                    p.text_muted
                } else {
                    p.text_primary
                };
                egui::Frame::NONE
                    .fill(p.input_bg)
                    .stroke(Stroke::new(1.0_f32, p.divider))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        let box_w = (inner_w - 20.0).max(160.0);
                        ui.set_min_width(box_w);
                        ui.set_max_width(box_w);
                        ui.add(
                            egui::Label::new(
                                RichText::new(payload)
                                    .monospace()
                                    .small()
                                    .color(payload_color),
                            )
                            .wrap(),
                        );
                    });
            });
        });
    state.quick.preview_float_height = area_resp.response.rect.height();
}

fn winui_interactive_row(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    id_salt: (&str, usize),
    selected: bool,
    pad_xy: (i8, i8),
    add_contents: impl FnOnce(&mut egui::Ui, f32),
) -> egui::Response {
    let full_w = ui.available_width().max(120.0);
    let inner_w = (full_w - f32::from(pad_xy.0) * 2.0).max(80.0);
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let accent_idx = ui.painter().add(egui::Shape::Noop);

    let inner = egui::Frame::NONE
        .inner_margin(Margin::symmetric(pad_xy.0, pad_xy.1))
        .show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            add_contents(ui, inner_w);
        });

    let mut rect = inner.response.rect;
    if rect.width() < full_w {
        rect.set_right(rect.left() + full_w);
    }

    let resp = ui.interact(rect, ui.make_persistent_id(id_salt), egui::Sense::click());
    let bg = if selected {
        p.card_selected_bg
    } else if resp.hovered() {
        p.card_hover_bg
    } else {
        p.card_bg
    };
    let border = if selected {
        Stroke::new(1.0_f32, p.accent)
    } else if resp.hovered() {
        Stroke::new(1.0_f32, p.control_hover_border)
    } else {
        Stroke::new(1.0_f32, p.card_border)
    };

    ui.painter().set(
        bg_idx,
        egui::Shape::rect_filled(rect, CornerRadius::same(6), bg),
    );
    ui.painter().add(egui::Shape::rect_stroke(
        rect,
        CornerRadius::same(6),
        border,
        egui::StrokeKind::Inside,
    ));

    if selected {
        let bar_h = (rect.height() - 14.0).clamp(12.0, 26.0);
        let bar_y = rect.center().y - bar_h * 0.5;
        let bar_rect =
            egui::Rect::from_min_size(egui::pos2(rect.left() + 3.0, bar_y), egui::vec2(3.0, bar_h));
        ui.painter().set(
            accent_idx,
            egui::Shape::rect_filled(bar_rect, CornerRadius::same(2), p.accent),
        );
    }

    resp
}

pub fn render_connect_panel(
    ctx: &egui::Context,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
) -> PanelAction {
    let mut action = PanelAction::None;
    let t = i18n::tr(state.config.ui.language);
    let p = theme::palette(state.config.ui.theme);
    let is_connected = state
        .status
        .as_ref()
        .is_some_and(|s| s.state == "connected");

    egui::TopBottomPanel::top("connect_header")
        .frame(theme::chrome_header_frame(&p))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(RichText::new(t.connect_heading).color(p.text_primary));
                theme::pill_badge(ui, p.badge_bg, p.text_secondary, APP_VERSION_TAG);
                ui.add_space(6.0);
                if is_connected {
                    let st_port = state
                        .status
                        .as_ref()
                        .and_then(|s| s.port.as_deref())
                        .unwrap_or("?");
                    let st_baud = state.status.as_ref().and_then(|s| s.baudrate).unwrap_or(0);
                    theme::pill_badge(
                        ui,
                        p.card_selected_bg,
                        p.success,
                        &format!("{st_port} @ {st_baud}"),
                    );
                } else {
                    theme::pill_badge(ui, p.badge_bg, p.text_secondary, t.disconnected);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.lang_toggle_btn).clicked() {
                        toggle_language(ctx, state, bridge, PopupPanel::Connect);
                    }
                });
            });
        });

    let enter_connect = ctx.input(|i| i.key_pressed(egui::Key::Enter)) && !is_connected;

    egui::TopBottomPanel::bottom("connect_footer")
        .frame(theme::chrome_footer_frame(&p))
        .show(ctx, |ui| {
            let status_color = if state.connect.status_is_error {
                p.error
            } else if is_connected {
                p.success
            } else {
                p.text_secondary
            };
            if !state.connect.status_msg.is_empty() {
                ui.label(
                    RichText::new(&state.connect.status_msg)
                        .small()
                        .color(status_color),
                );
                ui.add_space(6.0);
            }

            ui.horizontal(|ui| {
                if ui.button(t.save_as_profile).clicked() {
                    match build_connect_profile(&state.connect, state.config.ui.language) {
                        Ok(mut profile) => {
                            profile.name = if state.connect.selected_profile.is_empty() {
                                profile.port.clone()
                            } else {
                                state.connect.selected_profile.clone()
                            };
                            let mut cfg = state.config.clone();
                            if cfg.upsert_profile(profile.clone()).is_ok() {
                                if let Ok(saved) = bridge.save_config(&cfg) {
                                    state.config = saved;
                                    state.connect.selected_profile = profile.name.clone();
                                    state.connect.status_msg =
                                        format!("{}: {}", t.save_as_profile, profile.name);
                                    state.connect.status_is_error = false;
                                }
                            }
                        }
                        Err(err) => {
                            state.connect.status_msg = err;
                            state.connect.status_is_error = true;
                        }
                    }
                }
                if ui.button(t.settings_btn).clicked() {
                    action = PanelAction::SwitchPanel(PopupPanel::Settings);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.close_esc).clicked() {
                        action = PanelAction::Close;
                    }
                    let connect_clicked =
                        theme::accent_button(ui, &p, !is_connected, t.connect_btn).clicked()
                            || enter_connect;
                    if connect_clicked {
                        match build_connect_profile(&state.connect, state.config.ui.language) {
                            Ok(profile) => match bridge.connect(profile) {
                                Ok(st) => {
                                    state.status = Some(st);
                                    state.connect.status_msg = t.connected_prefix.to_string();
                                    state.connect.status_is_error = false;
                                    if state.config.ui.auto_hide_on_connect {
                                        action = PanelAction::Close;
                                    }
                                }
                                Err(err) => {
                                    state.connect.status_msg = err.to_string();
                                    state.connect.status_is_error = true;
                                }
                            },
                            Err(err) => {
                                state.connect.status_msg = err;
                                state.connect.status_is_error = true;
                            }
                        }
                    }
                    if ui
                        .add_enabled(is_connected, egui::Button::new(t.disconnect_btn))
                        .clicked()
                    {
                        if let Err(err) = bridge.disconnect() {
                            state.connect.status_msg = err.to_string();
                            state.connect.status_is_error = true;
                        } else {
                            state.status = None;
                            state.connect.status_msg = t.disconnected.to_string();
                            state.connect.status_is_error = false;
                        }
                    }
                });
            });
        });

    egui::CentralPanel::default()
        .frame(
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(16, 12)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    theme::winui_card(ui, &p, |ui| {
                        let avail = ui.available_width();
                        egui::Grid::new("connect_grid_target")
                            .num_columns(3)
                            .spacing([10.0, 10.0])
                            .show(ui, |ui| {
                                ui.label(t.profile);
                                let prof_label = if state.connect.selected_profile.is_empty() {
                                    t.manual_profile.to_string()
                                } else {
                                    state.connect.selected_profile.clone()
                                };
                                let mut chosen_profile: Option<String> = None;
                                egui::ComboBox::from_id_salt("conn_profile")
                                    .width((avail - 100.0).max(200.0))
                                    .selected_text(prof_label)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(
                                                state.connect.selected_profile.is_empty(),
                                                t.manual_profile,
                                            )
                                            .clicked()
                                        {
                                            chosen_profile = Some(String::new());
                                        }
                                        for prof in &state.config.profiles {
                                            let sel = state.connect.selected_profile == prof.name;
                                            if ui
                                                .selectable_label(
                                                    sel,
                                                    format!(
                                                        "{} ({} @ {})",
                                                        prof.name, prof.port, prof.baudrate
                                                    ),
                                                )
                                                .clicked()
                                            {
                                                chosen_profile = Some(prof.name.clone());
                                            }
                                        }
                                    });
                                if let Some(name) = chosen_profile {
                                    state.connect.selected_profile = name.clone();
                                    if name.is_empty() {
                                        state.connect.highlight_preset = None;
                                    } else if let Some(prof) = state.config.profile(&name) {
                                        state.connect.port = prof.port;
                                        state.connect.baudrate = prof.baudrate.to_string();
                                        state.connect.bytesize = prof.bytesize;
                                        state.connect.parity = prof.parity;
                                        state.connect.stopbits = prof.stopbits;
                                        state.connect.flowcontrol = prof.flowcontrol;
                                        state.connect.newline_escaped =
                                            escape_newline(&prof.newline);
                                        state.connect.highlight_preset = prof.highlight_preset;
                                    }
                                }
                                ui.label("");
                                ui.end_row();

                                ui.label(t.port);
                                let port_display = state
                                    .ports
                                    .iter()
                                    .find(|info| info.port == state.connect.port)
                                    .map(|info| {
                                        if info.description.is_empty() {
                                            info.port.clone()
                                        } else {
                                            format!("{} — {}", info.port, info.description)
                                        }
                                    })
                                    .unwrap_or_else(|| {
                                        if state.connect.port.is_empty() {
                                            t.select_port.to_string()
                                        } else {
                                            state.connect.port.clone()
                                        }
                                    });
                                egui::ComboBox::from_id_salt("conn_port")
                                    .width((avail - 180.0).max(170.0))
                                    .selected_text(port_display)
                                    .show_ui(ui, |ui| {
                                        for info in &state.ports {
                                            let label = if info.description.is_empty() {
                                                info.port.clone()
                                            } else {
                                                format!("{} — {}", info.port, info.description)
                                            };
                                            if ui
                                                .selectable_label(
                                                    state.connect.port == info.port,
                                                    label,
                                                )
                                                .clicked()
                                            {
                                                state.connect.port = info.port.clone();
                                            }
                                        }
                                    });
                                if ui.button(t.refresh).clicked() {
                                    if let Ok(insts) = bridge.list_instances() {
                                        state.instances = insts;
                                    }
                                    match bridge.list_ports() {
                                        Ok(ports) => {
                                            state.ports = ports;
                                            if state.connect.port.is_empty() {
                                                if let Some(first) = state.ports.first() {
                                                    state.connect.port = first.port.clone();
                                                }
                                            }
                                        }
                                        Err(err) => {
                                            state.connect.status_msg = err.to_string();
                                            state.connect.status_is_error = true;
                                        }
                                    }
                                }
                                ui.end_row();
                            });

                        let selected_port = state.connect.port.trim();
                        if !selected_port.is_empty() {
                            if let Some(holder) = state.instances.iter().find(|inst| {
                                !inst.is_self
                                    && inst
                                        .port
                                        .as_deref()
                                        .is_some_and(|p| p.eq_ignore_ascii_case(selected_port))
                            }) {
                                let holder_pid = holder.pid;
                                let holder_orphan = holder.orphan;
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    let holder_msg = match state.config.ui.language {
                                        UiLanguage::ZhCn => {
                                            if holder_orphan {
                                                format!("⚠ {selected_port} 正被残留孤儿进程 (PID {holder_pid}) 占用")
                                            } else {
                                                format!("⚠ {selected_port} 正被另一个 zero-serial 实例 (PID {holder_pid}) 占用")
                                            }
                                        }
                                        UiLanguage::En => {
                                            if holder_orphan {
                                                format!("⚠ {selected_port} is held by orphan PID {holder_pid}")
                                            } else {
                                                format!("⚠ {selected_port} is held by another zero-serial (PID {holder_pid})")
                                            }
                                        }
                                    };
                                    ui.label(RichText::new(holder_msg).small().color(p.warning));
                                    if ui.button(t.release_port_btn).clicked() {
                                        match bridge.release_port(selected_port, true) {
                                            Ok(rep) => {
                                                state.instances =
                                                    bridge.list_instances().unwrap_or_default();
                                                state.connect.status_msg =
                                                    match state.config.ui.language {
                                                        UiLanguage::ZhCn => format!(
                                                            "已释放 {}（断开 {} 个 / 终止 {} 个进程）",
                                                            rep.port,
                                                            rep.disconnected_pids.len(),
                                                            rep.terminated_pids.len()
                                                        ),
                                                        UiLanguage::En => format!(
                                                            "Released {} (disconnected {}, terminated {})",
                                                            rep.port,
                                                            rep.disconnected_pids.len(),
                                                            rep.terminated_pids.len()
                                                        ),
                                                    };
                                                state.connect.status_is_error = false;
                                            }
                                            Err(err) => {
                                                state.connect.status_msg = err.to_string();
                                                state.connect.status_is_error = true;
                                            }
                                        }
                                    }
                                });
                            }
                        }
                    });

                    ui.add_space(10.0);

                    theme::winui_card(ui, &p, |ui| {
                        egui::Grid::new("connect_grid_line")
                            .num_columns(4)
                            .spacing([10.0, 10.0])
                            .show(ui, |ui| {
                                ui.label(t.baudrate);
                                ui.add(theme::singleline_input(
                                    &mut state.connect.baudrate,
                                    130.0,
                                ));
                                egui::ComboBox::from_id_salt("conn_baud_preset")
                                    .width(115.0)
                                    .selected_text(t.presets)
                                    .show_ui(ui, |ui| {
                                        for &b in BAUDRATE_PRESETS {
                                            if ui
                                                .selectable_label(
                                                    state.connect.baudrate == b.to_string(),
                                                    b.to_string(),
                                                )
                                                .clicked()
                                            {
                                                state.connect.baudrate = b.to_string();
                                            }
                                        }
                                    });
                                ui.label("");
                                ui.end_row();

                                ui.label(t.data_bits);
                                egui::ComboBox::from_id_salt("conn_bits")
                                    .width(115.0)
                                    .selected_text(state.connect.bytesize.to_string())
                                    .show_ui(ui, |ui| {
                                        for b in [5u8, 6, 7, 8] {
                                            ui.selectable_value(
                                                &mut state.connect.bytesize,
                                                b,
                                                b.to_string(),
                                            );
                                        }
                                    });
                                ui.label(t.parity);
                                egui::ComboBox::from_id_salt("conn_parity")
                                    .width(130.0)
                                    .selected_text(state.connect.parity.as_str())
                                    .show_ui(ui, |ui| {
                                        for parity in [
                                            ParityConfig::None,
                                            ParityConfig::Even,
                                            ParityConfig::Odd,
                                        ] {
                                            ui.selectable_value(
                                                &mut state.connect.parity,
                                                parity,
                                                parity.as_str(),
                                            );
                                        }
                                    });
                                ui.end_row();

                                ui.label(t.stop_bits);
                                egui::ComboBox::from_id_salt("conn_stop")
                                    .width(115.0)
                                    .selected_text(format!("{:.1}", state.connect.stopbits))
                                    .show_ui(ui, |ui| {
                                        for s in [1.0f32, 2.0] {
                                            ui.selectable_value(
                                                &mut state.connect.stopbits,
                                                s,
                                                format!("{s:.1}"),
                                            );
                                        }
                                    });
                                ui.label(t.flow_control);
                                egui::ComboBox::from_id_salt("conn_flow")
                                    .width(130.0)
                                    .selected_text(state.connect.flowcontrol.as_str())
                                    .show_ui(ui, |ui| {
                                        for f in [
                                            FlowControlConfig::None,
                                            FlowControlConfig::Software,
                                            FlowControlConfig::Hardware,
                                        ] {
                                            ui.selectable_value(
                                                &mut state.connect.flowcontrol,
                                                f,
                                                f.as_str(),
                                            );
                                        }
                                    });
                                ui.end_row();

                                ui.label(t.newline);
                                egui::ComboBox::from_id_salt("conn_nl")
                                    .width(145.0)
                                    .selected_text(newline_label(
                                        &state.connect.newline_escaped,
                                        t.none,
                                    ))
                                    .show_ui(ui, |ui| {
                                        for &(val, label) in NEWLINE_ITEMS {
                                            let shown = if val.is_empty() { t.none } else { label };
                                            if ui
                                                .selectable_label(
                                                    state.connect.newline_escaped == val,
                                                    shown,
                                                )
                                                .clicked()
                                            {
                                                state.connect.newline_escaped = val.to_string();
                                            }
                                        }
                                    });
                                ui.label(t.highlight_preset_label);
                                let hl_label = state
                                    .connect
                                    .highlight_preset
                                    .as_deref()
                                    .unwrap_or(t.highlight_disabled);
                                egui::ComboBox::from_id_salt("conn_hl")
                                    .width(130.0)
                                    .selected_text(hl_label)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(
                                                state.connect.highlight_preset.is_none(),
                                                t.highlight_disabled,
                                            )
                                            .clicked()
                                        {
                                            state.connect.highlight_preset = None;
                                        }
                                        for preset in &state.config.highlight_presets {
                                            let active =
                                                state.connect.highlight_preset.as_deref()
                                                    == Some(preset.name.as_str());
                                            if ui.selectable_label(active, &preset.name).clicked() {
                                                state.connect.highlight_preset =
                                                    Some(preset.name.clone());
                                            }
                                        }
                                    });
                                ui.end_row();
                            });
                    });
                });
        });

    action
}

fn build_connect_profile(c: &ConnectState, lang: UiLanguage) -> Result<SerialProfile, String> {
    let port = c.port.trim();
    if port.is_empty() {
        return Err(match lang {
            UiLanguage::ZhCn => "请选择或输入串口".to_string(),
            UiLanguage::En => "Please select or enter a serial port".to_string(),
        });
    }
    let baudrate: u32 = c.baudrate.trim().parse().map_err(|_| match lang {
        UiLanguage::ZhCn => "波特率必须是正整数".to_string(),
        UiLanguage::En => "Baudrate must be a positive integer".to_string(),
    })?;
    if baudrate == 0 {
        return Err(match lang {
            UiLanguage::ZhCn => "波特率必须大于 0".to_string(),
            UiLanguage::En => "Baudrate must be > 0".to_string(),
        });
    }
    Ok(SerialProfile {
        name: if c.selected_profile.is_empty() {
            "manual".to_string()
        } else {
            c.selected_profile.clone()
        },
        port: port.to_string(),
        baudrate,
        bytesize: c.bytesize,
        parity: c.parity,
        stopbits: c.stopbits,
        flowcontrol: c.flowcontrol,
        encoding: "utf-8".to_string(),
        newline: unescape_text(&c.newline_escaped),
        note: String::new(),
        highlight_preset: c.highlight_preset.clone(),
    })
}

pub fn render_quick_cmds_panel(
    ctx: &egui::Context,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
) -> PanelAction {
    let mut action = PanelAction::None;
    let t = i18n::tr(state.config.ui.language);
    let p = theme::palette(state.config.ui.theme);

    let mut groups: Vec<String> = Vec::new();
    for c in &state.config.quick_commands {
        let g = if c.group.trim().is_empty() {
            t.group_general.to_string()
        } else {
            c.group.trim().to_string()
        };
        if !groups.contains(&g) {
            groups.push(g);
        }
    }

    let needle = state.quick.search.trim().to_ascii_lowercase();
    let filtered: Vec<QuickCommand> = state
        .config
        .quick_commands
        .iter()
        .filter(|c| {
            let g = if c.group.trim().is_empty() {
                t.group_general
            } else {
                c.group.trim()
            };
            let group_ok = state
                .quick
                .group_filter
                .as_deref()
                .is_none_or(|sel| sel == g);
            let text_ok = needle.is_empty()
                || c.name.to_ascii_lowercase().contains(&needle)
                || c.data.to_ascii_lowercase().contains(&needle)
                || c.note.to_ascii_lowercase().contains(&needle);
            group_ok && text_ok
        })
        .cloned()
        .collect();

    if !filtered.is_empty() {
        state.quick.selected_idx = state.quick.selected_idx.min(filtered.len() - 1);
    } else {
        state.quick.selected_idx = 0;
    }

    let mut arrow_nav = false;
    if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) && !filtered.is_empty() {
        state.quick.selected_idx = (state.quick.selected_idx + 1).min(filtered.len() - 1);
        arrow_nav = true;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) && !filtered.is_empty() {
        state.quick.selected_idx = state.quick.selected_idx.saturating_sub(1);
        arrow_nav = true;
    }

    let mut run_cmd_name: Option<String> = None;
    if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        if let Some(cmd) = filtered.get(state.quick.selected_idx) {
            run_cmd_name = Some(cmd.name.clone());
        }
    }

    egui::TopBottomPanel::top("quick_header")
        .frame(theme::chrome_header_frame(&p))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(RichText::new(t.quick_heading).color(p.text_primary));
                theme::pill_badge(ui, p.badge_bg, p.text_secondary, APP_VERSION_TAG);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.lang_toggle_btn).clicked() {
                        toggle_language(ctx, state, bridge, PopupPanel::QuickCmds);
                    }
                    if ui.button(t.manage_btn).clicked() {
                        action = PanelAction::SwitchPanel(PopupPanel::Settings);
                        state.settings.tab = SettingsTab::QuickCmds;
                    }
                    if winui_toggle_button(
                        ui,
                        &p,
                        state.config.ui.quick_cmds_compact,
                        t.compact_mode_btn,
                    )
                    .clicked()
                    {
                        toggle_quick_cmds_compact(state, bridge);
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(t.filter_label).color(p.text_secondary));
                let combo_w = 148.0;
                let gap = ui.spacing().item_spacing.x;
                let search_w = (ui.available_width() - combo_w - gap).max(180.0);
                let resp = ui.add(
                    theme::singleline_input(&mut state.quick.search, search_w)
                        .hint_text(t.filter_hint),
                );
                if state.quick.need_focus_search {
                    resp.request_focus();
                    state.quick.need_focus_search = false;
                }
                let selected_group_label = state
                    .quick
                    .group_filter
                    .as_deref()
                    .unwrap_or(t.group_all)
                    .to_string();
                egui::ComboBox::from_id_salt("quick_group_filter")
                    .width(combo_w)
                    .selected_text(selected_group_label)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(state.quick.group_filter.is_none(), t.group_all)
                            .clicked()
                        {
                            state.quick.group_filter = None;
                        }
                        for g in groups {
                            let active = state.quick.group_filter.as_deref() == Some(g.as_str());
                            if ui.selectable_label(active, &g).clicked() {
                                state.quick.group_filter = Some(g);
                            }
                        }
                    });
            });
        });

    egui::TopBottomPanel::bottom("quick_footer")
        .frame(theme::chrome_footer_frame(&p))
        .show(ctx, |ui| {
            if !state.quick.status_msg.is_empty() {
                let color = if state.quick.status_is_error {
                    p.error
                } else {
                    p.success
                };
                ui.label(RichText::new(&state.quick.status_msg).small().color(color));
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(t.quick_footer_hint)
                        .small()
                        .color(p.text_secondary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.close_esc).clicked() {
                        action = PanelAction::Close;
                    }
                    if theme::accent_button(ui, &p, !filtered.is_empty(), t.send_btn).clicked() {
                        if let Some(cmd) = filtered.get(state.quick.selected_idx) {
                            run_cmd_name = Some(cmd.name.clone());
                        }
                    }
                });
            });
        });

    let compact = state.config.ui.quick_cmds_compact;
    let mut central_rect = egui::Rect::NOTHING;
    let mut focused_rect: Option<egui::Rect> = None;

    egui::CentralPanel::default()
        .frame(
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(14, 10)),
        )
        .show(ctx, |ui| {
            central_rect = ui.max_rect();
            let float_w = (central_rect.width() * 0.56).clamp(280.0, 420.0);
            let compact_title_max_w = (central_rect.width() - float_w - 64.0).max(120.0);
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if filtered.is_empty() {
                        ui.add_space(28.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(t.empty_quick_cmds).color(p.text_secondary));
                        });
                        return;
                    }
                    ui.spacing_mut().item_spacing.y = if compact { 4.0 } else { 6.0 };
                    let row_pad = if compact { (12, 6) } else { (14, 9) };
                    for (idx, cmd) in filtered.iter().enumerate() {
                        let selected = idx == state.quick.selected_idx;
                        let resp = winui_interactive_row(
                            ui,
                            &p,
                            ("quick_cmd_row", idx),
                            selected,
                            row_pad,
                            |ui, inner_w| {
                                ui.set_width(inner_w);
                                if compact {
                                    let title = if cmd.name.trim().is_empty() {
                                        t.empty_payload
                                    } else {
                                        cmd.name.as_str()
                                    };
                                    let title_w = compact_title_max_w.min(inner_w);
                                    ui.allocate_ui(egui::vec2(title_w, 0.0), |ui| {
                                        ui.set_max_width(title_w);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(title).strong().color(p.text_primary),
                                            )
                                            .truncate(),
                                        );
                                    });
                                } else {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&cmd.name).strong().color(p.text_primary),
                                        );
                                        render_quick_cmd_badges(
                                            ui,
                                            &p,
                                            state.config.ui.language,
                                            cmd,
                                        );
                                        if !cmd.note.trim().is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(cmd.note.trim())
                                                        .small()
                                                        .color(p.text_muted),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    });
                                    ui.add_space(3.0);
                                    let payload_preview = cmd.data.trim_end();
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(payload_preview)
                                                .monospace()
                                                .small()
                                                .color(p.text_secondary),
                                        )
                                        .wrap(),
                                    );
                                }
                            },
                        );
                        if resp.clicked() {
                            state.quick.selected_idx = idx;
                        }
                        if resp.double_clicked() {
                            run_cmd_name = Some(cmd.name.clone());
                        }
                        if arrow_nav && selected {
                            resp.scroll_to_me(Some(egui::Align::Center));
                        }
                        if selected {
                            focused_rect = Some(resp.rect);
                        }
                    }
                });
        });

    if compact {
        if let Some(focused_cmd) = filtered.get(state.quick.selected_idx) {
            render_quick_cmd_preview_float(
                ctx,
                state,
                &p,
                t,
                focused_cmd,
                central_rect,
                focused_rect,
            );
        }
    }

    if let Some(name) = run_cmd_name {
        match bridge.run_quick_cmd(&name) {
            Ok(exec) => {
                if state.config.ui.auto_hide_on_quick_cmd {
                    state.quick.status_msg.clear();
                    state.quick.status_is_error = false;
                    action = PanelAction::Close;
                } else if exec.started_async {
                    state.quick.status_msg = match state.config.ui.language {
                        UiLanguage::ZhCn => format!(
                            "已发起分段发送「{}」（共 {} 行，间隔 {}ms）",
                            exec.name, exec.lines, exec.line_delay_ms
                        ),
                        UiLanguage::En => format!(
                            "Sending '{}' in background ({} lines, {}ms/line)",
                            exec.name, exec.lines, exec.line_delay_ms
                        ),
                    };
                    state.quick.status_is_error = false;
                } else {
                    state.quick.status_msg.clear();
                    state.quick.status_is_error = false;
                }
            }
            Err(err) => {
                state.quick.status_msg = err.to_string();
                state.quick.status_is_error = true;
            }
        }
    }

    action
}

pub fn render_settings_panel(
    ctx: &egui::Context,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
) -> PanelAction {
    let mut action = PanelAction::None;
    let t = i18n::tr(state.config.ui.language);
    let p = theme::palette(state.settings.draft.ui.theme);
    let save_hotkey = ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::S));

    egui::TopBottomPanel::top("settings_header")
        .frame(theme::chrome_header_frame(&p))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(RichText::new(t.settings_heading).color(p.text_primary));
                ui.add_space(10.0);
                for (tab, label) in [
                    (SettingsTab::Profiles, t.tab_profiles),
                    (SettingsTab::QuickCmds, t.tab_quick_cmds),
                    (SettingsTab::Highlights, t.tab_highlights),
                    (SettingsTab::McpService, t.tab_mcp),
                    (SettingsTab::LogsAndTerminal, t.tab_logs_wt),
                ] {
                    if theme::winui_nav_tab(ui, &p, state.settings.tab == tab, label).clicked() {
                        state.settings.tab = tab;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.lang_toggle_btn).clicked() {
                        toggle_language(ctx, state, bridge, PopupPanel::Settings);
                    }
                });
            });
        });

    egui::TopBottomPanel::bottom("settings_footer")
        .frame(theme::chrome_footer_frame(&p))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                theme::pill_badge(ui, p.badge_bg, p.text_secondary, APP_VERSION_TAG);
                if !state.settings.feedback.is_empty() {
                    let color = if state.settings.feedback_is_error {
                        p.error
                    } else {
                        p.success
                    };
                    ui.label(RichText::new(&state.settings.feedback).small().color(color));
                } else {
                    ui.label(
                        RichText::new(crate::config::config_path().display().to_string())
                            .small()
                            .color(p.text_muted),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::accent_button(ui, &p, true, t.save_btn).clicked() || save_hotkey {
                        if save_settings_draft(ctx, state, bridge).is_ok() {
                            state.settings.feedback =
                                i18n::tr(state.config.ui.language).saved_ok.to_string();
                            state.settings.feedback_is_error = false;
                        }
                    }
                    if ui.button(t.close_esc).clicked() {
                        action = PanelAction::Close;
                    }
                });
            });
        });

    egui::CentralPanel::default()
        .frame(
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(16, 12)),
        )
        .show(ctx, |ui| match state.settings.tab {
            SettingsTab::Profiles => render_settings_profiles(ctx, ui, state, bridge, &p),
            SettingsTab::QuickCmds => render_settings_quick_cmds(ui, state, &p),
            SettingsTab::Highlights => render_settings_highlights(ui, state, &p),
            SettingsTab::McpService => {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| render_settings_mcp(ctx, ui, state, bridge, &p));
            }
            SettingsTab::LogsAndTerminal => {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| render_settings_logs_wt(ctx, ui, state, bridge, &p));
            }
        });

    action
}

fn render_settings_profiles(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
    p: &ThemePalette,
) {
    let t = i18n::tr(state.config.ui.language);
    let mut trigger_wt_sync = false;
    {
        let s = &mut state.settings;
        ui.columns(2, |cols| {
            cols[0].horizontal(|ui| {
                if ui.button(t.new_btn).clicked() {
                    let name = format!("profile_{}", s.draft.profiles.len() + 1);
                    let default_port = state
                        .ports
                        .first()
                        .map(|pt| pt.port.clone())
                        .unwrap_or_else(|| "COM1".to_string());
                    s.draft
                        .profiles
                        .push(s.draft.serial.to_profile(&name, default_port));
                    s.selected_profile_idx = s.draft.profiles.len() - 1;
                    s.sync_profile_fields();
                }
                if ui
                    .add_enabled(
                        !s.draft.profiles.is_empty(),
                        egui::Button::new(t.delete_btn),
                    )
                    .clicked()
                {
                    let removed = s.draft.profiles.remove(s.selected_profile_idx);
                    if s.draft.serial.default_profile.as_deref() == Some(&removed.name) {
                        s.draft.serial.default_profile = None;
                    }
                    if !s.draft.profiles.is_empty() {
                        s.selected_profile_idx =
                            s.selected_profile_idx.min(s.draft.profiles.len() - 1);
                    } else {
                        s.selected_profile_idx = 0;
                    }
                    s.sync_profile_fields();
                }
                if ui
                    .add_enabled(
                        !s.draft.profiles.is_empty(),
                        egui::Button::new(t.set_default_btn),
                    )
                    .clicked()
                {
                    if let Some(prof) = s.draft.profiles.get(s.selected_profile_idx) {
                        s.draft.serial.default_profile = Some(prof.name.clone());
                    }
                }
            });
            cols[0].add_space(6.0);

            let list_h = (cols[0].available_height() - 92.0).max(140.0);
            let mut newly_selected: Option<usize> = None;
            egui::ScrollArea::vertical()
                .id_salt("settings_prof_list")
                .max_height(list_h)
                .auto_shrink([false, false])
                .show(&mut cols[0], |ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    for (idx, prof) in s.draft.profiles.iter().enumerate() {
                        let is_default =
                            s.draft.serial.default_profile.as_deref() == Some(&prof.name);
                        let resp = winui_interactive_row(
                            ui,
                            p,
                            ("settings_prof_row", idx),
                            idx == s.selected_profile_idx,
                            (12, 7),
                            |ui, _inner_w| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(&prof.name).strong().color(p.text_primary),
                                    );
                                    if is_default {
                                        theme::pill_badge(
                                            ui,
                                            p.card_selected_bg,
                                            p.accent,
                                            "★ Default",
                                        );
                                    }
                                    if let Some(hl) = prof.highlight_preset.as_deref() {
                                        theme::pill_badge(
                                            ui,
                                            p.badge_bg,
                                            p.text_secondary,
                                            &format!("HL: {hl}"),
                                        );
                                    }
                                });
                                ui.label(
                                    RichText::new(format!("{} @ {}", prof.port, prof.baudrate))
                                        .small()
                                        .color(p.text_secondary),
                                );
                            },
                        );
                        if resp.clicked() {
                            newly_selected = Some(idx);
                        }
                    }
                });
            if let Some(idx) = newly_selected {
                s.selected_profile_idx = idx;
                s.sync_profile_fields();
            }

            cols[0].add_space(10.0);
            cols[0].checkbox(&mut s.draft.serial.auto_connect, t.auto_connect_chk);
            cols[0].add_space(6.0);
            if cols[0].button(t.wt_install_btn).clicked() {
                trigger_wt_sync = true;
            }

            theme::winui_card(&mut cols[1], p, |ui| {
                let field_w = (ui.available_width() - 110.0).max(160.0);
                let pick_w = 88.0;
                let gap = ui.spacing().item_spacing.x;
                let split_input_w = (field_w - pick_w - gap).max(90.0);
                if let Some(prof) = s.draft.profiles.get_mut(s.selected_profile_idx) {
                    egui::Grid::new("prof_form_grid")
                        .num_columns(2)
                        .spacing([10.0, 10.0])
                        .show(ui, |ui| {
                            ui.label(t.name_label);
                            ui.add(theme::singleline_input(&mut prof.name, field_w));
                            ui.end_row();

                            ui.label(t.port);
                            ui.horizontal(|ui| {
                                ui.add(theme::singleline_input(&mut prof.port, split_input_w));
                                egui::ComboBox::from_id_salt("prof_port_pick")
                                    .width(pick_w)
                                    .selected_text(t.pick_port_btn)
                                    .show_ui(ui, |ui| {
                                        for info in &state.ports {
                                            if ui
                                                .selectable_label(
                                                    prof.port == info.port,
                                                    &info.port,
                                                )
                                                .clicked()
                                            {
                                                prof.port = info.port.clone();
                                            }
                                        }
                                    });
                            });
                            ui.end_row();

                            ui.label(t.baudrate);
                            ui.horizontal(|ui| {
                                ui.add(theme::singleline_input(
                                    &mut s.prof_baud_text,
                                    split_input_w,
                                ));
                                if let Ok(b) = s.prof_baud_text.trim().parse::<u32>() {
                                    if b > 0 {
                                        prof.baudrate = b;
                                    }
                                }
                                egui::ComboBox::from_id_salt("prof_baud_pick")
                                    .width(pick_w)
                                    .selected_text(t.presets)
                                    .show_ui(ui, |ui| {
                                        for &b in BAUDRATE_PRESETS {
                                            if ui
                                                .selectable_label(prof.baudrate == b, b.to_string())
                                                .clicked()
                                            {
                                                prof.baudrate = b;
                                                s.prof_baud_text = b.to_string();
                                            }
                                        }
                                    });
                            });
                            ui.end_row();

                            ui.label(t.data_bits);
                            egui::ComboBox::from_id_salt("prof_bits")
                                .width(field_w)
                                .selected_text(prof.bytesize.to_string())
                                .show_ui(ui, |ui| {
                                    for b in [5u8, 6, 7, 8] {
                                        ui.selectable_value(&mut prof.bytesize, b, b.to_string());
                                    }
                                });
                            ui.end_row();

                            ui.label(t.parity);
                            egui::ComboBox::from_id_salt("prof_parity")
                                .width(field_w)
                                .selected_text(prof.parity.as_str())
                                .show_ui(ui, |ui| {
                                    for opt in
                                        [ParityConfig::None, ParityConfig::Even, ParityConfig::Odd]
                                    {
                                        ui.selectable_value(&mut prof.parity, opt, opt.as_str());
                                    }
                                });
                            ui.end_row();

                            ui.label(t.stop_bits);
                            egui::ComboBox::from_id_salt("prof_stop")
                                .width(field_w)
                                .selected_text(format!("{:.1}", prof.stopbits))
                                .show_ui(ui, |ui| {
                                    for opt in [1.0f32, 2.0] {
                                        ui.selectable_value(
                                            &mut prof.stopbits,
                                            opt,
                                            format!("{opt:.1}"),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label(t.flow_control);
                            egui::ComboBox::from_id_salt("prof_flow")
                                .width(field_w)
                                .selected_text(prof.flowcontrol.as_str())
                                .show_ui(ui, |ui| {
                                    for opt in [
                                        FlowControlConfig::None,
                                        FlowControlConfig::Software,
                                        FlowControlConfig::Hardware,
                                    ] {
                                        ui.selectable_value(
                                            &mut prof.flowcontrol,
                                            opt,
                                            opt.as_str(),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label(t.newline);
                            egui::ComboBox::from_id_salt("prof_nl")
                                .width(field_w)
                                .selected_text(newline_label(&s.prof_newline_escaped, t.none))
                                .show_ui(ui, |ui| {
                                    for &(val, label) in NEWLINE_ITEMS {
                                        let shown = if val.is_empty() { t.none } else { label };
                                        if ui
                                            .selectable_label(s.prof_newline_escaped == val, shown)
                                            .clicked()
                                        {
                                            s.prof_newline_escaped = val.to_string();
                                            prof.newline = unescape_text(val);
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label(t.highlight_preset_label);
                            let hl_selected = prof
                                .highlight_preset
                                .as_deref()
                                .unwrap_or(t.highlight_disabled)
                                .to_string();
                            egui::ComboBox::from_id_salt("prof_hl_preset")
                                .width(field_w)
                                .selected_text(hl_selected)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(
                                            prof.highlight_preset.is_none(),
                                            t.highlight_disabled,
                                        )
                                        .clicked()
                                    {
                                        prof.highlight_preset = None;
                                    }
                                    for hp in &s.draft.highlight_presets {
                                        let active = prof.highlight_preset.as_deref()
                                            == Some(hp.name.as_str());
                                        if ui.selectable_label(active, &hp.name).clicked() {
                                            prof.highlight_preset = Some(hp.name.clone());
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label(t.note_label);
                            ui.add(theme::singleline_input(&mut prof.note, field_w));
                            ui.end_row();
                        });
                } else {
                    ui.label(RichText::new(t.empty_profiles_hint).color(p.text_secondary));
                }
            });
        });
    }
    if trigger_wt_sync {
        sync_presets_to_wt(ctx, state, bridge);
    }
}

fn render_settings_quick_cmds(ui: &mut egui::Ui, state: &mut PopupPanelsState, p: &ThemePalette) {
    let t = i18n::tr(state.config.ui.language);
    let s = &mut state.settings;
    ui.columns(2, |cols| {
        cols[0].horizontal(|ui| {
            if ui.button(t.new_btn).clicked() {
                let name = format!("cmd_{}", s.draft.quick_commands.len() + 1);
                s.draft.quick_commands.push(QuickCommand {
                    name,
                    ..Default::default()
                });
                s.selected_cmd_idx = s.draft.quick_commands.len() - 1;
                s.sync_cmd_fields();
            }
            if ui
                .add_enabled(
                    !s.draft.quick_commands.is_empty(),
                    egui::Button::new(t.delete_btn),
                )
                .clicked()
            {
                s.draft.quick_commands.remove(s.selected_cmd_idx);
                if !s.draft.quick_commands.is_empty() {
                    s.selected_cmd_idx = s.selected_cmd_idx.min(s.draft.quick_commands.len() - 1);
                } else {
                    s.selected_cmd_idx = 0;
                }
                s.sync_cmd_fields();
            }
            if ui
                .add_enabled(s.selected_cmd_idx > 0, egui::Button::new(t.up_btn))
                .clicked()
            {
                s.draft.move_quick_command(s.selected_cmd_idx, -1);
                s.selected_cmd_idx -= 1;
            }
            if ui
                .add_enabled(
                    s.selected_cmd_idx + 1 < s.draft.quick_commands.len(),
                    egui::Button::new(t.down_btn),
                )
                .clicked()
            {
                s.draft.move_quick_command(s.selected_cmd_idx, 1);
                s.selected_cmd_idx += 1;
            }
        });
        cols[0].add_space(6.0);

        let list_h = cols[0].available_height().max(180.0);
        let mut newly_selected: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("settings_cmd_list")
            .max_height(list_h)
            .auto_shrink([false, false])
            .show(&mut cols[0], |ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                for (idx, c) in s.draft.quick_commands.iter().enumerate() {
                    let resp = winui_interactive_row(
                        ui,
                        p,
                        ("settings_cmd_row", idx),
                        idx == s.selected_cmd_idx,
                        (12, 7),
                        |ui, _inner_w| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&c.name).strong().color(p.text_primary));
                                if !c.group.trim().is_empty() {
                                    theme::pill_badge(
                                        ui,
                                        p.badge_bg,
                                        p.text_secondary,
                                        c.group.trim(),
                                    );
                                }
                                if c.hex_mode {
                                    theme::pill_badge(ui, p.hex_badge_bg, p.hex_badge_fg, "HEX");
                                } else {
                                    theme::pill_badge(ui, p.badge_bg, p.text_secondary, "TXT");
                                }
                                if c.line_delay_ms > 0 {
                                    let delay_tag = match state.config.ui.language {
                                        UiLanguage::ZhCn => format!("{}ms/行", c.line_delay_ms),
                                        UiLanguage::En => format!("{}ms/line", c.line_delay_ms),
                                    };
                                    theme::pill_badge(ui, p.card_selected_bg, p.accent, &delay_tag);
                                }
                            });
                        },
                    );
                    if resp.clicked() {
                        newly_selected = Some(idx);
                    }
                }
            });
        if let Some(idx) = newly_selected {
            s.selected_cmd_idx = idx;
            s.sync_cmd_fields();
        }

        theme::winui_card(&mut cols[1], p, |ui| {
            let field_w = (ui.available_width() - 110.0).max(160.0);
            if let Some(c) = s.draft.quick_commands.get_mut(s.selected_cmd_idx) {
                egui::Grid::new("cmd_form_grid")
                    .num_columns(2)
                    .spacing([10.0, 10.0])
                    .show(ui, |ui| {
                        ui.label(t.name_label);
                        ui.add(theme::singleline_input(&mut c.name, field_w));
                        ui.end_row();

                        ui.label(t.group_label);
                        ui.add(theme::singleline_input(&mut c.group, field_w));
                        ui.end_row();

                        ui.label(t.payload_label);
                        ui.add(theme::multiline_input(&mut c.data, field_w, 4));
                        ui.end_row();

                        ui.label("");
                        ui.checkbox(&mut c.hex_mode, t.hex_mode_chk);
                        ui.end_row();

                        ui.label(t.newline);
                        egui::ComboBox::from_id_salt("cmd_nl")
                            .width(field_w)
                            .selected_text(newline_label(&s.cmd_newline_escaped, t.none))
                            .show_ui(ui, |ui| {
                                for &(val, label) in NEWLINE_ITEMS {
                                    let shown = if val.is_empty() { t.none } else { label };
                                    if ui
                                        .selectable_label(s.cmd_newline_escaped == val, shown)
                                        .clicked()
                                    {
                                        s.cmd_newline_escaped = val.to_string();
                                        c.newline = unescape_text(val);
                                    }
                                }
                            });
                        ui.end_row();

                        ui.label(t.line_delay_label);
                        let pick_w = 88.0;
                        let gap = ui.spacing().item_spacing.x;
                        let split_input_w = (field_w - pick_w - gap).max(90.0);
                        ui.horizontal(|ui| {
                            ui.add(theme::singleline_input(
                                &mut s.cmd_line_delay_text,
                                split_input_w,
                            ));
                            if let Ok(ms) = s.cmd_line_delay_text.trim().parse::<u64>() {
                                c.line_delay_ms = ms;
                            } else if s.cmd_line_delay_text.trim().is_empty() {
                                c.line_delay_ms = 0;
                            }
                            egui::ComboBox::from_id_salt("cmd_delay_pick")
                                .width(pick_w)
                                .selected_text(t.presets)
                                .show_ui(ui, |ui| {
                                    for &ms in LINE_DELAY_PRESETS {
                                        if ui
                                            .selectable_label(
                                                c.line_delay_ms == ms,
                                                format!("{ms} ms"),
                                            )
                                            .clicked()
                                        {
                                            c.line_delay_ms = ms;
                                            s.cmd_line_delay_text = ms.to_string();
                                        }
                                    }
                                });
                        });
                        ui.end_row();

                        ui.label(t.note_label);
                        ui.add(theme::singleline_input(&mut c.note, field_w));
                        ui.end_row();
                    });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(t.line_delay_hint)
                        .small()
                        .color(p.text_secondary),
                );
            } else {
                ui.label(RichText::new(t.empty_cmds_edit_hint).color(p.text_secondary));
            }
        });
    });
}

fn render_settings_highlights(ui: &mut egui::Ui, state: &mut PopupPanelsState, p: &ThemePalette) {
    let lang = state.config.ui.language;
    let t = i18n::tr(lang);
    let s = &mut state.settings;
    if !s.draft.highlight_presets.is_empty() {
        s.selected_hl_preset_idx = s
            .selected_hl_preset_idx
            .min(s.draft.highlight_presets.len() - 1);
    } else {
        s.selected_hl_preset_idx = 0;
    }

    ui.columns(2, |cols| {
        cols[0].horizontal(|ui| {
            if ui.button(t.new_btn).clicked() {
                let name = format!("preset_{}", s.draft.highlight_presets.len() + 1);
                s.draft.highlight_presets.push(HighlightPreset {
                    name,
                    rules: vec![HighlightRule::default()],
                });
                s.selected_hl_preset_idx = s.draft.highlight_presets.len() - 1;
            }
            if ui
                .add_enabled(
                    !s.draft.highlight_presets.is_empty(),
                    egui::Button::new(t.delete_btn),
                )
                .clicked()
            {
                let removed = s.draft.highlight_presets.remove(s.selected_hl_preset_idx);
                for prof in &mut s.draft.profiles {
                    if prof.highlight_preset.as_deref() == Some(&removed.name) {
                        prof.highlight_preset = None;
                    }
                }
                if !s.draft.highlight_presets.is_empty() {
                    s.selected_hl_preset_idx = s
                        .selected_hl_preset_idx
                        .min(s.draft.highlight_presets.len() - 1);
                } else {
                    s.selected_hl_preset_idx = 0;
                }
            }
            if ui.button(t.restore_default_btn).clicked() {
                for def in default_highlight_presets() {
                    if let Some(idx) = s
                        .draft
                        .highlight_presets
                        .iter()
                        .position(|hp| hp.name == def.name)
                    {
                        s.draft.highlight_presets[idx] = def;
                        s.selected_hl_preset_idx = idx;
                    } else {
                        s.draft.highlight_presets.push(def);
                        s.selected_hl_preset_idx = s.draft.highlight_presets.len() - 1;
                    }
                }
            }
        });
        cols[0].add_space(6.0);

        let list_h = (cols[0].available_height() - 78.0).max(150.0);
        let mut newly_selected: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("settings_hl_list")
            .max_height(list_h)
            .auto_shrink([false, false])
            .show(&mut cols[0], |ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                for (idx, preset) in s.draft.highlight_presets.iter().enumerate() {
                    let enabled_count = preset.rules.iter().filter(|r| r.enabled).count();
                    let resp = winui_interactive_row(
                        ui,
                        p,
                        ("settings_hl_row", idx),
                        idx == s.selected_hl_preset_idx,
                        (12, 7),
                        |ui, _inner_w| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&preset.name).strong().color(p.text_primary),
                                );
                                let count_label = match lang {
                                    UiLanguage::ZhCn => {
                                        format!("{enabled_count}/{} 规则", preset.rules.len())
                                    }
                                    UiLanguage::En => {
                                        format!("{enabled_count}/{} rules", preset.rules.len())
                                    }
                                };
                                theme::pill_badge(ui, p.badge_bg, p.text_secondary, &count_label);
                            });
                        },
                    );
                    if resp.clicked() {
                        newly_selected = Some(idx);
                    }
                }
            });
        if let Some(idx) = newly_selected {
            s.selected_hl_preset_idx = idx;
        }
        cols[0].add_space(8.0);
        cols[0].label(
            RichText::new(t.highlight_note)
                .small()
                .color(p.text_secondary),
        );

        let Some(preset) = s.draft.highlight_presets.get_mut(s.selected_hl_preset_idx) else {
            theme::winui_card(&mut cols[1], p, |ui| {
                ui.label(RichText::new(t.empty_highlights_hint).color(p.text_secondary));
            });
            return;
        };

        let prev_name = preset.name.clone();
        let mut add_rule_clicked = false;
        theme::winui_card(&mut cols[1], p, |ui| {
            let field_w = (ui.available_width() - 108.0).max(140.0);
            ui.horizontal(|ui| {
                ui.label(t.preset_name_label);
                ui.add(theme::singleline_input(&mut preset.name, field_w));
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(t.add_rule_btn).clicked() {
                    add_rule_clicked = true;
                }
                let summary = match lang {
                    UiLanguage::ZhCn => format!("共 {} 条规则", preset.rules.len()),
                    UiLanguage::En => format!("{} rule(s)", preset.rules.len()),
                };
                ui.label(RichText::new(summary).small().color(p.text_secondary));
            });
        });

        let new_name = preset.name.clone();
        if add_rule_clicked {
            preset.rules.push(HighlightRule::default());
        }

        let mut remove_idx: Option<usize> = None;
        let mut move_op: Option<(usize, isize)> = None;
        let rules_h = (cols[1].available_height() - 10.0).max(160.0);
        cols[1].add_space(8.0);
        egui::ScrollArea::vertical()
            .id_salt("settings_hl_rules")
            .max_height(rules_h)
            .auto_shrink([false, false])
            .show(&mut cols[1], |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                let total_rules = preset.rules.len();
                for (r_idx, rule) in preset.rules.iter_mut().enumerate() {
                    ui.push_id(("hl_rule", r_idx), |ui| {
                        theme::winui_card(ui, p, |ui| {
                            let valid_err = validate_rule(rule).err().map(|e| e.to_string());
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut rule.enabled, "");
                                render_rule_preview_chip(ui, rule, valid_err.as_deref());
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button("×").clicked() {
                                            remove_idx = Some(r_idx);
                                        }
                                        if ui
                                            .add_enabled(
                                                r_idx + 1 < total_rules,
                                                egui::Button::new("↓"),
                                            )
                                            .clicked()
                                        {
                                            move_op = Some((r_idx, 1));
                                        }
                                        if ui
                                            .add_enabled(r_idx > 0, egui::Button::new("↑"))
                                            .clicked()
                                        {
                                            move_op = Some((r_idx, -1));
                                        }
                                    },
                                );
                            });
                            ui.add_space(4.0);

                            ui.horizontal(|ui| {
                                ui.label(t.pattern_label);
                                let pat_w = (ui.available_width() - 4.0).max(120.0);
                                ui.add(theme::singleline_input(&mut rule.pattern, pat_w));
                            });
                            ui.add_space(4.0);

                            ui.horizontal(|ui| {
                                ui.checkbox(&mut rule.is_regex, t.is_regex_chk);
                                ui.checkbox(&mut rule.case_sensitive, t.case_sensitive_chk);
                                ui.checkbox(&mut rule.bold, t.bold_chk);
                            });
                            ui.add_space(4.0);

                            ui.horizontal(|ui| {
                                ui.label(t.fg_color_label);
                                ui.add(theme::singleline_input(&mut rule.fg_color, 84.0));
                                for &hex in HIGHLIGHT_COLOR_SWATCHES {
                                    if let Ok(Some((r, g, b))) = parse_color_rgb(hex) {
                                        let swatch_col = egui::Color32::from_rgb(r, g, b);
                                        let selected_swatch =
                                            rule.fg_color.trim().eq_ignore_ascii_case(hex);
                                        let stroke = if selected_swatch {
                                            Stroke::new(2.0_f32, p.accent_text)
                                        } else {
                                            Stroke::new(1.0_f32, p.control_border)
                                        };
                                        let (rect, resp) = ui.allocate_exact_size(
                                            egui::vec2(18.0, 18.0),
                                            egui::Sense::click(),
                                        );
                                        ui.painter().rect_filled(
                                            rect,
                                            CornerRadius::same(4),
                                            swatch_col,
                                        );
                                        ui.painter().rect_stroke(
                                            rect,
                                            CornerRadius::same(4),
                                            stroke,
                                            egui::StrokeKind::Inside,
                                        );
                                        if resp.clicked() {
                                            rule.fg_color = hex.to_string();
                                        }
                                    }
                                }
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label(t.bg_color_label);
                                ui.add(
                                    theme::singleline_input(&mut rule.bg_color, 110.0)
                                        .hint_text("#RRGGBB"),
                                );
                                if !rule.bg_color.trim().is_empty() && ui.button("×").clicked() {
                                    rule.bg_color.clear();
                                }
                                if let Some(err) = valid_err {
                                    ui.label(RichText::new(err).small().color(p.error));
                                }
                            });
                        });
                    });
                }
            });

        if let Some(idx) = remove_idx {
            preset.rules.remove(idx);
        } else if let Some((idx, delta)) = move_op {
            let target = (idx as isize + delta) as usize;
            if target < preset.rules.len() {
                preset.rules.swap(idx, target);
            }
        }

        if prev_name != new_name && !new_name.trim().is_empty() {
            for prof in &mut s.draft.profiles {
                if prof.highlight_preset.as_deref() == Some(&prev_name) {
                    prof.highlight_preset = Some(new_name.clone());
                }
            }
        }
    });
}

fn render_rule_preview_chip(ui: &mut egui::Ui, rule: &HighlightRule, err: Option<&str>) {
    let fg = parse_color_rgb(&rule.fg_color)
        .ok()
        .flatten()
        .map(|(r, g, b)| egui::Color32::from_rgb(r, g, b))
        .unwrap_or(egui::Color32::from_rgb(235, 235, 235));
    let bg = parse_color_rgb(&rule.bg_color)
        .ok()
        .flatten()
        .map(|(r, g, b)| egui::Color32::from_rgb(r, g, b))
        .unwrap_or(egui::Color32::from_rgb(20, 20, 20));
    let preview_text = if rule.pattern.is_empty() {
        "Sample"
    } else if rule.pattern.chars().count() > 26 {
        "Sample Match"
    } else {
        rule.pattern.as_str()
    };
    let mut rt = RichText::new(preview_text).monospace().small().color(fg);
    if rule.bold {
        rt = rt.strong();
    }
    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(
            1.0_f32,
            if err.is_some() {
                egui::Color32::from_rgb(255, 92, 92)
            } else {
                egui::Color32::from_rgb(64, 64, 64)
            },
        ))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(rt);
        });
}

fn render_settings_mcp(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
    p: &ThemePalette,
) {
    let t = i18n::tr(state.config.ui.language);
    let endpoint = state
        .runtime
        .as_ref()
        .map(|r| r.mcp_endpoint.clone())
        .unwrap_or_else(|| format!("http://{}/mcp", state.settings.draft.service.mcp_bind));
    let live_token = state
        .runtime
        .as_ref()
        .map(|r| r.ipc.token.clone())
        .or_else(|| state.settings.draft.service.mcp_token.clone())
        .unwrap_or_default();

    theme::winui_card(ui, p, |ui| {
        ui.checkbox(
            &mut state.settings.draft.service.mcp_enabled,
            t.enable_mcp_chk,
        );
        ui.add_space(6.0);

        egui::Grid::new("mcp_grid")
            .num_columns(2)
            .spacing([14.0, 10.0])
            .show(ui, |ui| {
                ui.label(t.mcp_bind_label);
                ui.add(theme::singleline_input(
                    &mut state.settings.draft.service.mcp_bind,
                    260.0,
                ));
                ui.end_row();

                ui.label(t.ipc_bind_label);
                ui.add(theme::singleline_input(
                    &mut state.settings.draft.service.ipc_bind,
                    260.0,
                ));
                ui.end_row();

                ui.label(t.rx_cap_label);
                ui.add(theme::singleline_input(
                    &mut state.settings.rx_cap_text,
                    260.0,
                ));
                ui.end_row();

                ui.label(t.tx_queue_label);
                ui.add(theme::singleline_input(
                    &mut state.settings.tx_queue_text,
                    260.0,
                ));
                ui.end_row();

                ui.label(t.max_read_label);
                ui.add(theme::singleline_input(
                    &mut state.settings.max_read_text,
                    260.0,
                ));
                ui.end_row();
            });
    });

    ui.add_space(10.0);

    theme::winui_card(ui, p, |ui| {
        ui.label(
            RichText::new(t.live_mcp_title)
                .strong()
                .color(p.text_primary),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!("{}{endpoint}", t.endpoint_label))
                .monospace()
                .color(p.text_secondary),
        );

        let shown_tok = if state.settings.show_token {
            live_token.clone()
        } else if live_token.is_empty() {
            t.none.to_string()
        } else {
            "••••••••••••••••••••••••".to_string()
        };
        ui.label(
            RichText::new(format!("{}{shown_tok}", t.token_label))
                .monospace()
                .color(p.text_secondary),
        );
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            if ui
                .button(if state.settings.show_token {
                    t.hide_token_btn
                } else {
                    t.show_token_btn
                })
                .clicked()
            {
                state.settings.show_token = !state.settings.show_token;
            }
            if ui.button(t.refresh_token_btn).clicked() {
                match bridge.refresh_mcp_token() {
                    Ok(new_tok) => {
                        state.settings.draft.service.mcp_token = Some(new_tok.clone());
                        state.config.service.mcp_token = Some(new_tok.clone());
                        if let Some(rt) = &mut state.runtime {
                            rt.ipc.token = new_tok;
                        }
                        state.settings.show_token = true;
                        state.settings.feedback = t.token_refreshed.to_string();
                        state.settings.feedback_is_error = false;
                    }
                    Err(err) => {
                        state.settings.feedback = err.to_string();
                        state.settings.feedback_is_error = true;
                    }
                }
            }
            if theme::accent_button(ui, p, true, t.copy_json_btn).clicked() {
                let snippet = wt::build_mcp_client_snippet(&endpoint, &live_token);
                ctx.copy_text(snippet);
                state.settings.feedback = t.copied_json.to_string();
                state.settings.feedback_is_error = false;
            }
        });

        ui.add_space(6.0);
        let snippet = wt::build_mcp_client_snippet(
            &endpoint,
            if state.settings.show_token {
                &live_token
            } else {
                "<token>"
            },
        );
        let box_w = ui.available_width();
        ui.add(theme::multiline_input(&mut snippet.as_str(), box_w, 7).code_editor());
    });
}

fn render_settings_logs_wt(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
    p: &ThemePalette,
) {
    let t = i18n::tr(state.config.ui.language);
    theme::winui_card(ui, p, |ui| {
        ui.label(
            RichText::new(t.ui_behavior_title)
                .strong()
                .color(p.text_primary),
        );
        ui.add_space(4.0);
        let prev_theme = state.settings.draft.ui.theme;
        ui.horizontal(|ui| {
            ui.label(t.language_label);
            egui::ComboBox::from_id_salt("ui_lang_combo")
                .selected_text(state.settings.draft.ui.language.label())
                .show_ui(ui, |ui| {
                    for l in [UiLanguage::ZhCn, UiLanguage::En] {
                        ui.selectable_value(&mut state.settings.draft.ui.language, l, l.label());
                    }
                });
            ui.add_space(16.0);
            ui.label(t.theme_label);
            egui::ComboBox::from_id_salt("ui_theme_combo")
                .selected_text(state.settings.draft.ui.theme.label())
                .show_ui(ui, |ui| {
                    for th in [UiTheme::WinUiDark, UiTheme::WinUiLight, UiTheme::TokyoNight] {
                        ui.selectable_value(&mut state.settings.draft.ui.theme, th, th.label());
                    }
                });
        });
        if state.settings.draft.ui.theme != prev_theme {
            theme::apply_theme(ctx, state.settings.draft.ui.theme);
        }
        ui.checkbox(
            &mut state.settings.draft.ui.auto_hide_on_connect,
            t.auto_hide_connect_chk,
        );
        ui.checkbox(
            &mut state.settings.draft.ui.auto_hide_on_quick_cmd,
            t.auto_hide_quick_chk,
        );
        ui.checkbox(
            &mut state.settings.draft.ui.quick_cmds_compact,
            t.quick_cmds_compact_chk,
        );
        ui.checkbox(&mut state.settings.draft.ui.local_echo, t.default_echo_chk);
    });

    ui.add_space(10.0);

    theme::winui_card(ui, p, |ui| {
        ui.label(
            RichText::new(t.logging_title)
                .strong()
                .color(p.text_primary),
        );
        ui.add_space(4.0);
        ui.checkbox(
            &mut state.settings.draft.service.logging_enabled,
            t.enable_logging_chk,
        );
        ui.add_enabled_ui(state.settings.draft.service.logging_enabled, |ui| {
            let lang = state.config.ui.language;
            ui.horizontal(|ui| {
                ui.label(t.log_format_label);
                egui::ComboBox::from_id_salt("log_format_combo")
                    .selected_text(state.settings.draft.service.log_format.label(lang))
                    .show_ui(ui, |ui| {
                        for fmt in [LogFormat::Text, LogFormat::Binary, LogFormat::Both] {
                            ui.selectable_value(
                                &mut state.settings.draft.service.log_format,
                                fmt,
                                fmt.label(lang),
                            );
                        }
                    });
            });
            if state.settings.draft.service.log_format.includes_text() {
                ui.checkbox(
                    &mut state.settings.draft.service.log_timestamp,
                    t.log_timestamp_chk,
                );
                ui.label(
                    RichText::new(t.log_text_note)
                        .small()
                        .color(p.text_secondary),
                );
            }
            ui.horizontal(|ui| {
                ui.label(t.log_dir_label);
                let dir_w = ui.available_width().max(220.0);
                ui.add(
                    theme::singleline_input(&mut state.settings.log_dir_text, dir_w)
                        .hint_text(t.log_dir_hint),
                );
            });
        });
        if let Some(path) = &state.log_path {
            ui.label(
                RichText::new(format!("{}{path}", t.active_log_label))
                    .small()
                    .color(p.text_secondary),
            );
        }
    });

    ui.add_space(10.0);

    theme::winui_card(ui, p, |ui| {
        state.settings.ensure_wt_path();
        ui.label(RichText::new(t.wt_title).strong().color(p.text_primary));
        ui.add_space(4.0);
        let wt_path = state
            .settings
            .wt_settings_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| t.wt_not_found.to_string());
        ui.label(RichText::new(format!("settings.json: {wt_path}")).color(p.text_secondary));
        ui.label(
            RichText::new(t.wt_presets_hint)
                .small()
                .color(p.text_secondary),
        );
        ui.add_space(4.0);
        if ui.button(t.wt_install_btn).clicked() {
            sync_presets_to_wt(ctx, state, bridge);
        }
    });

    ui.add_space(10.0);

    theme::winui_card(ui, p, |ui| {
        ui.label(
            RichText::new(t.import_py_title)
                .strong()
                .color(p.text_primary),
        );
        ui.add_space(4.0);
        if let Some(py_path) = crate::config::default_python_config_path().filter(|p| p.exists()) {
            ui.label(
                RichText::new(format!("config.toml: {}", py_path.display()))
                    .color(p.text_secondary),
            );
            ui.add_space(4.0);
            if ui.button(t.import_py_btn).clicked() {
                let mut next = state.settings.draft.clone();
                match next.import_python_config_from(&py_path) {
                    Ok(summary) => match bridge.save_config(&next) {
                        Ok(saved) => {
                            state.config = saved.clone();
                            state.settings = SettingsState::from_config(&saved);
                            state.settings.tab = SettingsTab::LogsAndTerminal;
                            theme::apply_theme(ctx, saved.ui.theme);
                            state.settings.feedback = format!(
                                "Imported {} profile(s), {} quick command(s)",
                                summary.profiles_imported, summary.quick_cmds_imported
                            );
                            state.settings.feedback_is_error = false;
                        }
                        Err(err) => {
                            state.settings.feedback = err.to_string();
                            state.settings.feedback_is_error = true;
                        }
                    },
                    Err(err) => {
                        state.settings.feedback = err.to_string();
                        state.settings.feedback_is_error = true;
                    }
                }
            }
        } else {
            ui.label(RichText::new(t.import_py_not_found).color(p.text_secondary));
        }
    });

    ui.add_space(10.0);

    theme::winui_card(ui, p, |ui| {
        ui.label(
            RichText::new(t.process_guard_title)
                .strong()
                .color(p.text_primary),
        );
        ui.add_space(4.0);
        ui.checkbox(
            &mut state.settings.draft.service.auto_cleanup_orphans,
            t.auto_cleanup_orphans_chk,
        );
        ui.checkbox(
            &mut state.settings.draft.service.auto_release_port_conflict,
            t.auto_release_conflict_chk,
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button(t.refresh).clicked() {
                state.instances = bridge.list_instances().unwrap_or_default();
            }
            if ui.button(t.cleanup_orphans_btn).clicked() {
                match bridge.cleanup_instances(None, false) {
                    Ok(rep) => {
                        state.instances = bridge.list_instances().unwrap_or_default();
                        state.settings.feedback = match state.config.ui.language {
                            UiLanguage::ZhCn => format!(
                                "已清理 {} 个陈旧记录、{} 个孤儿进程",
                                rep.stale_files_removed,
                                rep.terminated_pids.len()
                            ),
                            UiLanguage::En => format!(
                                "Cleaned {} stale file(s), {} orphan process(es)",
                                rep.stale_files_removed,
                                rep.terminated_pids.len()
                            ),
                        };
                        state.settings.feedback_is_error = false;
                    }
                    Err(err) => {
                        state.settings.feedback = err.to_string();
                        state.settings.feedback_is_error = true;
                    }
                }
            }
            if ui.button(t.cleanup_all_btn).clicked() {
                match bridge.cleanup_instances(None, true) {
                    Ok(rep) => {
                        state.instances = bridge.list_instances().unwrap_or_default();
                        state.settings.feedback = match state.config.ui.language {
                            UiLanguage::ZhCn => {
                                format!("已结束 {} 个其他实例", rep.terminated_pids.len())
                            }
                            UiLanguage::En => {
                                format!(
                                    "Terminated {} other instance(s)",
                                    rep.terminated_pids.len()
                                )
                            }
                        };
                        state.settings.feedback_is_error = false;
                    }
                    Err(err) => {
                        state.settings.feedback = err.to_string();
                        state.settings.feedback_is_error = true;
                    }
                }
            }
        });
        ui.add_space(6.0);

        let instances_snapshot = state.instances.clone();
        let mut kill_pid: Option<u32> = None;
        let mut rel_port: Option<String> = None;
        for inst in instances_snapshot {
            ui.horizontal(|ui| {
                let port_desc = inst
                    .port
                    .as_deref()
                    .map(|pt| format!("{pt} @ {}", inst.baudrate.unwrap_or(0)))
                    .unwrap_or_else(|| t.disconnected.to_string());
                ui.label(
                    RichText::new(format!("PID {}  [{}]", inst.pid, inst.mode))
                        .monospace()
                        .color(p.text_primary),
                );
                ui.label(RichText::new(port_desc).small().color(p.text_secondary));
                if inst.is_self {
                    theme::pill_badge(ui, p.card_selected_bg, p.accent, t.current_instance_tag);
                } else if inst.orphan {
                    theme::pill_badge(ui, p.hex_badge_bg, p.hex_badge_fg, t.orphan_tag);
                }
                if !inst.is_self {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t.kill_proc_btn).clicked() {
                            kill_pid = Some(inst.pid);
                        }
                        if let Some(pt) = inst.port {
                            if ui.button(t.release_port_btn).clicked() {
                                rel_port = Some(pt);
                            }
                        }
                    });
                }
            });
        }
        if let Some(port_name) = rel_port {
            if let Ok(rep) = bridge.release_port(&port_name, true) {
                state.instances = bridge.list_instances().unwrap_or_default();
                state.settings.feedback =
                    format!("Released {} ({} pid(s))", rep.port, rep.total_released());
                state.settings.feedback_is_error = false;
            }
        }
        if let Some(pid) = kill_pid {
            match bridge.cleanup_instances(Some(pid), false) {
                Ok(_) => {
                    state.instances = bridge.list_instances().unwrap_or_default();
                    state.settings.feedback = format!("Terminated PID {pid}");
                    state.settings.feedback_is_error = false;
                }
                Err(err) => {
                    state.settings.feedback = err.to_string();
                    state.settings.feedback_is_error = true;
                }
            }
        }
    });
}

fn save_settings_draft(
    ctx: &egui::Context,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
) -> Result<(), ()> {
    let lang = state.config.ui.language;
    if let Err(err) = validate_and_apply_settings(&mut state.settings, lang) {
        state.settings.feedback = err;
        state.settings.feedback_is_error = true;
        return Err(());
    }
    match bridge.save_config(&state.settings.draft) {
        Ok(saved) => {
            state.config = saved.clone();
            state.settings.draft = saved;
            theme::apply_theme(ctx, state.config.ui.theme);
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                PopupPanel::Settings
                    .title(state.config.ui.language)
                    .to_string(),
            ));
            Ok(())
        }
        Err(err) => {
            state.settings.feedback = err.to_string();
            state.settings.feedback_is_error = true;
            Err(())
        }
    }
}

fn sync_presets_to_wt(ctx: &egui::Context, state: &mut PopupPanelsState, bridge: &IpcBridge) {
    if save_settings_draft(ctx, state, bridge).is_err() {
        return;
    }
    let lang = state.config.ui.language;
    match wt::install_wt_profiles(&state.config.profiles, None) {
        Ok((path, count)) => {
            state.settings.wt_settings_path = Some(path.clone());
            state.settings.feedback = match lang {
                UiLanguage::ZhCn => {
                    format!(
                        "已导入 1 个基础入口 + {count} 个串口预设到 {}",
                        path.display()
                    )
                }
                UiLanguage::En => {
                    format!(
                        "Imported 1 launcher + {count} preset(s) into {}",
                        path.display()
                    )
                }
            };
            state.settings.feedback_is_error = false;
        }
        Err(err) => {
            state.settings.feedback = err.to_string();
            state.settings.feedback_is_error = true;
        }
    }
}

fn validate_and_apply_settings(s: &mut SettingsState, lang: UiLanguage) -> Result<(), String> {
    let rx_cap: usize = s.rx_cap_text.trim().parse().map_err(|_| match lang {
        UiLanguage::ZhCn => "RX 环形缓冲容量必须是正整数".to_string(),
        UiLanguage::En => "RX Ring Capacity must be a positive integer".to_string(),
    })?;
    let tx_q: usize = s.tx_queue_text.trim().parse().map_err(|_| match lang {
        UiLanguage::ZhCn => "TX 发送队列深度必须是正整数".to_string(),
        UiLanguage::En => "TX Queue Depth must be a positive integer".to_string(),
    })?;
    let max_read: usize = s.max_read_text.trim().parse().map_err(|_| match lang {
        UiLanguage::ZhCn => "MCP 单次最大读取字节必须是正整数".to_string(),
        UiLanguage::En => "MCP Max Read Bytes must be a positive integer".to_string(),
    })?;

    for p in &s.draft.profiles {
        if p.name.trim().is_empty() {
            return Err(match lang {
                UiLanguage::ZhCn => "预设名称不能为空".to_string(),
                UiLanguage::En => "Profile name cannot be empty".to_string(),
            });
        }
        if p.port.trim().is_empty() {
            return Err(match lang {
                UiLanguage::ZhCn => format!("预设 '{}' 的串口不能为空", p.name),
                UiLanguage::En => format!("Profile '{}' has empty port", p.name),
            });
        }
    }
    if let Some(c) = s.draft.quick_commands.get_mut(s.selected_cmd_idx) {
        let trimmed = s.cmd_line_delay_text.trim();
        if trimmed.is_empty() {
            c.line_delay_ms = 0;
            s.cmd_line_delay_text = "0".to_string();
        } else {
            c.line_delay_ms = trimmed.parse::<u64>().map_err(|_| match lang {
                UiLanguage::ZhCn => "快捷指令行间延时必须是非负整数 (ms)".to_string(),
                UiLanguage::En => {
                    "Quick command line delay must be a non-negative integer (ms)".to_string()
                }
            })?;
        }
    }
    for c in &s.draft.quick_commands {
        if c.name.trim().is_empty() {
            return Err(match lang {
                UiLanguage::ZhCn => "快捷指令名称不能为空".to_string(),
                UiLanguage::En => "Quick command name cannot be empty".to_string(),
            });
        }
        if c.hex_mode {
            encode_quick_command_frames(c).map_err(|e| {
                format!(
                    "{} '{}': {e}",
                    c.name,
                    if lang == UiLanguage::ZhCn {
                        "十六进制格式错误"
                    } else {
                        "invalid hex"
                    }
                )
            })?;
        }
    }

    s.draft.service.rx_capacity = rx_cap.max(1024);
    s.draft.service.tx_queue = tx_q.max(1);
    s.draft.service.max_read_bytes = max_read.max(64);
    s.draft.service.log_dir = if s.log_dir_text.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(s.log_dir_text.trim()))
    };
    s.draft.validate_highlights().map_err(|e| e.to_string())?;
    Ok(())
}

fn newline_label(escaped: &str, none_label: &'static str) -> &'static str {
    if escaped.is_empty() {
        return none_label;
    }
    for &(val, label) in NEWLINE_ITEMS {
        if val == escaped {
            return label;
        }
    }
    "Custom"
}

#[cfg(test)]
mod tests {
    use super::format_compact_preview_payload;
    use crate::config::UiConfig;
    use crate::model::UiLanguage;
    use crate::ui::i18n;

    #[test]
    fn compact_preview_empty_and_multiline_bounds() {
        let t = i18n::tr(UiLanguage::En);
        assert_eq!(format_compact_preview_payload("   \n ", t), t.empty_payload);

        let short = "echo hello\necho world\n";
        assert_eq!(
            format_compact_preview_payload(short, t),
            "echo hello\necho world"
        );

        let many = (1..=20)
            .map(|n| format!("line-{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let formatted = format_compact_preview_payload(&many, t);
        assert!(formatted.contains("line-1"));
        assert!(formatted.contains("line-12"));
        assert!(!formatted.contains("line-13"));
        assert!(formatted.ends_with(t.preview_truncated_suffix));
    }

    #[test]
    fn ui_config_defaults_compact_false() {
        let cfg = UiConfig::default();
        assert!(!cfg.quick_cmds_compact);
        let parsed: UiConfig = toml::from_str("language = \"zh_cn\"").unwrap();
        assert!(!parsed.quick_cmds_compact);
        let parsed_true: UiConfig = toml::from_str("quick_cmds_compact = true").unwrap();
        assert!(parsed_true.quick_cmds_compact);
    }
}
