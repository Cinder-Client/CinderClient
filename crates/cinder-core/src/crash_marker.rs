//! crash markers. a file sits in my folder while a risky patch is live and goes on a
//! clean exit. one abrupt end gets forgiven, the second in a row switches the feature
//! off. windows ending the session counts as clean, a hidden window catches that.
//! the marker gets touched every 30s, so a session that ran 10 min before dying
//! (discord's updater, sleep, task manager hours later) doesn't count at all: the
//! guard is for crashing on every start

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW, SetTimer, MSG,
    WM_ENDSESSION, WM_QUERYENDSESSION, WM_TIMER, WNDCLASSW,
};

/// abrupt ends in a row that switch a feature off
pub(crate) const LIMIT: u32 = 2;

/// a session that lived this long before an abrupt end wasn't a start-up crash
pub(crate) const SETTLED: Duration = Duration::from_secs(10 * 60);
/// how often live markers get touched
const BEAT_MS: u32 = 30_000;

/// markers put down this session, for the heartbeat
static LIVE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// abrupt ends in a row so far, the last session counts if its marker is still there
/// and it died young
pub(crate) fn abrupt_ends(marker: &Path) -> u32 {
    let Ok(s) = std::fs::read_to_string(marker) else {
        return 0;
    };
    if let Some(lived) = lived(marker, &s) {
        if lived >= SETTLED {
            let name = marker.file_name().unwrap_or_default().to_string_lossy();
            log::info!(
                "crash markers: {name}: Discord ended without closing after {} min, not counted (no start-up crash)",
                lived.as_secs() / 60
            );
            return 0;
        }
    }
    parse(&s).saturating_add(1)
}

/// start time from the marker, last sign of life from its modified time
fn lived(marker: &Path, s: &str) -> Option<Duration> {
    let start: u64 = s.split_whitespace().nth(2)?.parse().ok()?;
    let last = std::fs::metadata(marker).ok()?.modified().ok()?;
    let last = last.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Duration::from_secs(last.saturating_sub(start)))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "pid abrupt start", older markers are "pid abrupt" or just "pid"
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
    let _ = std::fs::write(
        marker,
        format!("{} {abrupt} {}", std::process::id(), now_secs()),
    );
    if let Ok(mut live) = LIVE.lock() {
        live.push(marker.to_path_buf());
    }
    marker.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// touches the markers still there. never creates one, a clean exit removed it
fn beat() {
    let Ok(live) = LIVE.lock() else { return };
    for m in live.iter() {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(m) {
            let _ = f.set_modified(SystemTime::now());
        }
    }
}

/// a toast when a guard switched something off at start, so it doesn't just vanish
pub(crate) fn tell_if_switched_off() {
    let side = crate::sidebar::startup_state() == crate::sidebar::SidebarState::AutoDisabled;
    let draw = crate::overlay::auto_disabled();
    if !side && !draw {
        return;
    }
    let what = match (side, draw) {
        (true, true) => "its section and pages in Discord's settings",
        (true, false) => "its section in Discord's settings",
        _ => "its pages in Discord's settings",
    };
    let text = format!(
        "Discord crashed twice right after starting, so Cinder switched off {what}. Press {} in Discord and switch them back on under About > Inside Discord.",
        crate::ui::HOTKEY_LABEL
    );
    if let Err(e) = crate::notify::from_cinder("Cinder switched something off", &text) {
        log::warn!("crash markers: no notification ({e})");
    }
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
    beat();
    if SetTimer(hwnd, 1, BEAT_MS, None) == 0 {
        log::warn!("crash markers: no heartbeat, abrupt ends all count");
    }
    let mut m: MSG = std::mem::zeroed();
    while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
        DispatchMessageW(&m);
    }
}

unsafe extern "system" fn session_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_QUERYENDSESSION => 1,
        WM_TIMER => {
            beat();
            0
        }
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
        std::fs::write(&m, "1234 1").unwrap();
        assert_eq!(abrupt_ends(&m), 2, "marker without a start time");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_long_session_that_died_doesnt_count() {
        let dir = std::env::temp_dir().join(format!("cinder-marker-long-{}", std::process::id()));
        let m = dir.join("y-pending");
        let w = put(&m, 1);
        let start: u64 = std::fs::read_to_string(&m)
            .unwrap()
            .split_whitespace()
            .nth(2)
            .unwrap()
            .parse()
            .unwrap();
        let at = |secs: u64| {
            let f = std::fs::OpenOptions::new().write(true).open(&m).unwrap();
            f.set_modified(UNIX_EPOCH + Duration::from_secs(start + secs))
                .unwrap();
        };
        at(60);
        assert_eq!(abrupt_ends(&m), LIMIT, "died a minute in, counts");
        at(SETTLED.as_secs() - 1);
        assert_eq!(abrupt_ends(&m), LIMIT, "just under the limit still counts");
        at(SETTLED.as_secs() + 5);
        assert_eq!(abrupt_ends(&m), 0, "lived past the limit, updater or sleep");
        beat();
        assert_eq!(abrupt_ends(&m), LIMIT, "the heartbeat moves it back to now");
        remove(&w);
        beat();
        assert!(
            !m.exists(),
            "the heartbeat never brings a removed marker back"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
