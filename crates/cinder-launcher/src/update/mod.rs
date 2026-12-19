//! updates from cinderclient.xyz, every start before discord is launched
//!
//! 1. one /updates call with the injector's own version and the installed dll's
//! 2. newer injector: download, check, swap myself out, start the new one, exit. if the
//!    new one doesn't report back in time it gets swapped back out
//! 3. newer dll: downloaded now (discord still open), put in place once discord is
//!    closed. a loaded dll can't be overwritten but can be renamed, so that's the fallback
//!
//! anything failing here never stops discord from starting with what's installed.
//! plugins and everything in %LocalAppData%\Cinder are never touched

pub mod api;
mod http;
mod version;

use api::{Kind, Release, Status};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
pub use version::Version;

pub const DLL_NAME: &str = "cinder.dll";
const STATE: &str = "versions.json";
/// how long the new injector gets to say it started
const HANDOVER: Duration = Duration::from_secs(20);

pub fn injector_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is MAJOR.MINOR.PATCH")
}

/// my own dev builds (cargo's target folder) never update themselves
pub fn is_dev_build(exe: &Path) -> bool {
    let parts: Vec<String> = exe
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    parts
        .windows(2)
        .any(|w| w[0] == "target" && (w[1] == "release" || w[1] == "debug"))
}

fn base_url() -> String {
    // a local test server can stand in, http::Url still refuses plain http elsewhere
    std::env::var("CINDER_UPDATE_URL").unwrap_or_else(|_| api::BASE.to_string())
}

// installed dll version, kept next to the dll

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct State {
    dll: Option<String>,
}

