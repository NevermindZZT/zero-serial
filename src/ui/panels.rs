use crate::config::Config;
use crate::ipc::{decode_text_or_hex, escape_newline, unescape_text};
use crate::model::{
    FlowControlConfig, LogFormat, ParityConfig, PortInfo, QuickCommand, RuntimeInfo, SerialProfile,
    SessionStatus, UiLanguage, UiTheme,
};
use crate::ui::i18n;
use crate::ui::ipc_bridge::{IpcBridge, PopupPanel, SnapshotData};
use crate::ui::theme;
use crate::wt;
use eframe::egui::{self, Color32, RichText};
use std::path::PathBuf;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Profiles,
    QuickCmds,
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
    pub status_msg: String,
}

impl Default for QuickCmdsState {
    fn default() -> Self {
        Self {
            search: String::new(),
            group_filter: None,
            selected_idx: 0,
            need_focus_search: true,
            status_msg: String::new(),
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
    pub rx_cap_text: String,
    pub tx_queue_text: String,
    pub max_read_text: String,
    pub log_dir_text: String,
    pub show_token: bool,
    pub wt_settings_path: Option<PathBuf>,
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
            wt_settings_path: wt::find_wt_settings_path(),
            feedback: String::new(),
            feedback_is_error: false,
        };
        s.sync_profile_fields();
        s.sync_cmd_fields();
        s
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
        }
    }
}

