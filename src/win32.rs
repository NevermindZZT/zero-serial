//! Platform helpers for Windows Terminal multi-monitor placement, foreground handoff,
//! DWM WinUI window styling, and IME control.

#[derive(Debug, Clone)]
pub struct OsProcessInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortOpenDiagnosis {
    NotFound(u32),
    BusyOrAccessDenied(u32),
    Other(u32),
}

#[cfg(target_os = "windows")]
mod imp {
    use super::{OsProcessInfo, PortOpenDiagnosis};
    use anyhow::{bail, Result};
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::atomic::{AtomicBool, Ordering};

    type Hwnd = *mut c_void;
    type Hmonitor = *mut c_void;
    type Hmodule = *mut c_void;
    type Himc = *mut c_void;
    type Dword = u32;
    type Bool = i32;

    const ASFW_ANY: Dword = 0xFFFF_FFFF;
    const SW_HIDE: i32 = 0;
    const SW_SHOW: i32 = 5;
    const SW_SHOWNA: i32 = 8;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    const HWND_TOPMOST: isize = -1;
    const SWP_ASYNCWINDOWPOS: u32 = 0x4000;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const MONITOR_DEFAULTTONEAREST: Dword = 2;
    const TH32CS_SNAPPROCESS: Dword = 0x0000_0002;
    const PROCESS_TERMINATE: Dword = 0x0001;
    const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
    const SYNCHRONIZE: Dword = 0x0010_0000;
    const STILL_ACTIVE: Dword = 259;
    const WAIT_INFINITE_2S: Dword = 2000;
    const INVALID_HANDLE: isize = -1;
    const STD_INPUT_HANDLE: Dword = (-10i32) as u32;
    const CTRL_CLOSE_EVENT: Dword = 2;
    const CTRL_LOGOFF_EVENT: Dword = 5;
    const CTRL_SHUTDOWN_EVENT: Dword = 6;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: Dword = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFO_CLASS: i32 = 9;

