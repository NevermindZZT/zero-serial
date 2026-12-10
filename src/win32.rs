//! Platform helpers for Windows Terminal foreground handoff, popup topmost activation, and IME control.

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;

    type Hwnd = *mut c_void;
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
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleWindow() -> Hwnd;
        fn GetCurrentThreadId() -> Dword;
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
    allow_set_foreground, allow_set_foreground_pid, capture_terminal_hwnd,
    current_thread_popup_hwnd, force_foreground_hwnd, primary_screen_size, restore_focus_hwnd,
    ImeDisableGuard,
};
