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
) -> Result<()> {
    let bridge = IpcBridge::new(endpoint, session)?;
    let snapshot = bridge.fetch_snapshot()?;
    let lang = snapshot.config.ui.language;
    let initial_theme = snapshot.config.ui.theme;
    let initial_size = initial_panel.size();
    let min_size = initial_panel.min_size();
    let title = initial_panel.title(lang);

    let (sig_tx, sig_rx) = std_mpsc::channel();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(initial_size)
        .with_min_inner_size(min_size)
        .with_window_level(egui::WindowLevel::AlwaysOnTop)
        .with_active(true)
        .with_visible(true)
        .with_resizable(true)
        .with_icon(Arc::new(load_app_icon()));
    if let Some(pos) = centered_position(initial_size, terminal_hwnd) {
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
            bridge.start_panel_listener(cc.egui_ctx.clone(), sig_tx, popup_hwnd);
            win32::apply_dwm_window_theme(hwnd_val, is_dark_theme(initial_theme));
            win32::center_hwnd_on_target_monitor(hwnd_val, terminal_hwnd, initial_size);
            win32::force_foreground_hwnd(hwnd_val);
            let state = PopupPanelsState::from_snapshot(snapshot);
            Ok(Box::new(PopupApp {
                bridge,
                state,
                active_panel: initial_panel,
                popup_hwnd: hwnd_val,
                terminal_hwnd,
                last_dwm_theme: initial_theme,
                pending_foreground_frames: 4,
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
    pending_foreground_frames: u8,
    sig_rx: std_mpsc::Receiver<UiSignal>,
}

impl PopupApp {
    fn close_popup(&self, ctx: &egui::Context) {
        win32::restore_focus_hwnd(self.terminal_hwnd);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn switch_panel(&mut self, ctx: &egui::Context, panel: PopupPanel, terminal_hwnd: isize) {
        if terminal_hwnd != 0 {
            self.terminal_hwnd = terminal_hwnd;
        }
        if let Ok(snap) = self.bridge.fetch_snapshot() {
            self.state.apply_snapshot(snap, panel);
            theme::apply_theme(ctx, self.state.config.ui.theme);
        }
        let size = panel.size();
        let min_size = panel.min_size();
        let lang = self.state.config.ui.language;
        self.active_panel = panel;
        self.pending_foreground_frames = 4;
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(panel.title(lang).to_string()));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min_size.into()));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.into()));
        win32::center_hwnd_on_target_monitor(self.popup_hwnd, self.terminal_hwnd, size);
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        win32::force_foreground_hwnd(self.popup_hwnd);
    }
}

impl eframe::App for PopupApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(sig) = self.sig_rx.try_recv() {
            match sig {
                UiSignal::SwitchPanel {
                    panel,
                    terminal_hwnd,
                } => self.switch_panel(ctx, panel, terminal_hwnd),
                UiSignal::ParentClosed => {
                    self.close_popup(ctx);
                    return;
                }
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            win32::restore_focus_hwnd(self.terminal_hwnd);
            return;
        }

        let current_theme = if self.active_panel == PopupPanel::Settings {
            self.state.settings.draft.ui.theme
        } else {
            self.state.config.ui.theme
        };
        if current_theme != self.last_dwm_theme {
            self.last_dwm_theme = current_theme;
            win32::apply_dwm_window_theme(self.popup_hwnd, is_dark_theme(current_theme));
        }

        if self.pending_foreground_frames > 0 {
            self.pending_foreground_frames -= 1;
            if self.popup_hwnd == 0 {
                self.popup_hwnd = win32::current_thread_popup_hwnd();
            }
            win32::apply_dwm_window_theme(self.popup_hwnd, is_dark_theme(current_theme));
            win32::center_hwnd_on_target_monitor(
                self.popup_hwnd,
                self.terminal_hwnd,
                self.active_panel.size(),
            );
            win32::force_foreground_hwnd(self.popup_hwnd);
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.close_popup(ctx);
            return;
        }

        let action = match self.active_panel {
            PopupPanel::Connect => render_connect_panel(ctx, &mut self.state, &self.bridge),
            PopupPanel::QuickCmds => render_quick_cmds_panel(ctx, &mut self.state, &self.bridge),
            PopupPanel::Settings => render_settings_panel(ctx, &mut self.state, &self.bridge),
        };

        match action {
            PanelAction::None => {}
            PanelAction::Close => self.close_popup(ctx),
            PanelAction::SwitchPanel(next) => {
                let hwnd = self.terminal_hwnd;
                self.switch_panel(ctx, next, hwnd);
            }
        }
    }
}
