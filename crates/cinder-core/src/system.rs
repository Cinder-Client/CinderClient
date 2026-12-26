//! what's going on with the pc, for plugins: a fullscreen app in front, apps running by
//! name, the local clock. answers only, nothing gets listed or kept

use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime, GetTickCount};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible,
};

pub(crate) const MAX_APPS: usize = 20;
const MAX_APP_NAME: usize = 64;
/// the desktop and taskbar cover the screen too
const SHELL: [&str; 3] = ["Progman", "WorkerW", "Shell_TrayWnd"];

/// another program's window fills its screen in front: a game, a video, a presentation.
/// discord's own fullscreen doesn't count
pub(crate) fn fullscreen_app() -> bool {
    unsafe {
        let w = GetForegroundWindow();
        if w.is_null() {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid);
        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }
        let mut state = 0;
        if SHQueryUserNotificationState(&mut state) == 0
            && matches!(
                state,
                QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
            )
        {
            return true;
        }
        covers_screen(w)
    }
}

unsafe fn covers_screen(w: HWND) -> bool {
    if IsWindowVisible(w) == 0 || IsIconic(w) != 0 {
        return false;
    }
    let mut class = [0u16; 64];
    let n = GetClassNameW(w, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
    let class = String::from_utf16_lossy(&class[..n]);
    if SHELL.contains(&class.as_str()) {
        return false;
    }
    let mut r: RECT = std::mem::zeroed();
    if GetWindowRect(w, &mut r) == 0 {
        return false;
    }
    let m = MonitorFromWindow(w, MONITOR_DEFAULTTONULL);
    if m.is_null() {
        return false;
    }
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(m, &mut info) == 0 {
        return false;
    }
    let s = info.rcMonitor;
    r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom
}

/// "OBS64" or "obs64.exe" -> "obs64.exe"
fn exe_name(name: &str) -> Result<String, String> {
    let n = name.trim().to_lowercase();
    if n.is_empty() || n.len() > MAX_APP_NAME || n.contains(['/', '\\', ':']) {
        return Err(format!(
            "\"{name}\" isn't an app name like obs64.exe (no folders, up to {MAX_APP_NAME} characters)"
        ));
    }
    Ok(if n.ends_with(".exe") {
        n
    } else {
        format!("{n}.exe")
    })
}

/// which of `names` (exe names) are running right now, as they were given
pub(crate) fn running(names: &[String]) -> Result<Vec<String>, String> {
    if names.len() > MAX_APPS {
        return Err(format!("up to {MAX_APPS} apps at once"));
    }
    let wanted = names
        .iter()
        .map(|n| exe_name(n))
        .collect::<Result<Vec<_>, _>>()?;
    let open = running_exes()?;
    Ok(names
        .iter()
        .zip(&wanted)
        .filter(|(_, w)| open.contains(*w))
        .map(|(n, _)| n.clone())
        .collect())
}

fn running_exes() -> Result<std::collections::HashSet<String>, String> {
    let mut out = std::collections::HashSet::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err("can't see the running apps".into());
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            out.insert(String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase());
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    Ok(out)
}

/// seconds since the last key press or mouse move anywhere on the pc
pub(crate) fn idle_seconds() -> u32 {
    let mut i = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    if unsafe { GetLastInputInfo(&mut i) } == 0 {
        return 0;
    }
    // both wrap after 49 days, the difference doesn't
    unsafe { GetTickCount() }.wrapping_sub(i.dwTime) / 1000
}

/// the lock screen is up: windows runs logonui for it
pub(crate) fn screen_locked() -> bool {
    running_exes().is_ok_and(|open| open.contains("logonui.exe"))
}

/// days since 1970-01-01
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// minutes the local clock is ahead of utc, daylight saving included
pub(crate) fn utc_offset_minutes() -> i32 {
    let (l, u) = unsafe {
        let mut l = std::mem::zeroed();
        let mut u = std::mem::zeroed();
        GetLocalTime(&mut l);
        GetSystemTime(&mut u);
        (l, u)
    };
    let minutes = |t: &windows_sys::Win32::Foundation::SYSTEMTIME| {
        days(t.wYear as i64, t.wMonth as i64, t.wDay as i64) * 1440
            + t.wHour as i64 * 60
            + t.wMinute as i64
    };
    let diff = minutes(&l) - minutes(&u);
    // the two reads can straddle a minute; offsets are whole quarter hours
    ((diff as f64 / 15.0).round() * 15.0) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_names_and_the_clock() {
        assert_eq!(exe_name(" OBS64 ").unwrap(), "obs64.exe");
        assert_eq!(exe_name("Zoom.exe").unwrap(), "zoom.exe");
        for bad in ["", "c:\\x.exe", "a/b", &"x".repeat(70)] {
            assert!(exe_name(bad).is_err(), "{bad}");
        }
        assert_eq!(days(1970, 1, 1), 0);
        assert_eq!(days(2000, 3, 1), 11017);
        assert_eq!(days(2026, 12, 26) - days(2026, 12, 25), 1);
        let o = utc_offset_minutes();
        assert!((-14 * 60..=14 * 60).contains(&o) && o % 15 == 0, "{o}");
        // this test runs as some exe, cargo's test runner
        let me = std::env::current_exe().unwrap();
        let me = me.file_name().unwrap().to_string_lossy().to_string();
        let asked = vec![me.clone(), "surely-not-running-cinder.exe".to_string()];
        assert_eq!(running(&asked).unwrap(), vec![me]);
        assert!(running(&vec!["a.exe".to_string(); 21]).is_err());
        // the test runner has no window in front of its own
        let _ = fullscreen_app();
        assert!(idle_seconds() < 50 * 86_400);
        let _ = screen_locked();
    }
}