pub struct PopupPanelsState {
    pub config: Config,
    pub ports: Vec<PortInfo>,
    pub status: Option<SessionStatus>,
    pub runtime: Option<RuntimeInfo>,
    pub log_path: Option<String>,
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
            connect,
            quick: QuickCmdsState::default(),
            settings,
        }
    }

    pub fn apply_snapshot(&mut self, snap: SnapshotData, panel: PopupPanel) {
        self.config = snap.config;
        self.ports = snap.ports;
        self.status = snap.status;
        self.runtime = snap.runtime;
        self.log_path = snap.log_path;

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

pub fn render_connect_panel(
    ctx: &egui::Context,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
) -> PanelAction {
    let mut action = PanelAction::None;
    let t = i18n::tr(state.config.ui.language);
    let is_connected = state
        .status
        .as_ref()
        .is_some_and(|s| s.state == "connected");

    egui::TopBottomPanel::top("connect_header")
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(t.connect_heading);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.lang_toggle_btn).clicked() {
                        toggle_language(ctx, state, bridge, PopupPanel::Connect);
                    }
                });
            });
        });

    let enter_connect = ctx.input(|i| i.key_pressed(egui::Key::Enter)) && !is_connected;

    egui::TopBottomPanel::bottom("connect_footer")
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)))
        .show(ctx, |ui| {
            ui.separator();
            ui.add_space(4.0);
            let status_color = if state.connect.status_is_error {
                Color32::from_rgb(240, 100, 110)
            } else if is_connected {
                Color32::from_rgb(108, 203, 95)
            } else {
                Color32::GRAY
            };
            ui.label(RichText::new(&state.connect.status_msg).color(status_color));
            ui.add_space(6.0);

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
                    let connect_clicked = ui
                        .add_enabled(!is_connected, egui::Button::new(t.connect_btn))
                        .clicked()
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
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(14, 6)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let avail = ui.available_width();
                egui::Grid::new("connect_grid")
                    .num_columns(4)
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
                            .width((avail - 95.0).max(200.0))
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
                                for p in &state.config.profiles {
                                    let sel = state.connect.selected_profile == p.name;
                                    if ui
                                        .selectable_label(
                                            sel,
                                            format!("{} ({} @ {})", p.name, p.port, p.baudrate),
                                        )
                                        .clicked()
                                    {
                                        chosen_profile = Some(p.name.clone());
                                    }
                                }
                            });
                        if let Some(name) = chosen_profile {
                            state.connect.selected_profile = name.clone();
                            if let Some(p) = state.config.profile(&name) {
                                state.connect.port = p.port;
                                state.connect.baudrate = p.baudrate.to_string();
                                state.connect.bytesize = p.bytesize;
                                state.connect.parity = p.parity;
                                state.connect.stopbits = p.stopbits;
                                state.connect.flowcontrol = p.flowcontrol;
                                state.connect.newline_escaped = escape_newline(&p.newline);
                            }
                        }
                        ui.label("");
                        ui.label("");
                        ui.end_row();

                        ui.label(t.port);
                        let port_display = state
                            .ports
                            .iter()
                            .find(|p| p.port == state.connect.port)
                            .map(|p| {
                                if p.description.is_empty() {
                                    p.port.clone()
                                } else {
                                    format!("{} — {}", p.port, p.description)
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
                            .width((avail - 175.0).max(180.0))
                            .selected_text(port_display)
                            .show_ui(ui, |ui| {
                                for p in &state.ports {
                                    let label = if p.description.is_empty() {
                                        p.port.clone()
                                    } else {
                                        format!("{} — {}", p.port, p.description)
                                    };
                                    if ui
                                        .selectable_label(state.connect.port == p.port, label)
                                        .clicked()
                                    {
                                        state.connect.port = p.port.clone();
                                    }
                                }
                            });
                        if ui.button(t.refresh).clicked() {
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
                        ui.label("");
                        ui.end_row();

                        ui.label(t.baudrate);
                        ui.add(
                            egui::TextEdit::singleline(&mut state.connect.baudrate)
                                .desired_width(120.0),
                        );
                        egui::ComboBox::from_id_salt("conn_baud_preset")
                            .width(100.0)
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
                            .width(90.0)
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
                            .width(110.0)
                            .selected_text(state.connect.parity.as_str())
                            .show_ui(ui, |ui| {
                                for p in [ParityConfig::None, ParityConfig::Even, ParityConfig::Odd]
                                {
                                    ui.selectable_value(&mut state.connect.parity, p, p.as_str());
                                }
                            });
                        ui.end_row();

                        ui.label(t.stop_bits);
                        egui::ComboBox::from_id_salt("conn_stop")
                            .width(90.0)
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
                            .width(110.0)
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
                            .width(120.0)
                            .selected_text(newline_label(&state.connect.newline_escaped, t.none))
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
                        ui.label("");
                        ui.label("");
                        ui.end_row();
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
    })
}

pub fn render_quick_cmds_panel(
    ctx: &egui::Context,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
) -> PanelAction {
    let mut action = PanelAction::None;
    let t = i18n::tr(state.config.ui.language);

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

    if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) && !filtered.is_empty() {
        state.quick.selected_idx = (state.quick.selected_idx + 1).min(filtered.len() - 1);
    }
    if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
        state.quick.selected_idx = state.quick.selected_idx.saturating_sub(1);
    }

    let mut run_cmd_name: Option<String> = None;
    if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        if let Some(cmd) = filtered.get(state.quick.selected_idx) {
            run_cmd_name = Some(cmd.name.clone());
        }
    }

    egui::TopBottomPanel::top("quick_header")
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(t.quick_heading);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.lang_toggle_btn).clicked() {
                        toggle_language(ctx, state, bridge, PopupPanel::QuickCmds);
                    }
                    if ui.button(t.manage_btn).clicked() {
                        action = PanelAction::SwitchPanel(PopupPanel::Settings);
                        state.settings.tab = SettingsTab::QuickCmds;
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(t.filter_label);
                let search_w = (ui.available_width() - 130.0).max(160.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.quick.search)
                        .desired_width(search_w)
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
                    .width(110.0)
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
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)))
        .show(ctx, |ui| {
            if !state.quick.status_msg.is_empty() {
                ui.label(
                    RichText::new(&state.quick.status_msg).color(Color32::from_rgb(240, 100, 110)),
                );
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(t.quick_footer_hint)
                        .small()
                        .color(Color32::GRAY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.close_esc).clicked() {
                        action = PanelAction::Close;
                    }
                    if ui
                        .add_enabled(!filtered.is_empty(), egui::Button::new(t.send_btn))
                        .clicked()
                    {
                        if let Some(cmd) = filtered.get(state.quick.selected_idx) {
                            run_cmd_name = Some(cmd.name.clone());
                        }
                    }
                });
            });
        });

    egui::CentralPanel::default()
        .frame(
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(14, 6)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                if filtered.is_empty() {
                    ui.add_space(20.0);
                    ui.label(RichText::new(t.empty_quick_cmds).color(Color32::GRAY));
                    return;
                }
                for (idx, cmd) in filtered.iter().enumerate() {
                    let selected = idx == state.quick.selected_idx;
                    let mode_tag = if cmd.hex_mode { "HEX" } else { "TXT" };
                    let group_tag = if cmd.group.is_empty() {
                        String::new()
                    } else {
                        format!("[{}] ", cmd.group)
                    };
                    let label = format!("{group_tag}{}  ({mode_tag})  {}", cmd.name, cmd.data);
                    let resp = ui.selectable_label(selected, label);
                    if resp.clicked() {
                        state.quick.selected_idx = idx;
                    }
                    if resp.double_clicked() {
                        run_cmd_name = Some(cmd.name.clone());
                    }
                    if !cmd.note.is_empty() && selected {
                        ui.label(
                            RichText::new(format!("   {}", cmd.note))
                                .small()
                                .color(Color32::GRAY),
                        );
                    }
                }
            });
        });

    if let Some(name) = run_cmd_name {
        match bridge.run_quick_cmd(&name) {
            Ok(_) => {
                state.quick.status_msg.clear();
                if state.config.ui.auto_hide_on_quick_cmd {
                    action = PanelAction::Close;
                }
            }
            Err(err) => {
                state.quick.status_msg = err.to_string();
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
    let save_hotkey = ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::S));

    egui::TopBottomPanel::top("settings_header")
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(t.settings_heading);
                ui.separator();
                ui.selectable_value(
                    &mut state.settings.tab,
                    SettingsTab::Profiles,
                    t.tab_profiles,
                );
                ui.selectable_value(
                    &mut state.settings.tab,
                    SettingsTab::QuickCmds,
                    t.tab_quick_cmds,
                );
                ui.selectable_value(&mut state.settings.tab, SettingsTab::McpService, t.tab_mcp);
                ui.selectable_value(
                    &mut state.settings.tab,
                    SettingsTab::LogsAndTerminal,
                    t.tab_logs_wt,
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.lang_toggle_btn).clicked() {
                        toggle_language(ctx, state, bridge, PopupPanel::Settings);
                    }
                });
            });
            ui.separator();
        });

    egui::TopBottomPanel::bottom("settings_footer")
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)))
        .show(ctx, |ui| {
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if !state.settings.feedback.is_empty() {
                    let color = if state.settings.feedback_is_error {
                        Color32::from_rgb(240, 100, 110)
                    } else {
                        Color32::from_rgb(108, 203, 95)
                    };
                    ui.label(RichText::new(&state.settings.feedback).color(color));
                } else {
                    ui.label(
                        RichText::new(crate::config::config_path().display().to_string())
                            .small()
                            .color(Color32::GRAY),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.save_btn).clicked() || save_hotkey {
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
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(14, 8)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match state.settings.tab {
                SettingsTab::Profiles => render_settings_profiles(ctx, ui, state, bridge),
                SettingsTab::QuickCmds => render_settings_quick_cmds(ui, state),
                SettingsTab::McpService => render_settings_mcp(ctx, ui, state, bridge),
                SettingsTab::LogsAndTerminal => render_settings_logs_wt(ctx, ui, state, bridge),
            });
        });

    action
}

