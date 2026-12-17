pub mod i18n;
pub mod ipc_bridge;
pub mod panels;
pub mod theme;

use crate::model::{IpcEndpoint, UiTheme};
use crate::ui::ipc_bridge::{IpcBridge, PopupPanel, UiSignal};
use crate::ui::panels::{
    render_connect_panel, render_quick_cmds_panel, render_settings_panel, PanelAction,
    PopupPanelsState,
};
use crate::win32;
use anyhow::Result;
use eframe::egui;
use std::sync::atomic::AtomicIsize;
use std::sync::{mpsc as std_mpsc, Arc};

pub fn run_popup_host(
    endpoint: IpcEndpoint,
    session: String,
    initial_panel: PopupPanel,
    terminal_hwnd: isize,
    prewarm: bool,
) -> Result<()> {
    let bridge = IpcBridge::new(endpoint, session)?;
    let snapshot = bridge.fetch_fast_snapshot()?;
    let lang = snapshot.config.ui.language;
    let initial_theme = snapshot.config.ui.theme;
    let initial_size = initial_panel.size();
    let min_size = initial_panel.min_size();
    let title = initial_panel.title(lang);

    let (sig_tx, sig_rx) = std_mpsc::channel();
    let sig_tx_setup = sig_tx.clone();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(initial_size)
        .with_min_inner_size(min_size)
        .with_window_level(egui::WindowLevel::AlwaysOnTop)
        .with_active(!prewarm)
        .with_visible(!prewarm)
        .with_resizable(true)
        .with_icon(Arc::new(load_app_icon()));
    if prewarm {
        // Keep the pre-warmed window offscreen during initial GL/font warm-up so it never flashes.
        viewport = viewport.with_position([-32000.0, -32000.0]);
    } else if let Some(pos) = centered_position(initial_size, terminal_hwnd) {
        viewport = viewport.with_position(pos);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let res = eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            theme::configure_fonts(&cc.egui_ctx);
            theme::apply_theme(&cc.egui_ctx, initial_theme);
            let hwnd_val = win32::current_thread_popup_hwnd();
            let popup_hwnd = Arc::new(AtomicIsize::new(hwnd_val));
            bridge.start_panel_listener(
                cc.egui_ctx.clone(),
                sig_tx_setup.clone(),
                popup_hwnd,
                prewarm,
            );
            if !prewarm {
                bridge.spawn_async_refresh(
                    cc.egui_ctx.clone(),
                    sig_tx_setup.clone(),
                    initial_panel,
                );
            }
            if hwnd_val != 0 {
                win32::apply_dwm_window_theme(hwnd_val, is_dark_theme(initial_theme));
                win32::set_window_cloaked(hwnd_val, true);
                if !prewarm {
                    win32::center_hwnd_on_target_monitor(hwnd_val, terminal_hwnd, initial_size);
                }
            }
            let state = PopupPanelsState::from_snapshot(snapshot);
            Ok(Box::new(PopupApp {
                bridge,
                state,
                active_panel: initial_panel,
                popup_hwnd: hwnd_val,
                terminal_hwnd,
                last_dwm_theme: initial_theme,
                dwm_applied: hwnd_val != 0,
                prewarm,
                hidden_idle: prewarm,
                initial_hide_pending: prewarm,
                pending_reveal_frames: if prewarm { 0 } else { 2 },
                exiting: false,
                sig_tx: sig_tx_setup,
                sig_rx,
            }))
        }),
    );

    if let Err(err) = res {
        anyhow::bail!("eframe exited with error: {err}");
    }
    Ok(())
}

fn is_dark_theme(theme: UiTheme) -> bool {
    !matches!(theme, UiTheme::WinUiLight)
}

fn load_app_icon() -> egui::IconData {
    let bytes = include_bytes!("../../assets/zero-serial-64.rgba");
    egui::IconData {
        rgba: bytes.to_vec(),
        width: 64,
        height: 64,
    }
}

fn centered_position(size: [f32; 2], terminal_hwnd: isize) -> Option<[f32; 2]> {
    if let Some(pos) = win32::initial_logical_position(terminal_hwnd, size) {
        return Some(pos);
    }
    let (sw, sh) = win32::primary_screen_size()?;
    let x = ((sw - size[0]) / 2.0).max(40.0);
    let y = ((sh - size[1]) / 2.0).max(40.0);
    Some([x, y])
}

struct PopupApp {
    bridge: IpcBridge,
    state: PopupPanelsState,
    active_panel: PopupPanel,
    popup_hwnd: isize,
    terminal_hwnd: isize,
    last_dwm_theme: UiTheme,
    dwm_applied: bool,
    prewarm: bool,
    hidden_idle: bool,
    initial_hide_pending: bool,
    pending_reveal_frames: u8,
    exiting: bool,
    sig_tx: std_mpsc::Sender<UiSignal>,
    sig_rx: std_mpsc::Receiver<UiSignal>,
}