fn read_state(dir: &Path) -> State {
    std::fs::read(dir.join(STATE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_state(dir: &Path, s: &State) -> std::io::Result<()> {
    let tmp = dir.join(format!("{STATE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(s).unwrap_or_default())?;
    std::fs::rename(tmp, dir.join(STATE))
}

pub fn installed_dll_version(dir: &Path) -> Option<Version> {
    if !dir.join(DLL_NAME).is_file() {
        return None;
    }
    read_state(dir).dll.as_deref().and_then(Version::parse)
}

/// leftovers from earlier updates, whatever is still in use just stays for next time
fn clean_up(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        let stale = name.starts_with("cinder.dll.old-")
            || name == "cinder.dll.new"
            || name.ends_with(".old.exe")
            || name.ends_with(".new.exe")
            || name.starts_with("update-ok-");
        if stale {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn print_changes(what: &str, from: Option<Version>, to: Version, status: &Status) {
    match from {
        Some(f) => println!("update : {what} {} -> {}", f.label(), to.label()),
        None => println!("update : {what} {}", to.label()),
    }
    for c in &status.changes {
        println!("         {}:", c.version);
        for line in c
            .changelog
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(12)
        {
            println!("           {line}");
        }
    }
}

/// a downloaded dll waiting for discord to close
pub struct PendingDll {
    pub version: Version,
    pub bytes: Vec<u8>,
}

/// checks, updates the injector if needed (that doesn't return when it works), and
/// downloads a newer dll. `fresh` = this run is the injector that was just updated,
/// it doesn't try to update itself again
pub fn check(dir: &Path, fresh: bool) -> Option<PendingDll> {
    clean_up(dir);
    let base = base_url();
    let mine = injector_version();
    let dll = installed_dll_version(dir);
    println!("update : checking for updates");
    let ups = match api::check(&base, Some(mine), dll) {
        Ok(u) => u,
        Err(e) => {
            println!("update : couldn't check ({e}), starting with what's installed");
            return None;
        }
    };

    if !fresh {
        if let Some((rel, v)) = ups.injector.newer_than(Some(mine)) {
            print_changes("injector", Some(mine), v, &ups.injector);
            if let Err(e) = update_injector(&base, rel) {
                println!("update : injector update failed: {e}");
                println!("update : carrying on with {}", mine.label());
            }
        }
    }

    let (rel, v) = ups.dll.newer_than(dll)?;
    print_changes("Cinder DLL", dll, v, &ups.dll);
    println!(
        "update : downloading {:.1} MB",
        rel.size as f64 / 1_048_576.0
    );
    match api::download(&base, rel, Kind::Dll) {
        Ok(bytes) => {
            println!("update : downloaded and verified");
            Some(PendingDll { version: v, bytes })
        }
        Err(e) => {
            println!("update : DLL download failed: {e}");
            None
        }
    }
}

/// puts the new dll in place: old one renamed out first, back again if anything fails
pub fn install_dll(dir: &Path, p: &PendingDll) -> Result<PathBuf, String> {
    let dll = dir.join(DLL_NAME);
    let new = dir.join("cinder.dll.new");
    std::fs::write(&new, &p.bytes).map_err(|e| format!("can't write the new DLL: {e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let old = dir.join(format!("cinder.dll.old-{stamp}"));
    let had_old = dll.exists();
    if had_old {
        // works even while a discord still has it loaded
        if let Err(e) = std::fs::rename(&dll, &old) {
            let _ = std::fs::remove_file(&new);
            return Err(format!("can't move the old DLL aside: {e}"));
        }
    }
    if let Err(e) = std::fs::rename(&new, &dll) {
        if had_old {
            let _ = std::fs::rename(&old, &dll);
        }
        let _ = std::fs::remove_file(&new);
        return Err(format!("can't put the new DLL in place: {e}"));
    }
    if had_old {
        // fails while loaded somewhere, clean_up gets it next time
        let _ = std::fs::remove_file(&old);
    }
    let state = State {
        dll: Some(p.version.to_string()),
    };
    write_state(dir, &state).map_err(|e| format!("can't save the DLL version: {e}"))?;
    Ok(dll)
}

// injector self update

fn marker(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("update-ok-{pid}"))
}

/// my arguments minus an old --updated-from
fn passed_on_args() -> Vec<OsString> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in std::env::args_os().skip(1) {
        if skip {
            skip = false;
            continue;
        }
        if a == "--updated-from" {
            skip = true;
            continue;
        }
        if a.to_string_lossy().starts_with("--updated-from=") {
            continue;
        }
        out.push(a);
    }
    out
}

struct Swap {
    exe: PathBuf,
    old: PathBuf,
}

impl Swap {
    /// new file in at my own path, me renamed to .old.exe
    fn put_in(exe: &Path, bytes: &[u8]) -> Result<Swap, String> {
        let dir = exe.parent().ok_or("no folder")?;
        let stem = exe
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "cinder-injector".into());
        let new = dir.join(format!("{stem}.new.exe"));
        let old = dir.join(format!("{stem}.old.exe"));
        std::fs::write(&new, bytes).map_err(|e| format!("can't write the new injector: {e}"))?;
        let _ = std::fs::remove_file(&old);
        // a running exe can be renamed, just not overwritten
        if let Err(e) = std::fs::rename(exe, &old) {
            let _ = std::fs::remove_file(&new);
            return Err(format!("can't move myself aside: {e}"));
        }
        if let Err(e) = std::fs::rename(&new, exe) {
            let _ = std::fs::rename(&old, exe);
            let _ = std::fs::remove_file(&new);
            return Err(format!("can't put the new injector in place: {e}"));
        }
        Ok(Swap {
            exe: exe.to_path_buf(),
            old,
        })
    }

    fn undo(&self) {
        let _ = std::fs::remove_file(&self.exe);
        let _ = std::fs::rename(&self.old, &self.exe);
    }
}

fn update_injector(base: &str, rel: &Release) -> Result<(), String> {
    println!(
        "update : downloading {:.1} MB",
        rel.size as f64 / 1_048_576.0
    );
    let bytes = api::download(base, rel, Kind::Exe)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("no folder")?.to_path_buf();
    let swap = Swap::put_in(&exe, &bytes)?;
    let me = std::process::id();
    let ok = marker(&dir, me);
    let _ = std::fs::remove_file(&ok);
    let mut child = match std::process::Command::new(&swap.exe)
        .args(passed_on_args())
        .arg("--updated-from")
        .arg(me.to_string())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            swap.undo();
            return Err(format!("can't start the new injector: {e}"));
        }
    };
    let deadline = Instant::now() + HANDOVER;
    while Instant::now() < deadline {
        if ok.exists() {
            println!("update : the new injector took over");
            std::process::exit(0);
        }
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    swap.undo();
    Err("the new injector didn't start, went back to this one".into())
}

/// first thing the new injector does: tell the old one it's alive, wait for it to go,
/// then its file can be deleted
pub fn finish_self_update(old_pid: u32) {
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    else {
        return;
    };
    let _ = std::fs::write(marker(&dir, old_pid), b"ok");
    wait_for_exit(old_pid, HANDOVER);
    let _ = std::fs::remove_file(marker(&dir, old_pid));
    clean_up(&dir);
    println!("update : now on injector {}", injector_version().label());
}

fn wait_for_exit(pid: u32, max: Duration) {
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return;
        }
        WaitForSingleObject(h, max.as_millis() as u32);
        windows_sys::Win32::Foundation::CloseHandle(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cinder-update-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn dev_builds_are_spotted() {
        assert!(is_dev_build(Path::new(
            r"C:\x\CinderClient\target\release\cinder-launcher.exe"
        )));
        assert!(is_dev_build(Path::new(r"C:\x\target\debug\deps\a.exe")));
        assert!(!is_dev_build(Path::new(
            r"C:\Users\a\AppData\Local\Programs\Cinder\cinder-injector.exe"
        )));
        assert!(!is_dev_build(Path::new(r"C:\target\cinder.exe")));
    }

    #[test]
    fn dll_installs_replace_and_remember_the_version() {
        let d = temp("dll");
        assert_eq!(installed_dll_version(&d), None, "nothing installed");
        let p = PendingDll {
            version: Version(0, 2, 0),
            bytes: b"new dll".to_vec(),
        };
        install_dll(&d, &p).unwrap();
        assert_eq!(std::fs::read(d.join(DLL_NAME)).unwrap(), b"new dll");
        assert_eq!(installed_dll_version(&d), Some(Version(0, 2, 0)));
        let p2 = PendingDll {
            version: Version(0, 2, 1),
            bytes: b"newer dll".to_vec(),
        };
        install_dll(&d, &p2).unwrap();
        assert_eq!(std::fs::read(d.join(DLL_NAME)).unwrap(), b"newer dll");
        assert_eq!(installed_dll_version(&d), Some(Version(0, 2, 1)));
        let left: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left.len(), 2, "just the dll and versions.json: {left:?}");
        // a dll without a known version counts as not installed
        std::fs::remove_file(d.join(STATE)).unwrap();
        assert_eq!(installed_dll_version(&d), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_loaded_dll_is_renamed_out_of_the_way() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = temp("locked");
        std::fs::write(d.join(DLL_NAME), b"old").unwrap();
        // like LoadLibrary: others may read and rename, not write or delete
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_DELETE: u32 = 4;
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(d.join(DLL_NAME))
            .unwrap();
        assert!(
            std::fs::write(d.join(DLL_NAME), b"x").is_err(),
            "really locked"
        );
        let p = PendingDll {
            version: Version(1, 0, 0),
            bytes: b"new".to_vec(),
        };
        install_dll(&d, &p).unwrap();
        drop(held);
        assert_eq!(std::fs::read(d.join(DLL_NAME)).unwrap(), b"new");
        clean_up(&d);
        let left = std::fs::read_dir(&d).unwrap().count();
        assert_eq!(left, 2, "old copy cleaned up once free");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn injector_swaps_and_undoes() {
        let d = temp("swap");
        let exe = d.join("cinder-injector.exe");
        std::fs::write(&exe, b"v1").unwrap();
        let s = Swap::put_in(&exe, b"v2").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"v2");
        assert_eq!(
            std::fs::read(d.join("cinder-injector.old.exe")).unwrap(),
            b"v1"
        );
        s.undo();
        assert_eq!(std::fs::read(&exe).unwrap(), b"v1");
        assert!(!d.join("cinder-injector.old.exe").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn own_version_parses() {
        assert!(injector_version() >= Version(0, 1, 0));
    }
}