fn render_settings_profiles(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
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
                        .map(|p| p.port.clone())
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
                    if let Some(p) = s.draft.profiles.get(s.selected_profile_idx) {
                        s.draft.serial.default_profile = Some(p.name.clone());
                    }
                }
            });
            cols[0].add_space(6.0);

            let mut newly_selected: Option<usize> = None;
            for (idx, p) in s.draft.profiles.iter().enumerate() {
                let star = if s.draft.serial.default_profile.as_deref() == Some(&p.name) {
                    "★ "
                } else {
                    ""
                };
                let label = format!("{star}{} ({} @ {})", p.name, p.port, p.baudrate);
                if cols[0]
                    .selectable_label(idx == s.selected_profile_idx, label)
                    .clicked()
                {
                    newly_selected = Some(idx);
                }
            }
            if let Some(idx) = newly_selected {
                s.selected_profile_idx = idx;
                s.sync_profile_fields();
            }

            cols[0].add_space(12.0);
            cols[0].checkbox(&mut s.draft.serial.auto_connect, t.auto_connect_chk);
            cols[0].add_space(6.0);
            if cols[0].button(t.wt_install_btn).clicked() {
                trigger_wt_sync = true;
            }

            let right_w = cols[1].available_width();
            let field_w = (right_w - 110.0).max(160.0);
            if let Some(p) = s.draft.profiles.get_mut(s.selected_profile_idx) {
                egui::Grid::new("prof_form_grid")
                    .num_columns(2)
                    .spacing([8.0, 8.0])
                    .show(&mut cols[1], |ui| {
                        ui.label(t.name_label);
                        ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(field_w));
                        ui.end_row();

                        ui.label(t.port);
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut p.port)
                                    .desired_width((field_w - 86.0).max(90.0)),
                            );
                            egui::ComboBox::from_id_salt("prof_port_pick")
                                .width(78.0)
                                .selected_text(t.pick_port_btn)
                                .show_ui(ui, |ui| {
                                    for info in &state.ports {
                                        if ui
                                            .selectable_label(p.port == info.port, &info.port)
                                            .clicked()
                                        {
                                            p.port = info.port.clone();
                                        }
                                    }
                                });
                        });
                        ui.end_row();

                        ui.label(t.baudrate);
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut s.prof_baud_text)
                                    .desired_width((field_w - 86.0).max(90.0)),
                            );
                            if let Ok(b) = s.prof_baud_text.trim().parse::<u32>() {
                                if b > 0 {
                                    p.baudrate = b;
                                }
                            }
                            egui::ComboBox::from_id_salt("prof_baud_pick")
                                .width(78.0)
                                .selected_text(t.presets)
                                .show_ui(ui, |ui| {
                                    for &b in BAUDRATE_PRESETS {
                                        if ui
                                            .selectable_label(p.baudrate == b, b.to_string())
                                            .clicked()
                                        {
                                            p.baudrate = b;
                                            s.prof_baud_text = b.to_string();
                                        }
                                    }
                                });
                        });
                        ui.end_row();

                        ui.label(t.data_bits);
                        egui::ComboBox::from_id_salt("prof_bits")
                            .width(field_w)
                            .selected_text(p.bytesize.to_string())
                            .show_ui(ui, |ui| {
                                for b in [5u8, 6, 7, 8] {
                                    ui.selectable_value(&mut p.bytesize, b, b.to_string());
                                }
                            });
                        ui.end_row();

                        ui.label(t.parity);
                        egui::ComboBox::from_id_salt("prof_parity")
                            .width(field_w)
                            .selected_text(p.parity.as_str())
                            .show_ui(ui, |ui| {
                                for opt in
                                    [ParityConfig::None, ParityConfig::Even, ParityConfig::Odd]
                                {
                                    ui.selectable_value(&mut p.parity, opt, opt.as_str());
                                }
                            });
                        ui.end_row();

                        ui.label(t.stop_bits);
                        egui::ComboBox::from_id_salt("prof_stop")
                            .width(field_w)
                            .selected_text(format!("{:.1}", p.stopbits))
                            .show_ui(ui, |ui| {
                                for opt in [1.0f32, 2.0] {
                                    ui.selectable_value(&mut p.stopbits, opt, format!("{opt:.1}"));
                                }
                            });
                        ui.end_row();

                        ui.label(t.flow_control);
                        egui::ComboBox::from_id_salt("prof_flow")
                            .width(field_w)
                            .selected_text(p.flowcontrol.as_str())
                            .show_ui(ui, |ui| {
                                for opt in [
                                    FlowControlConfig::None,
                                    FlowControlConfig::Software,
                                    FlowControlConfig::Hardware,
                                ] {
                                    ui.selectable_value(&mut p.flowcontrol, opt, opt.as_str());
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
                                        p.newline = unescape_text(val);
                                    }
                                }
                            });
                        ui.end_row();

                        ui.label(t.note_label);
                        ui.add(egui::TextEdit::singleline(&mut p.note).desired_width(field_w));
                        ui.end_row();
                    });
            } else {
                cols[1].label(RichText::new(t.empty_profiles_hint).color(Color32::GRAY));
            }
        });
    }
    if trigger_wt_sync {
        sync_presets_to_wt(ctx, state, bridge);
    }
}

