//! crash markers. a file sits in my folder while a risky patch is live and goes on a
//! clean exit. one abrupt end gets forgiven (pc shutdown, discord's updater, task
//! manager), the second in a row switches the feature off. windows ending the session
//! counts as clean, a hidden window catches that

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW, MSG,
    WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW,
};

/// abrupt ends in a row that switch a feature off
pub(crate) const LIMIT: u32 = 2;

/// abrupt ends in a row so far, the last session counts if its marker is still there
pub(crate) fn abrupt_ends(marker: &Path) -> u32 {
    match std::fs::read_to_string(marker) {
        Ok(s) => parse(&s).saturating_add(1),
        Err(_) => 0,
    }
}

/// "pid abrupt", older markers are just "pid"
fn parse(s: &str) -> u32 {
    s.split_whitespace()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// puts the marker down. returns its utf-16 path so exit can remove it without alloc
pub(crate) fn put(marker: &Path, abrupt: u32) -> Vec<u16> {
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(marker, format!("{} {abrupt}", std::process::id()));
    marker.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// no alloc, safe at process detach
pub(crate) fn remove(wide: &[u16]) {
    unsafe { windows_sys::Win32::Storage::FileSystem::DeleteFileW(wide.as_ptr()) };
}

/// shutdown/logoff kills discord with no process detach, so drop the markers there
pub(crate) fn watch_session_end() {
    let spawned = std::thread::Builder::new()
        .name("cinder-session".into())
        .spawn(|| unsafe { session_window() });
    if let Err(e) = spawned {
        log::warn!("crash markers: no shutdown watch ({e})");
    }
}

unsafe fn session_window() {
    let class: Vec<u16> = "CinderSessionEnd\0".encode_utf16().collect();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(session_proc),
        lpszClassName: class.as_ptr(),
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc);
    // top level and never shown. message-only windows miss the session broadcast
    let hwnd = CreateWindowExW(
        0,
        class.as_ptr(),
        class.as_ptr(),
        0,
        0,
        0,
        0,
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null(),
    );
    if hwnd.is_null() {
        log::warn!("crash markers: no shutdown watch (window not created)");
        return;
    }
    let mut m: MSG = std::mem::zeroed();
    while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
        DispatchMessageW(&m);
    }
}

unsafe extern "system" fn session_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            if w != 0 {
                crate::sidebar::on_exit();
                crate::overlay::on_exit();
                crate::sounds::on_exit();
            }
            0
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abrupt_ends_count_up_and_reset() {
        let dir = std::env::temp_dir().join(format!("cinder-marker-{}", std::process::id()));
        let m = dir.join("x-pending");
        let _ = std::fs::remove_file(&m);
        assert_eq!(abrupt_ends(&m), 0, "clean last time");
        let w = put(&m, 0);
        assert_eq!(abrupt_ends(&m), 1, "one abrupt end");
        put(&m, 1);
        assert_eq!(abrupt_ends(&m), LIMIT, "two in a row");
        remove(&w);
        assert_eq!(abrupt_ends(&m), 0, "clean exit resets");
        std::fs::write(&m, "1234").unwrap();
        assert_eq!(abrupt_ends(&m), 1, "old marker format");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
