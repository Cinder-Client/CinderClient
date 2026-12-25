//! after a restart, brings the new discord to the front once its window is up

use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindow,
    GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SetForegroundWindow, ShowWindow, GWL_EXSTYLE, GW_OWNER, SW_RESTORE,
    WS_EX_TOOLWINDOW,
};

/// lets it come forward by itself too, if it asks
pub fn allow(pid: u32) {
    unsafe { AllowSetForegroundWindow(pid) };
}

/// waits up to `wait` for `pid`'s main window, then puts it in front
pub fn bring_to_front(pid: u32, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        let (titled, untitled) = main_window(pid);
        let late = Instant::now() >= deadline;
        // it has an untitled window too, the titled one is the real one
        match titled.or(untitled.filter(|_| late)) {
            Some(h) => return focus(h),
            None if late => return false,
            None => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// (titled, untitled) top-level windows of `pid`
fn main_window(pid: u32) -> (Option<HWND>, Option<HWND>) {
    struct Find {
        pid: u32,
        titled: HWND,
        untitled: HWND,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        // Safety: l is the &mut Find below, alive for the whole EnumWindows call
        let f = unsafe { &mut *(l as *mut Find) };
        let mut owner_pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, &mut owner_pid) };
        if owner_pid != f.pid || unsafe { IsWindowVisible(h) } == 0 {
            return 1;
        }
        let owned = unsafe { !GetWindow(h, GW_OWNER).is_null() };
        let tool = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32 & WS_EX_TOOLWINDOW != 0;
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe { GetWindowRect(h, &mut r) };
        let sized = r.right - r.left > 100 && r.bottom - r.top > 100;
        if owned || tool || !sized {
            return 1;
        }
        if unsafe { GetWindowTextLengthW(h) } > 0 {
            f.titled = h;
            return 0;
        }
        if f.untitled.is_null() {
            f.untitled = h;
        }
        1
    }
    let mut f = Find {
        pid,
        titled: std::ptr::null_mut(),
        untitled: std::ptr::null_mut(),
    };
    unsafe { EnumWindows(Some(each), &mut f as *mut Find as LPARAM) };
    let some = |h: HWND| (!h.is_null()).then_some(h);
    (some(f.titled), some(f.untitled))
}

/// windows only lets the app in front hand the front over, so borrow its input queue
fn focus(h: HWND) -> bool {
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        let fg = GetForegroundWindow();
        let fg_thread = if fg.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        };
        let me = GetCurrentThreadId();
        let attached =
            fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, 1) != 0;
        BringWindowToTop(h);
        let ok = SetForegroundWindow(h) != 0;
        if attached {
            AttachThreadInput(me, fg_thread, 0);
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_window_for_a_pid_that_isnt_there() {
        assert_eq!(main_window(u32::MAX - 3), (None, None));
        assert!(!bring_to_front(u32::MAX - 3, Duration::ZERO));
    }
}