fn render_settings_quick_cmds(ui: &mut egui::Ui, state: &mut PopupPanelsState) {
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

        let mut newly_selected: Option<usize> = None;
        for (idx, c) in s.draft.quick_commands.iter().enumerate() {
            let tag = if c.hex_mode { "HEX" } else { "TXT" };
            let grp = if c.group.is_empty() {
                String::new()
            } else {
                format!("[{}] ", c.group)
            };
            if cols[0]
                .selectable_label(
                    idx == s.selected_cmd_idx,
                    format!("{grp}{} ({tag})", c.name),
                )
                .clicked()
            {
                newly_selected = Some(idx);
            }
        }
        if let Some(idx) = newly_selected {
            s.selected_cmd_idx = idx;
            s.sync_cmd_fields();
        }

        let right_w = cols[1].available_width();
        let field_w = (right_w - 110.0).max(160.0);
        if let Some(c) = s.draft.quick_commands.get_mut(s.selected_cmd_idx) {
            egui::Grid::new("cmd_form_grid")
                .num_columns(2)
                .spacing([8.0, 8.0])
                .show(&mut cols[1], |ui| {
                    ui.label(t.name_label);
                    ui.add(egui::TextEdit::singleline(&mut c.name).desired_width(field_w));
                    ui.end_row();

                    ui.label(t.group_label);
                    ui.add(egui::TextEdit::singleline(&mut c.group).desired_width(field_w));
                    ui.end_row();

                    ui.label(t.payload_label);
                    ui.add(
                        egui::TextEdit::multiline(&mut c.data)
                            .desired_rows(4)
                            .desired_width(field_w),
                    );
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

                    ui.label(t.note_label);
                    ui.add(egui::TextEdit::singleline(&mut c.note).desired_width(field_w));
                    ui.end_row();
                });
        } else {
            cols[1].label(RichText::new(t.empty_cmds_edit_hint).color(Color32::GRAY));
        }
    });
}

