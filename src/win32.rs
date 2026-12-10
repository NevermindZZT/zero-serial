//! Platform helpers for Windows Terminal multi-monitor placement, foreground handoff,
//! DWM WinUI window styling, and IME control.

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;

    type Hwnd = *mut c_void;
    type Hmonitor = *mut c_void;
    type Hmodule = *mut c_void;
    type Himc = *mut c_void;
    type Dword = u32;
    type Bool = i32;

    const ASFW_ANY: Dword = 0xFFFF_FFFF;
    const SW_SHOW: i32 = 5;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    const HWND_TOPMOST: isize = -1;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const MONITOR_DEFAULTTONEAREST: Dword = 2;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct MonitorInfo {
        cb_size: Dword,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: Dword,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> Hwnd;
        fn SetForegroundWindow(hwnd: Hwnd) -> Bool;
        fn BringWindowToTop(hwnd: Hwnd) -> Bool;
        fn ShowWindow(hwnd: Hwnd, n_cmd_show: i32) -> Bool;
        fn SetWindowPos(
            hwnd: Hwnd,
            hwnd_insert_after: Hwnd,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> Bool;
        fn AllowSetForegroundWindow(process_id: Dword) -> Bool;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut Dword) -> Dword;
        fn AttachThreadInput(id_attach: Dword, id_attach_to: Dword, attach: Bool) -> Bool;
        fn EnumThreadWindows(
            thread_id: Dword,
            lp_fn: extern "system" fn(Hwnd, isize) -> Bool,
            l_param: isize,
        ) -> Bool;
        fn IsWindow(hwnd: Hwnd) -> Bool;
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowRect(hwnd: Hwnd, lp_rect: *mut Rect) -> Bool;
        fn GetCursorPos(lp_point: *mut Point) -> Bool;
        fn MonitorFromWindow(hwnd: Hwnd, dw_flags: Dword) -> Hmonitor;
        fn MonitorFromPoint(pt: Point, dw_flags: Dword) -> Hmonitor;
        fn GetMonitorInfoW(h_monitor: Hmonitor, lpmi: *mut MonitorInfo) -> Bool;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleWindow() -> Hwnd;
        fn GetCurrentThreadId() -> Dword;
        fn GetModuleHandleA(lp_module_name: *const i8) -> Hmodule;
        fn LoadLibraryA(lp_lib_file_name: *const i8) -> Hmodule;
        fn GetProcAddress(h_module: Hmodule, lp_proc_name: *const i8) -> *const c_void;
    }

    #[link(name = "imm32")]
    extern "system" {
        fn ImmGetContext(hwnd: Hwnd) -> Himc;
        fn ImmReleaseContext(hwnd: Hwnd, himc: Himc) -> Bool;
        fn ImmGetOpenStatus(himc: Himc) -> Bool;
        fn ImmSetOpenStatus(himc: Himc, open: Bool) -> Bool;
    }

    extern "system" fn collect_first_hwnd(hwnd: Hwnd, l_param: isize) -> Bool {
        if l_param != 0 {
            let slot = unsafe { &mut *(l_param as *mut isize) };
            if *slot == 0 {
                *slot = hwnd as isize;
                return 0;
            }
        }
        1
    }

    extern "system" fn collect_titled_hwnd(hwnd: Hwnd, l_param: isize) -> Bool {
        if l_param != 0 {
            let mut buf = [0u16; 128];
            let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]);
                if title.starts_with("zero-serial") {
                    let slot = unsafe { &mut *(l_param as *mut isize) };
                    *slot = hwnd as isize;
                    return 0;
                }
            }
        }
        1
    }

    pub fn current_thread_popup_hwnd() -> isize {
        unsafe {
            let cur_tid = GetCurrentThreadId();
            let mut hwnd_val: isize = 0;
            let _ = EnumThreadWindows(
                cur_tid,
                collect_titled_hwnd,
                (&mut hwnd_val as *mut isize) as isize,
            );
            if hwnd_val != 0 {
                return hwnd_val;
            }
            let _ = EnumThreadWindows(
                cur_tid,
                collect_first_hwnd,
                (&mut hwnd_val as *mut isize) as isize,
            );
            hwnd_val
        }
    }

    pub fn capture_terminal_hwnd() -> isize {
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_null() {
                return fg as isize;
            }
            GetConsoleWindow() as isize
        }
    }

    pub fn primary_screen_size() -> Option<(f32, f32)> {
        unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            if w > 0 && h > 0 {
                Some((w as f32, h as f32))
            } else {
                None
            }
        }
    }

    fn dpi_scale_for_window(hwnd: Hwnd) -> f32 {
        if hwnd.is_null() {
            return 1.0;
        }
        unsafe {
            let user32 = GetModuleHandleA(b"user32.dll\0".as_ptr().cast());
            if user32.is_null() {
                return 1.0;
            }
            let proc = GetProcAddress(user32, b"GetDpiForWindow\0".as_ptr().cast());
            if proc.is_null() {
                return 1.0;
            }
            let func: extern "system" fn(Hwnd) -> u32 = std::mem::transmute(proc);
            let dpi = func(hwnd);
            if dpi >= 48 {
                dpi as f32 / 96.0
            } else {
                1.0
            }
        }
    }

    fn resolve_target_rects(terminal_hwnd: isize) -> Option<(Rect, Option<Rect>, f32)> {
        unsafe {
            let target = if terminal_hwnd != 0 && IsWindow(terminal_hwnd as Hwnd) != 0 {
                terminal_hwnd as Hwnd
            } else {
                let fg = GetForegroundWindow();
                if !fg.is_null() && IsWindow(fg) != 0 {
                    fg
                } else {
                    std::ptr::null_mut()
                }
            };

            let mut target_rect = None;
            let monitor = if !target.is_null() {
                let mut r = Rect::default();
                if GetWindowRect(target, &mut r) != 0 && r.right > r.left && r.bottom > r.top {
                    target_rect = Some(r);
                }
                MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST)
            } else {
                let mut pt = Point::default();
                let _ = GetCursorPos(&mut pt);
                MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
            };

            if monitor.is_null() {
                return None;
            }

            let mut mi = MonitorInfo {
                cb_size: std::mem::size_of::<MonitorInfo>() as Dword,
                rc_monitor: Rect::default(),
                rc_work: Rect::default(),
                dw_flags: 0,
            };
            if GetMonitorInfoW(monitor, &mut mi) == 0 {
                return None;
            }
            let scale = dpi_scale_for_window(target);
            Some((mi.rc_work, target_rect, scale))
        }
    }

    fn centered_physical_origin(
        work: Rect,
        anchor: Option<Rect>,
        win_w: i32,
        win_h: i32,
    ) -> (i32, i32) {
        let (cx, cy) = match anchor {
            Some(a) => ((a.left + a.right) / 2, (a.top + a.bottom) / 2),
            None => ((work.left + work.right) / 2, (work.top + work.bottom) / 2),
        };
        let min_x = work.left;
        let max_x = (work.right - win_w).max(work.left);
        let min_y = work.top;
        let max_y = (work.bottom - win_h).max(work.top);
        let x = (cx - win_w / 2).clamp(min_x, max_x);
        let y = (cy - win_h / 2).clamp(min_y, max_y);
        (x, y)
    }

    /// Computes initial logical outer position centered on the target terminal's monitor.
    pub fn initial_logical_position(
        terminal_hwnd: isize,
        logical_size: [f32; 2],
    ) -> Option<[f32; 2]> {
        let (work, anchor, scale) = resolve_target_rects(terminal_hwnd)?;
        let win_w = (logical_size[0] * scale).round() as i32;
        let win_h = (logical_size[1] * scale).round() as i32;
        let (px, py) = centered_physical_origin(work, anchor, win_w, win_h);
        Some([px as f32 / scale, py as f32 / scale])
    }

    /// Moves `popup_hwnd` in physical screen coordinates onto the same monitor as
    /// `terminal_hwnd`, centered over the terminal window (clamped to that monitor's work area).
    pub fn center_hwnd_on_target_monitor(
        popup_hwnd_val: isize,
        terminal_hwnd: isize,
        logical_size: [f32; 2],
    ) {
        let popup_hwnd = if popup_hwnd_val != 0 {
            popup_hwnd_val as Hwnd
        } else {
            let resolved = current_thread_popup_hwnd();
            if resolved == 0 {
                return;
            }
            resolved as Hwnd
        };
        unsafe {
            if IsWindow(popup_hwnd) == 0 {
                return;
            }
            let Some((work, anchor, target_scale)) = resolve_target_rects(terminal_hwnd) else {
                return;
            };
            let mut popup_rect = Rect::default();
            let (win_w, win_h) = if GetWindowRect(popup_hwnd, &mut popup_rect) != 0
                && popup_rect.right > popup_rect.left
                && popup_rect.bottom > popup_rect.top
            {
                (
                    popup_rect.right - popup_rect.left,
                    popup_rect.bottom - popup_rect.top,
                )
            } else {
                (
                    (logical_size[0] * target_scale).round() as i32,
                    (logical_size[1] * target_scale).round() as i32,
                )
            };
            let (x, y) = centered_physical_origin(work, anchor, win_w, win_h);
            let _ = SetWindowPos(
                popup_hwnd,
                HWND_TOPMOST as Hwnd,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
    }

    /// Applies Windows 11 DWM dark/light titlebar and rounded corners when available.
    pub fn apply_dwm_window_theme(popup_hwnd_val: isize, dark: bool) {
        let hwnd = if popup_hwnd_val != 0 {
            popup_hwnd_val as Hwnd
        } else {
            let resolved = current_thread_popup_hwnd();
            if resolved == 0 {
                return;
            }
            resolved as Hwnd
        };
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
            let mut dwmapi = GetModuleHandleA(b"dwmapi.dll\0".as_ptr().cast());
            if dwmapi.is_null() {
                dwmapi = LoadLibraryA(b"dwmapi.dll\0".as_ptr().cast());
            }
            if dwmapi.is_null() {
                return;
            }
            let proc = GetProcAddress(dwmapi, b"DwmSetWindowAttribute\0".as_ptr().cast());
            if proc.is_null() {
                return;
            }
            let set_attr: extern "system" fn(Hwnd, Dword, *const c_void, Dword) -> i32 =
                std::mem::transmute(proc);

            let use_dark: Bool = if dark { 1 } else { 0 };
            // DWMWA_USE_IMMERSIVE_DARK_MODE (20, and 19 on earlier Win10 builds)
            let _ = set_attr(
                hwnd,
                20,
                (&use_dark as *const Bool).cast(),
                std::mem::size_of::<Bool>() as Dword,
            );
            let _ = set_attr(
                hwnd,
                19,
                (&use_dark as *const Bool).cast(),
                std::mem::size_of::<Bool>() as Dword,
            );
            // DWMWA_WINDOW_CORNER_PREFERENCE (33) -> DWMWCP_ROUND (2)
            let round: u32 = 2;
            let _ = set_attr(
                hwnd,
                33,
                (&round as *const u32).cast(),
                std::mem::size_of::<u32>() as Dword,
            );
        }
    }

    pub fn allow_set_foreground() {
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }
    }

    pub fn allow_set_foreground_pid(pid: u32) {
        unsafe {
            let _ = AllowSetForegroundWindow(pid);
        }
    }

    pub fn restore_focus_hwnd(hwnd_val: isize) {
        if hwnd_val == 0 {
            return;
        }
        unsafe {
            let hwnd = hwnd_val as Hwnd;
            if IsWindow(hwnd) == 0 {
                return;
            }
            let fg = GetForegroundWindow();
            let cur_tid = GetCurrentThreadId();
            let target_tid = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
            let fg_tid = if !fg.is_null() {
                GetWindowThreadProcessId(fg, std::ptr::null_mut())
            } else {
                0
            };
            if fg_tid != 0 && fg_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, fg_tid, 1);
            }
            if target_tid != 0 && target_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, target_tid, 1);
            }
            let _ = SetForegroundWindow(hwnd);
            if target_tid != 0 && target_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, target_tid, 0);
            }
            if fg_tid != 0 && fg_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, fg_tid, 0);
            }
        }
    }

    pub fn force_foreground_hwnd(hwnd_val: isize) {
        let hwnd = if hwnd_val != 0 {
            hwnd_val as Hwnd
        } else {
            let resolved = current_thread_popup_hwnd();
            if resolved == 0 {
                return;
            }
            resolved as Hwnd
        };
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
            let cur_tid = GetCurrentThreadId();
            let fg = GetForegroundWindow();
            let fg_tid = if !fg.is_null() && fg != hwnd {
                GetWindowThreadProcessId(fg, std::ptr::null_mut())
            } else {
                0
            };
            if fg_tid != 0 && fg_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, fg_tid, 1);
            }
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST as Hwnd,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if fg_tid != 0 && fg_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, fg_tid, 0);
            }
        }
    }

    pub struct ImeDisableGuard {
        hwnd: isize,
        was_open: bool,
    }

    impl ImeDisableGuard {
        pub fn enter() -> Option<Self> {
            unsafe {
                let hwnd = GetConsoleWindow();
                if hwnd.is_null() {
                    return None;
                }
                let ctx = ImmGetContext(hwnd);
                if ctx.is_null() {
                    return None;
                }
                let was_open = ImmGetOpenStatus(ctx) != 0;
                if was_open {
                    let _ = ImmSetOpenStatus(ctx, 0);
                }
                let _ = ImmReleaseContext(hwnd, ctx);
                Some(Self {
                    hwnd: hwnd as isize,
                    was_open,
                })
            }
        }
    }

    impl Drop for ImeDisableGuard {
        fn drop(&mut self) {
            if !self.was_open || self.hwnd == 0 {
                return;
            }
            unsafe {
                let hwnd = self.hwnd as Hwnd;
                let ctx = ImmGetContext(hwnd);
                if !ctx.is_null() {
                    let _ = ImmSetOpenStatus(ctx, 1);
                    let _ = ImmReleaseContext(hwnd, ctx);
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    pub fn current_thread_popup_hwnd() -> isize {
        0
    }
    pub fn capture_terminal_hwnd() -> isize {
        0
    }
    pub fn primary_screen_size() -> Option<(f32, f32)> {
        None
    }
    pub fn initial_logical_position(
        _terminal_hwnd: isize,
        _logical_size: [f32; 2],
    ) -> Option<[f32; 2]> {
        None
    }
    pub fn center_hwnd_on_target_monitor(
        _popup_hwnd: isize,
        _terminal_hwnd: isize,
        _logical_size: [f32; 2],
    ) {
    }
    pub fn apply_dwm_window_theme(_popup_hwnd: isize, _dark: bool) {}
    pub fn allow_set_foreground() {}
    pub fn allow_set_foreground_pid(_pid: u32) {}
    pub fn restore_focus_hwnd(_hwnd_val: isize) {}
    pub fn force_foreground_hwnd(_hwnd_val: isize) {}
    pub struct ImeDisableGuard;
    impl ImeDisableGuard {
        pub fn enter() -> Option<Self> {
            None
        }
    }
}

pub use imp::{
    allow_set_foreground, allow_set_foreground_pid, apply_dwm_window_theme, capture_terminal_hwnd,
    center_hwnd_on_target_monitor, current_thread_popup_hwnd, force_foreground_hwnd,
    initial_logical_position, primary_screen_size, restore_focus_hwnd, ImeDisableGuard,
};