    static CONSOLE_CLOSE_REQUESTED: AtomicBool = AtomicBool::new(false);
    static CTRL_HANDLER_INSTALLED: AtomicBool = AtomicBool::new(false);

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

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: Dword,
        cnt_usage: Dword,
        th32_process_id: Dword,
        th32_default_heap_id: usize,
        th32_module_id: Dword,
        cnt_threads: Dword,
        th32_parent_process_id: Dword,
        pc_pri_class_base: i32,
        dw_flags: Dword,
        sz_exe_file: [u16; 260],
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: Dword,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: Dword,
        affinity: usize,
        priority_class: Dword,
        scheduling_class: Dword,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> Hwnd;
        fn SetForegroundWindow(hwnd: Hwnd) -> Bool;
        fn BringWindowToTop(hwnd: Hwnd) -> Bool;
        fn ShowWindow(hwnd: Hwnd, n_cmd_show: i32) -> Bool;
        fn ShowWindowAsync(hwnd: Hwnd, n_cmd_show: i32) -> Bool;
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
        fn CloseHandle(h_object: Hwnd) -> Bool;
        fn OpenProcess(
            dw_desired_access: Dword,
            b_inherit_handle: Bool,
            dw_process_id: Dword,
        ) -> Hwnd;
        fn TerminateProcess(h_process: Hwnd, u_exit_code: u32) -> Bool;
        fn GetExitCodeProcess(h_process: Hwnd, lp_exit_code: *mut Dword) -> Bool;
        fn WaitForSingleObject(h_handle: Hwnd, dw_milliseconds: Dword) -> Dword;
        fn CreateToolhelp32Snapshot(dw_flags: Dword, th32_process_id: Dword) -> Hwnd;
        fn Process32FirstW(h_snapshot: Hwnd, lppe: *mut ProcessEntry32W) -> Bool;
        fn Process32NextW(h_snapshot: Hwnd, lppe: *mut ProcessEntry32W) -> Bool;
        fn QueryFullProcessImageNameW(
            h_process: Hwnd,
            dw_flags: Dword,
            lp_exe_name: *mut u16,
            lpdw_size: *mut Dword,
        ) -> Bool;
        fn GetStdHandle(n_std_handle: Dword) -> Hwnd;
        fn GetConsoleMode(h_console_handle: Hwnd, lp_mode: *mut Dword) -> Bool;
        fn SetConsoleCtrlHandler(
            handler_routine: Option<extern "system" fn(Dword) -> Bool>,
            add: Bool,
        ) -> Bool;
        fn CreateJobObjectW(lp_job_attributes: *const c_void, lp_name: *const u16) -> Hwnd;
        fn SetInformationJobObject(
            h_job: Hwnd,
            job_object_info_class: i32,
            lp_job_object_info: *const c_void,
            cb_job_object_info_length: Dword,
        ) -> Bool;
        fn AssignProcessToJobObject(h_job: Hwnd, h_process: Hwnd) -> Bool;
        fn QueryDosDeviceW(
            lp_device_name: *const u16,
            lp_target_path: *mut u16,
            ucch_max: Dword,
        ) -> Dword;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: Dword,
            dw_share_mode: Dword,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: Dword,
            dw_flags_and_attributes: Dword,
            h_template_file: Hwnd,
        ) -> Hwnd;
        fn GetLastError() -> Dword;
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
                std::ptr::null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    type DwmSetAttrFn = extern "system" fn(Hwnd, Dword, *const c_void, Dword) -> i32;

    unsafe fn resolve_dwm_set_attr() -> Option<DwmSetAttrFn> {
        let mut dwmapi = GetModuleHandleA(b"dwmapi.dll\0".as_ptr().cast());
        if dwmapi.is_null() {
            dwmapi = LoadLibraryA(b"dwmapi.dll\0".as_ptr().cast());
        }
        if dwmapi.is_null() {
            return None;
        }
        let proc = GetProcAddress(dwmapi, b"DwmSetWindowAttribute\0".as_ptr().cast());
        if proc.is_null() {
            return None;
        }
        Some(std::mem::transmute::<*const c_void, DwmSetAttrFn>(proc))
    }

    /// Cloaks or uncloaks `hwnd_val` via DWM (`DWMWA_CLOAK`, attribute 13) so Windows skips
    /// compositing unpainted/resizing frames while `WS_VISIBLE` and OpenGL painting remain active.
    pub fn set_window_cloaked(hwnd_val: isize, cloaked: bool) {
        if hwnd_val == 0 {
            return;
        }
        unsafe {
            let hwnd = hwnd_val as Hwnd;
            if IsWindow(hwnd) == 0 {
                return;
            }
            if let Some(set_attr) = resolve_dwm_set_attr() {
                let val: Bool = if cloaked { 1 } else { 0 };
                let _ = set_attr(
                    hwnd,
                    13,
                    (&val as *const Bool).cast(),
                    std::mem::size_of::<Bool>() as Dword,
                );
            }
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
            let Some(set_attr) = resolve_dwm_set_attr() else {
                return;
            };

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

    pub fn hide_hwnd(hwnd_val: isize) {
        if hwnd_val == 0 {
            return;
        }
        unsafe {
            let hwnd = hwnd_val as Hwnd;
            if IsWindow(hwnd) != 0 {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    /// Cloaks a currently-hidden popup HWND, moves it onto `terminal_hwnd`'s monitor so the
    /// taskbar icon binds directly to that monitor, and wakes it via `SW_SHOWNA` so `WM_PAINT`
    /// & OpenGL buffer swaps complete invisibly before `set_window_cloaked(false)` reveals it.
    pub fn prepare_and_wake_popup_async(
        hwnd_val: isize,
        terminal_hwnd: isize,
        logical_size: [f32; 2],
    ) {
        if hwnd_val == 0 {
            return;
        }
        unsafe {
            let hwnd = hwnd_val as Hwnd;
            if IsWindow(hwnd) == 0 {
                return;
            }
            set_window_cloaked(hwnd_val, true);
            if let Some((work, anchor, scale)) = resolve_target_rects(terminal_hwnd) {
                let win_w = (logical_size[0] * scale).round() as i32;
                let win_h = (logical_size[1] * scale).round() as i32;
                let (x, y) = centered_physical_origin(work, anchor, win_w, win_h);
                let _ = SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    x,
                    y,
                    0,
                    0,
                    SWP_ASYNCWINDOWPOS | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let _ = ShowWindowAsync(hwnd, SW_SHOWNA);
        }
    }

    pub fn is_foreground_hwnd(hwnd_val: isize) -> bool {
        if hwnd_val == 0 {
            return false;
        }
        unsafe { GetForegroundWindow() == (hwnd_val as Hwnd) }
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

    extern "system" fn console_ctrl_handler(ctrl_type: Dword) -> Bool {
        if matches!(
            ctrl_type,
            CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
        ) {
            CONSOLE_CLOSE_REQUESTED.store(true, Ordering::SeqCst);
            return 1;
        }
        0
    }

    pub fn install_console_ctrl_handler() {
        CONSOLE_CLOSE_REQUESTED.store(false, Ordering::SeqCst);
        if !CTRL_HANDLER_INSTALLED.swap(true, Ordering::SeqCst) {
            unsafe {
                let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
            }
        }
    }

    pub fn is_console_close_requested() -> bool {
        CONSOLE_CLOSE_REQUESTED.load(Ordering::Acquire)
    }

    pub fn has_live_console() -> bool {
        unsafe {
            let stdin_h = GetStdHandle(STD_INPUT_HANDLE);
            if stdin_h.is_null() || stdin_h == (INVALID_HANDLE as Hwnd) {
                return false;
            }
            let mut mode: Dword = 0;
            GetConsoleMode(stdin_h, &mut mode) != 0
        }
    }

    pub fn current_parent_pid() -> u32 {
        let me = std::process::id();
        snapshot_processes()
            .into_iter()
            .find(|p| p.pid == me)
            .map(|p| p.parent_pid)
            .unwrap_or(0)
    }

    fn snapshot_processes() -> Vec<OsProcessInfo> {
        let mut out = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap == (INVALID_HANDLE as Hwnd) {
                return out;
            }
            let mut entry = ProcessEntry32W {
                dw_size: std::mem::size_of::<ProcessEntry32W>() as Dword,
                cnt_usage: 0,
                th32_process_id: 0,
                th32_default_heap_id: 0,
                th32_module_id: 0,
                cnt_threads: 0,
                th32_parent_process_id: 0,
                pc_pri_class_base: 0,
                dw_flags: 0,
                sz_exe_file: [0; 260],
            };
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let end = entry
                        .sz_exe_file
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.sz_exe_file.len());
                    let exe_name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
                    out.push(OsProcessInfo {
                        pid: entry.th32_process_id,
                        parent_pid: entry.th32_parent_process_id,
                        exe_name,
                    });
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        out
    }

    pub fn discover_zero_serial_processes() -> Vec<OsProcessInfo> {
        snapshot_processes()
            .into_iter()
            .filter(|p| p.exe_name.to_ascii_lowercase().starts_with("zero-serial"))
            .collect()
    }

    pub fn is_pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code: Dword = 0;
            let ok = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE;
            let _ = CloseHandle(h);
            ok
        }
    }

    pub fn process_image_path(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = [0u16; 512];
            let mut size = buf.len() as Dword;
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size) != 0;
            let _ = CloseHandle(h);
            if ok && size > 0 {
                Some(String::from_utf16_lossy(&buf[..size as usize]))
            } else {
                None
            }
        }
    }

    pub fn is_zero_serial_pid(pid: u32) -> bool {
        if !is_pid_alive(pid) {
            return false;
        }
        process_image_path(pid)
            .map(|p| p.to_ascii_lowercase().contains("zero-serial"))
            .unwrap_or(false)
    }

    pub fn terminate_zero_serial_pid(pid: u32) -> Result<()> {
        if pid == std::process::id() {
            bail!("refusing to terminate self");
        }
        if !is_zero_serial_pid(pid) {
            if discover_zero_serial_processes()
                .iter()
                .any(|p| p.pid == pid)
            {
                bail!("PID {pid} cannot be opened (already terminating in kernel / waiting on serial driver IRP)");
            }
            return Ok(());
        }
        unsafe {
            let h = OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,
                0,
                pid,
            );
            if h.is_null() {
                bail!("cannot open zero-serial process PID {pid}");
            }
            let term_ok = TerminateProcess(h, 1) != 0;
            if term_ok {
                let _ = WaitForSingleObject(h, WAIT_INFINITE_2S);
            }
            let _ = CloseHandle(h);
            if !term_ok {
                bail!("failed to terminate PID {pid}");
            }
        }
        Ok(())
    }

    pub fn is_dos_device_present(port_name: &str) -> bool {
        let stripped = port_name.trim().trim_start_matches(r"\\.\");
        if stripped.is_empty() {
            return false;
        }
        let wide: Vec<u16> = stripped.encode_utf16().chain(std::iter::once(0)).collect();
        let mut target = [0u16; 256];
        unsafe { QueryDosDeviceW(wide.as_ptr(), target.as_mut_ptr(), target.len() as Dword) != 0 }
    }

    pub fn diagnose_port_open_failure(port_name: &str) -> Option<PortOpenDiagnosis> {
        let stripped = port_name.trim().trim_start_matches(r"\\.\");
        if stripped.is_empty() {
            return Some(PortOpenDiagnosis::NotFound(2));
        }
        if !is_dos_device_present(stripped) {
            return Some(PortOpenDiagnosis::NotFound(2));
        }
        let unc = format!(r"\\.\{stripped}");
        let wide: Vec<u16> = unc.encode_utf16().chain(std::iter::once(0)).collect();
        const GENERIC_READ: Dword = 0x8000_0000;
        const GENERIC_WRITE: Dword = 0x4000_0000;
        const OPEN_EXISTING: Dword = 3;
        unsafe {
            let h = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            if !h.is_null() && h != (INVALID_HANDLE as Hwnd) {
                let _ = CloseHandle(h);
                return None;
            }
            let code = GetLastError();
            match code {
                5 | 32 => Some(PortOpenDiagnosis::BusyOrAccessDenied(code)),
                2 | 3 | 433 | 1167 => Some(PortOpenDiagnosis::NotFound(code)),
                other => Some(PortOpenDiagnosis::Other(other)),
            }
        }
    }

    pub struct ChildJobGuard {
        handle: isize,
    }

    impl ChildJobGuard {
        pub fn attach(child: &Child) -> Option<Self> {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info = JobObjectExtendedLimitInformation::default();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok_set = SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFO_CLASS,
                    (&info as *const JobObjectExtendedLimitInformation).cast(),
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as Dword,
                ) != 0;
                if !ok_set || AssignProcessToJobObject(job, child.as_raw_handle() as Hwnd) == 0 {
                    let _ = CloseHandle(job);
                    return None;
                }
                Some(Self {
                    handle: job as isize,
                })
            }
        }
    }

    impl Drop for ChildJobGuard {
        fn drop(&mut self) {
            if self.handle != 0 {
                unsafe {
                    let _ = CloseHandle(self.handle as Hwnd);
                }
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
    use super::{OsProcessInfo, PortOpenDiagnosis};
    use anyhow::Result;
    use std::process::Child;

    pub fn install_console_ctrl_handler() {}
    pub fn is_console_close_requested() -> bool {
        false
    }
    pub fn has_live_console() -> bool {
        true
    }
    pub fn current_parent_pid() -> u32 {
        0
    }
    pub fn discover_zero_serial_processes() -> Vec<OsProcessInfo> {
        Vec::new()
    }
    pub fn is_pid_alive(_pid: u32) -> bool {
        false
    }
    pub fn is_zero_serial_pid(_pid: u32) -> bool {
        false
    }
    pub fn terminate_zero_serial_pid(_pid: u32) -> Result<()> {
        Ok(())
    }
    pub fn is_dos_device_present(_port_name: &str) -> bool {
        true
    }
    pub fn diagnose_port_open_failure(_port_name: &str) -> Option<PortOpenDiagnosis> {
        None
    }
    pub struct ChildJobGuard;
    impl ChildJobGuard {
        pub fn attach(_child: &Child) -> Option<Self> {
            None
        }
    }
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
    pub fn set_window_cloaked(_hwnd_val: isize, _cloaked: bool) {}
    pub fn hide_hwnd(_hwnd_val: isize) {}
    pub fn prepare_and_wake_popup_async(
        _hwnd_val: isize,
        _terminal_hwnd: isize,
        _logical_size: [f32; 2],
    ) {
    }
    pub fn is_foreground_hwnd(_hwnd_val: isize) -> bool {
        false
    }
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
    center_hwnd_on_target_monitor, current_parent_pid, current_thread_popup_hwnd,
    diagnose_port_open_failure, discover_zero_serial_processes, force_foreground_hwnd,
    has_live_console, hide_hwnd, initial_logical_position, install_console_ctrl_handler,
    is_console_close_requested, is_dos_device_present, is_foreground_hwnd, is_pid_alive,
    is_zero_serial_pid, prepare_and_wake_popup_async, primary_screen_size, restore_focus_hwnd,
    set_window_cloaked, terminate_zero_serial_pid, ChildJobGuard, ImeDisableGuard,
};