fn render_settings_mcp(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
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

    ui.checkbox(
        &mut state.settings.draft.service.mcp_enabled,
        t.enable_mcp_chk,
    );
    ui.add_space(4.0);

    egui::Grid::new("mcp_grid")
        .num_columns(2)
        .spacing([12.0, 8.0])
        .show(ui, |ui| {
            ui.label(t.mcp_bind_label);
            ui.add(
                egui::TextEdit::singleline(&mut state.settings.draft.service.mcp_bind)
                    .desired_width(220.0),
            );
            ui.end_row();

            ui.label(t.ipc_bind_label);
            ui.add(
                egui::TextEdit::singleline(&mut state.settings.draft.service.ipc_bind)
                    .desired_width(220.0),
            );
            ui.end_row();

            ui.label(t.rx_cap_label);
            ui.add(
                egui::TextEdit::singleline(&mut state.settings.rx_cap_text).desired_width(220.0),
            );
            ui.end_row();

            ui.label(t.tx_queue_label);
            ui.add(
                egui::TextEdit::singleline(&mut state.settings.tx_queue_text).desired_width(220.0),
            );
            ui.end_row();

            ui.label(t.max_read_label);
            ui.add(
                egui::TextEdit::singleline(&mut state.settings.max_read_text).desired_width(220.0),
            );
            ui.end_row();
        });

    ui.add_space(10.0);
    ui.separator();
    ui.label(RichText::new(t.live_mcp_title).strong());
    ui.label(format!("{}{endpoint}", t.endpoint_label));

    let shown_tok = if state.settings.show_token {
        live_token.clone()
    } else if live_token.is_empty() {
        t.none.to_string()
    } else {
        "••••••••••••••••••••••••".to_string()
    };
    ui.label(format!("{}{shown_tok}", t.token_label));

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
        if ui.button(t.copy_json_btn).clicked() {
            let snippet = wt::build_mcp_client_snippet(&endpoint, &live_token);
            ctx.copy_text(snippet);
            state.settings.feedback = t.copied_json.to_string();
            state.settings.feedback_is_error = false;
        }
    });

    let snippet = wt::build_mcp_client_snippet(
        &endpoint,
        if state.settings.show_token {
            &live_token
        } else {
            "<token>"
        },
    );
    let box_w = ui.available_width();
    ui.add(
        egui::TextEdit::multiline(&mut snippet.as_str())
            .desired_rows(7)
            .desired_width(box_w)
            .code_editor(),
    );
}