impl PopupApp {
    fn close_or_hide_popup(&mut self, ctx: &egui::Context) {
        if self.exiting {
            return;
        }
        win32::set_window_cloaked(self.popup_hwnd, true);
        win32::hide_hwnd(self.popup_hwnd);
        win32::restore_focus_hwnd(self.terminal_hwnd);
        if self.prewarm {
            self.hidden_idle = true;
            self.pending_reveal_frames = 0;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            self.exiting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.bridge.begin_shutdown();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn exit_popup(&mut self, ctx: &egui::Context) {
        if self.exiting {
            return;
        }
        self.exiting = true;
        win32::hide_hwnd(self.popup_hwnd);
        if !self.hidden_idle {
            win32::restore_focus_hwnd(self.terminal_hwnd);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.bridge.begin_shutdown();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn apply_panel_open(&mut self, ctx: &egui::Context, panel: PopupPanel, terminal_hwnd: isize) {
        if terminal_hwnd != 0 {
            self.terminal_hwnd = terminal_hwnd;
        }
        let was_hidden = self.hidden_idle;
        let size_changed = self.active_panel.size() != panel.size();
        let size = panel.size();
        let min_size = panel.min_size();
        let lang = self.state.config.ui.language;
        self.active_panel = panel;
        self.hidden_idle = false;
        self.initial_hide_pending = false;

        // Keep window cloaked through Pass 0 (InnerSize resize) + Pass 1 (final-size GL swap),
        // then uncloak, center, and focus in Pass 2 so zero white flash or size jump occurs.
        if was_hidden || size_changed {
            win32::set_window_cloaked(self.popup_hwnd, true);
            self.pending_reveal_frames = 3;
        } else {
            self.pending_reveal_frames = 1;
        }

        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(panel.title(lang).to_string()));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min_size.into()));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.into()));
        ctx.request_repaint();
    }

    fn switch_panel_in_app(
        &mut self,
        ctx: &egui::Context,
        panel: PopupPanel,
        terminal_hwnd: isize,
    ) {
        if let Ok(snap) = self.bridge.fetch_fast_snapshot() {
            self.state.apply_snapshot(snap, panel);
            theme::apply_theme(ctx, self.state.config.ui.theme);
        }
        self.bridge
            .spawn_async_refresh(ctx.clone(), self.sig_tx.clone(), panel);
        self.apply_panel_open(ctx, panel, terminal_hwnd);
    }
}

impl eframe::App for PopupApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let current_theme = if self.active_panel == PopupPanel::Settings {
            self.state.settings.draft.ui.theme
        } else {
            self.state.config.ui.theme
        };
        let bg = theme::palette(current_theme).mica_bg;
        egui::Rgba::from(bg).to_array()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.exiting {
            return;
        }
        while let Ok(sig) = self.sig_rx.try_recv() {
            match sig {
                UiSignal::ShowPanelReady {
                    panel,
                    terminal_hwnd,
                    snapshot,
                } => {
                    self.state.apply_snapshot(*snapshot, panel);
                    theme::apply_theme(ctx, self.state.config.ui.theme);
                    self.apply_panel_open(ctx, panel, terminal_hwnd);
                }
                UiSignal::PortsUpdated(ports) => self.state.apply_ports(ports),
                UiSignal::InstancesUpdated(instances) => self.state.apply_instances(instances),
                UiSignal::ParentClosed => {
                    self.exit_popup(ctx);
                    return;
                }
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            if self.prewarm {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.close_or_hide_popup(ctx);
            } else {
                self.exit_popup(ctx);
            }
            return;
        }

        if self.popup_hwnd == 0 {
            self.popup_hwnd = win32::current_thread_popup_hwnd();
        }

        let current_theme = if self.active_panel == PopupPanel::Settings {
            self.state.settings.draft.ui.theme
        } else {
            self.state.config.ui.theme
        };
        if !self.dwm_applied && self.popup_hwnd != 0 {
            self.dwm_applied = true;
            self.last_dwm_theme = current_theme;
            win32::apply_dwm_window_theme(self.popup_hwnd, is_dark_theme(current_theme));
        } else if current_theme != self.last_dwm_theme {
            self.last_dwm_theme = current_theme;
            win32::apply_dwm_window_theme(self.popup_hwnd, is_dark_theme(current_theme));
        }

        if self.hidden_idle {
            let p = theme::palette(current_theme);
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(p.mica_bg))
                .show(ctx, |_| {});
            if self.initial_hide_pending {
                self.initial_hide_pending = false;
                win32::hide_hwnd(self.popup_hwnd);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            return;
        }

        if self.pending_reveal_frames > 0 {
            self.pending_reveal_frames -= 1;
            if self.pending_reveal_frames == 0 {
                win32::center_hwnd_on_target_monitor(
                    self.popup_hwnd,
                    self.terminal_hwnd,
                    self.active_panel.size(),
                );
                win32::set_window_cloaked(self.popup_hwnd, false);
                if !win32::is_foreground_hwnd(self.popup_hwnd) {
                    win32::force_foreground_hwnd(self.popup_hwnd);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            } else {
                ctx.request_repaint();
            }
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.close_or_hide_popup(ctx);
            return;
        }

        let action = match self.active_panel {
            PopupPanel::Connect => render_connect_panel(ctx, &mut self.state, &self.bridge),
            PopupPanel::QuickCmds => render_quick_cmds_panel(ctx, &mut self.state, &self.bridge),
            PopupPanel::Settings => render_settings_panel(ctx, &mut self.state, &self.bridge),
        };

        match action {
            PanelAction::None => {}
            PanelAction::Close => self.close_or_hide_popup(ctx),
            PanelAction::SwitchPanel(next) => {
                let hwnd = self.terminal_hwnd;
                self.switch_panel_in_app(ctx, next, hwnd);
            }
        }
    }
}
