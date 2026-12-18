//! Detect a Phoenix instance that is already running.
//!
//! Phoenix is single-instance: a second launch hands itself off to the running
//! copy and exits within a second. If we inject into that second launch, Cinder
//! dies with it and the window the user sees has no Cinder in it. So the
//! launcher closes a running Phoenix first, then starts its own.

use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

/// A running `Discord.exe` that looks like Phoenix.
#[derive(Debug)]
pub struct RunningPhoenix {
    pub pid: u32,
}

/// Every live `Discord.exe` that is (or might be) Phoenix.
///
/// Skips processes with no threads: those are empty husks of an instance that
/// already died (one survived a hang earlier and blocked nothing but would
/// otherwise block every launch until a reboot).
pub fn running_phoenix(target: &Path) -> Vec<RunningPhoenix> {
    let mut found = Vec::new();
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return found;
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut ok = unsafe { Process32FirstW(snap, &mut entry) };
    while ok != 0 {
        let name = wide_to_string(&entry.szExeFile);
        if name.eq_ignore_ascii_case("Discord.exe") && entry.cntThreads > 0 {
            let path = image_path(entry.th32ProcessID);
            if looks_like_phoenix(path.as_deref(), target) {
                found.push(RunningPhoenix {
                    pid: entry.th32ProcessID,
                });
            }
        }
        ok = unsafe { Process32NextW(snap, &mut entry) };
    }
    unsafe { CloseHandle(snap) };
    found
}

/// Close every process in `pids` and wait for each to be gone (up to
/// `wait` each). Returns the ones still there. (Phoenix in the tray has no
/// window to ask politely, and quitting from the tray ends it just the same.)
pub fn end_processes(pids: &[u32], wait: Duration) -> Vec<u32> {
    let mut left = Vec::new();
    for &pid in pids {
        let h = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
        if h.is_null() {
            // Gone already, or not ours to end: checked again below.
            continue;
        }
        unsafe {
            TerminateProcess(h, 0);
            let ms = wait.as_millis().min(u32::MAX as u128) as u32;
            if WaitForSingleObject(h, ms) != 0 {
                left.push(pid);
            }
            CloseHandle(h);
        }
    }
    left
}

/// Close the running Phoenix (all of its processes) and wait until none is
/// left, so the new launch isn't handed off to it.
pub fn shut_down(running: &[RunningPhoenix], target: &Path) -> Result<(), String> {
    let pids: Vec<u32> = running.iter().map(|r| r.pid).collect();
    end_processes(&pids, Duration::from_secs(5));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = running_phoenix(target);
        let Some(first) = left.first() else {
            return Ok(());
        };
        if Instant::now() > deadline {
            return Err(format!(
                "Discord (pid {}) is still running. Quit it from the tray icon (Quit Discord), \
                 then run the launcher again.",
                first.pid
            ));
        }
        // A process that started meanwhile (Discord's updater) goes too.
        end_processes(&left.iter().map(|r| r.pid).collect::<Vec<_>>(), Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Cinder's "Discord didn't close normally" markers (in Cinder's folder
/// `root`) that a session in `pids` left: that session was closed on
/// purpose, by the launcher, so they're removed (otherwise Cinder would turn
/// its settings pages off as if Discord had crashed). Returns how many.
pub fn forget_crash_markers(root: &Path, pids: &[u32]) -> usize {
    let mut n = 0;
    for name in ["sidebar-pending", "overlay-pending"] {
        let m = root.join(name);
        let pid = std::fs::read_to_string(&m)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        if pid.is_some_and(|p| pids.contains(&p)) && std::fs::remove_file(&m).is_ok() {
            n += 1;
        }
    }
    n
}

/// Is a `Discord.exe` at `path` Phoenix (rather than the Electron client)?
///
/// - the exact target, or anything in a `phoenix-*` folder: yes;
/// - an unreadable path: assume yes. Phoenix has hidden its path from us before,
///   while the Electron client's has always been readable, so guessing "not
///   Phoenix" here is the guess that leads to a Cinder-less window.
fn looks_like_phoenix(path: Option<&Path>, target: &Path) -> bool {
    let Some(path) = path else { return true };
    if path.as_os_str().eq_ignore_ascii_case(target.as_os_str()) {
        return true;
    }
    path.parent()
        .and_then(Path::file_name)
        .map(|dir| {
            dir.to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("phoenix-")
        })
        .unwrap_or(false)
}

fn image_path(pid: u32) -> Option<PathBuf> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok =
        unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(h) };
    (ok != 0).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize])))
}

fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: &str = r"C:\Users\x\AppData\Local\Discord\phoenix-2.0.101321\Discord.exe";

    #[test]
    fn target_itself_is_phoenix() {
        assert!(looks_like_phoenix(
            Some(Path::new(TARGET)),
            Path::new(TARGET)
        ));
    }

    #[test]
    fn other_phoenix_version_is_phoenix() {
        let p = r"C:\Users\x\AppData\Local\Discord\Phoenix-2.0.99999\Discord.exe";
        assert!(looks_like_phoenix(Some(Path::new(p)), Path::new(TARGET)));
    }

    #[test]
    fn electron_client_is_not_phoenix() {
        let p = r"C:\Users\x\AppData\Local\Discord\app-1.0.9273\Discord.exe";
        assert!(!looks_like_phoenix(Some(Path::new(p)), Path::new(TARGET)));
    }

    #[test]
    fn unreadable_path_is_assumed_phoenix() {
        assert!(looks_like_phoenix(None, Path::new(TARGET)));
    }

    #[test]
    fn wide_to_string_stops_at_nul() {
        let w: Vec<u16> = "Discord.exe\0junk".encode_utf16().collect();
        assert_eq!(wide_to_string(&w), "Discord.exe");
    }

    #[test]
    fn a_process_is_ended_and_waited_for() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let left = end_processes(&[child.id()], Duration::from_secs(5));
        assert!(left.is_empty());
        assert!(child.try_wait().unwrap().is_some(), "it has exited");
    }

    #[test]
    fn only_the_closed_sessions_markers_are_forgotten() {
        let root = std::env::temp_dir().join(format!("cinder-markers-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("sidebar-pending"), "111").unwrap();
        std::fs::write(root.join("overlay-pending"), "222").unwrap();
        assert_eq!(forget_crash_markers(&root, &[111]), 1);
        assert!(!root.join("sidebar-pending").exists());
        // Another session's marker (a real crash) stays.
        assert!(root.join("overlay-pending").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_process_that_is_gone_is_fine() {
        assert!(end_processes(&[0xFFFF_FFF0], Duration::from_millis(10)).is_empty());
    }

    /// Live check against this machine; prints what it sees. Run with
    /// `cargo test -p cinder-launcher -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_scan_prints_running_phoenix() {
        let found = running_phoenix(Path::new(TARGET));
        println!("running Phoenix: {found:?}");
    }
}