fn render_settings_logs_wt(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    state: &mut PopupPanelsState,
    bridge: &IpcBridge,
) {
    let t = i18n::tr(state.config.ui.language);
    ui.label(RichText::new(t.ui_behavior_title).strong());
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
    ui.checkbox(
        &mut state.settings.draft.ui.auto_hide_on_connect,
        t.auto_hide_connect_chk,
    );
    ui.checkbox(
        &mut state.settings.draft.ui.auto_hide_on_quick_cmd,
        t.auto_hide_quick_chk,
    );
    ui.checkbox(&mut state.settings.draft.ui.local_echo, t.default_echo_chk);

    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new(t.logging_title).strong());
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
            ui.label(RichText::new(t.log_text_note).small().color(Color32::GRAY));
        }
        ui.horizontal(|ui| {
            ui.label(t.log_dir_label);
            let dir_w = (ui.available_width() - 20.0).max(220.0);
            ui.add(
                egui::TextEdit::singleline(&mut state.settings.log_dir_text)
                    .desired_width(dir_w)
                    .hint_text(t.log_dir_hint),
            );
        });
    });
    if let Some(path) = &state.log_path {
        ui.label(
            RichText::new(format!("{}{path}", t.active_log_label))
                .small()
                .color(Color32::GRAY),
        );
    }

    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new(t.wt_title).strong());
    let wt_path = state
        .settings
        .wt_settings_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| t.wt_not_found.to_string());
    ui.label(format!("settings.json: {wt_path}"));
    ui.label(
        RichText::new(t.wt_presets_hint)
            .small()
            .color(Color32::GRAY),
    );
    if ui.button(t.wt_install_btn).clicked() {
        sync_presets_to_wt(ctx, state, bridge);
    }

    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new(t.import_py_title).strong());
    if let Some(py_path) = crate::config::default_python_config_path().filter(|p| p.exists()) {
        ui.label(format!("config.toml: {}", py_path.display()));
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
        ui.label(RichText::new(t.import_py_not_found).color(Color32::GRAY));
    }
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
    for c in &s.draft.quick_commands {
        if c.name.trim().is_empty() {
            return Err(match lang {
                UiLanguage::ZhCn => "快捷指令名称不能为空".to_string(),
                UiLanguage::En => "Quick command name cannot be empty".to_string(),
            });
        }
        if c.hex_mode {
            decode_text_or_hex(&c.data, true, &c.newline).map_err(|e| {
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
