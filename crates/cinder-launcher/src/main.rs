//! cinder-launcher: updates itself + the dll, starts phoenix suspended, injects, resumes
//!
//! (proxy dll sideloading doesn't work on phoenix, this does)
//!   1. CreateProcessW(..., CREATE_SUSPENDED), no code has run yet
//!   2. VirtualAllocEx + WriteProcessMemory the utf-16 dll path into it
//!   3. QueueUserAPC(LoadLibraryW, main thread, remote path)
//!   4. ResumeThread, the apc fires early in thread init before phoenix's own code
//!
//! nothing ever gets copied into discord's folder, the dll loads from next to the launcher

mod find_phoenix;
mod running;
mod update;

use anyhow::{bail, Context, Result};
use clap::Parser;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, QueueUserAPC, ResumeThread, TerminateProcess, WaitForSingleObject,
    CREATE_SUSPENDED, PROCESS_INFORMATION, STARTUPINFOW,
};

#[derive(Parser)]
#[command(name = "cinder-launcher", version, about)]
struct Cli {
    /// Path to the Phoenix Discord.exe (auto-detected if left out)
    #[arg(long)]
    target: Option<PathBuf>,

    /// Path to the Cinder DLL (defaults to cinder.dll next to this launcher). Turns off updates
    #[arg(long)]
    core: Option<PathBuf>,

    /// Don't check cinderclient.xyz for updates
    #[arg(long)]
    no_update: bool,

    /// Set by the previous injector after it updated itself
    #[arg(long, hide = true)]
    updated_from: Option<u32>,

    /// Extra arguments passed to Discord (e.g. --multi-instance)
    #[arg(last = true)]
    passthrough: Vec<String>,

    /// Inject, check the process is alive, then end it (smoke test)
    #[arg(long)]
    smoke_test: bool,

    /// Launch even if Phoenix is already running, without closing it first
    #[arg(long)]
    force: bool,
}

/// long enough for a hand-off to a running copy or the electron fallback to exit
const ALIVE_CHECK: std::time::Duration = std::time::Duration::from_secs(3);

fn main() {
    if let Err(e) = run() {
        eprintln!("Error: {e:#}");
        pause_if_double_clicked();
        std::process::exit(1);
    }
}

/// started by double click (alone in its console): keep the window open to read it
fn pause_if_double_clicked() {
    use windows_sys::Win32::System::Console::GetConsoleProcessList;
    let mut ids = [0u32; 4];
    let n = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) };
    if n == 1 {
        eprintln!("\nPress Enter to close this window.");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    if let Some(pid) = cli.updated_from {
        update::finish_self_update(pid);
    }
    let exe = std::env::current_exe().context("finding my own path")?;
    let dir = exe.parent().context("finding my folder")?.to_path_buf();
    let updates = cli.core.is_none()
        && !cli.no_update
        && !cli.smoke_test
        && std::env::var_os("CINDER_NO_UPDATE").is_none()
        && !update::is_dev_build(&exe);
    // may not return: a newer injector takes over
    let pending = if updates {
        update::check(&dir, cli.updated_from.is_some())
    } else {
        None
    };
    install_bundled_plugins();

    let target = match cli.target {
        Some(t) => t,
        None => {
            find_phoenix::find().context("auto-detecting Phoenix (pass --target to override)")?
        }
    };
    if !target.is_file() {
        bail!("target does not exist: {}", target.display());
    }

    let mut core = match cli.core {
        Some(c) => c,
        None => default_core_path(&dir),
    };
    if !core.is_file() && pending.is_none() {
        if updates {
            bail!(
                "Cinder's DLL isn't installed yet and the update server couldn't be reached. \
                 Check the internet connection and start Cinder again."
            );
        }
        bail!(
            "the Cinder DLL wasn't found at {} (build it: cargo build -p cinder-core --release)",
            core.display()
        );
    }

    println!("target : {}", target.display());
    println!("core   : {}", core.display());

    let multi_instance = cli.passthrough.iter().any(|a| a == "--multi-instance");
    if !cli.force && !multi_instance {
        let running = running::running_phoenix(&target);
        if !running.is_empty() {
            println!("Discord is already running. Shutting it down and relaunching with Cinder...");
            running::shut_down(&running, &target).map_err(anyhow::Error::msg)?;
            // closed on purpose, not a crash as far as the safety switches go
            let pids: Vec<u32> = running.iter().map(|r| r.pid).collect();
            if let Some(root) =
                std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("Cinder"))
            {
                running::forget_crash_markers(&root, &pids);
            }
            println!("Discord closed.");
        }
    }

    // discord is closed by now, so the old dll isn't held
    if let Some(p) = &pending {
        match update::install_dll(&dir, p) {
            Ok(path) => {
                println!("update : now on Cinder DLL {}", p.version.label());
                core = path;
            }
            Err(e) if core.is_file() => println!("update : {e}, starting with the old DLL"),
            Err(e) => bail!("{e}"),
        }
    }

    let pi = launch_suspended(&target, &cli.passthrough)?;
    println!("spawned Phoenix suspended (pid {})", pi.dwProcessId);

    // from here on any failure kills the suspended process, never leave a half-injected phoenix
    let guard = ProcGuard(pi.hProcess);

    if let Err(e) = inject(pi.hProcess, pi.hThread, &core) {
        unsafe { TerminateProcess(pi.hProcess, 1) };
        drop(guard);
        close(pi.hThread);
        return Err(e);
    }

    let prev = unsafe { ResumeThread(pi.hThread) };
    if prev == u32::MAX {
        unsafe { TerminateProcess(pi.hProcess, 1) };
        drop(guard);
        close(pi.hThread);
        bail!("ResumeThread failed");
    }
    println!("resumed; Cinder injected via APC");
    println!("check the log at %LocalAppData%\\Cinder\\logs\\cinder-core.log");

    guard.release(); // success: let Phoenix keep running
    close(pi.hThread);

    std::thread::sleep(ALIVE_CHECK);
    let alive = process_alive(pi.hProcess);

    if cli.smoke_test {
        println!(
            "smoke-test: process alive after {}s = {alive}",
            ALIVE_CHECK.as_secs()
        );
        unsafe { TerminateProcess(pi.hProcess, 0) };
        close(pi.hProcess);
        if !alive {
            bail!("smoke-test: Phoenix exited after injection");
        }
        return Ok(());
    }

    close(pi.hProcess);
    if !alive {
        bail!(
            "Phoenix (pid {}) exited within {}s of starting, and Cinder went with it.\n\
             Likely causes: another Phoenix was already running and took the launch, or \
             Phoenix fell back to the Electron client after failed starts.\n\
             Check %LocalAppData%\\Discord\\phoenix\\logs\\discord-desktop.log for \
             \"single instance\" or \"boot state\" lines.",
            pi.dwProcessId,
            ALIVE_CHECK.as_secs()
        );
    }
    println!("Phoenix still running after {}s", ALIVE_CHECK.as_secs());

    Ok(())
}

fn launch_suspended(
    target: &std::path::Path,
    passthrough: &[String],
) -> Result<PROCESS_INFORMATION> {
    let mut cmdline = String::new();
    cmdline.push('"');
    cmdline.push_str(&target.to_string_lossy());
    cmdline.push('"');
    for a in passthrough {
        cmdline.push(' ');
        cmdline.push_str(a);
    }
    let mut cmd_w = to_wide(&cmdline);

    // phoenix's own dir so relative module loads work
    let workdir = target.parent().map(to_wide);

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            FALSE,
            CREATE_SUSPENDED,
            std::ptr::null(),
            workdir
                .as_ref()
                .map(|w| w.as_ptr())
                .unwrap_or(std::ptr::null()),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        bail!("CreateProcessW failed (error {})", last_error());
    }
    Ok(pi)
}

fn inject(hproc: HANDLE, hthread: HANDLE, dll: &std::path::Path) -> Result<()> {
    let abs = std::fs::canonicalize(dll)?;
    let path = strip_unc(&abs);
    let wide = to_wide(OsStr::new(&path));
    let bytes = wide.len() * 2;

    let remote = unsafe {
        VirtualAllocEx(
            hproc,
            std::ptr::null(),
            bytes,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote.is_null() {
        bail!("VirtualAllocEx failed (error {})", last_error());
    }

    let mut written = 0usize;
    let ok = unsafe {
        WriteProcessMemory(
            hproc,
            remote,
            wide.as_ptr() as *const _,
            bytes,
            &mut written,
        )
    };
    if ok == 0 || written != bytes {
        unsafe { VirtualFreeEx(hproc, remote, 0, MEM_RELEASE) };
        bail!("WriteProcessMemory failed (error {})", last_error());
    }

    // kernel32 sits at the same base in every process of a session so my address works there
    let kernel32 = to_wide(OsStr::new("kernel32.dll"));
    let hk = unsafe { GetModuleHandleW(kernel32.as_ptr()) };
    if hk.is_null() {
        bail!("GetModuleHandleW(kernel32) failed");
    }
    let load_library = unsafe { GetProcAddress(hk, c"LoadLibraryW".as_ptr() as *const u8) };
    let Some(load_library) = load_library else {
        bail!("GetProcAddress(LoadLibraryW) failed");
    };

    let apc: unsafe extern "system" fn(usize) =
        unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(load_library) };
    let queued = unsafe { QueueUserAPC(Some(apc), hthread, remote as usize) };
    if queued == 0 {
        unsafe { VirtualFreeEx(hproc, remote, 0, MEM_RELEASE) };
        bail!("QueueUserAPC failed (error {})", last_error());
    }
    // leaked on purpose, the target still needs the string when LoadLibraryW runs after resume
    Ok(())
}

/// plugins shipped next to the launcher get copied into %LocalAppData%\Cinder\plugins
/// if they aren't there yet. existing ones stay (could be newer or self-made), new ones start off
fn install_bundled_plugins() {
    let src = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("plugins")));
    let dst =
        std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("Cinder").join("plugins"));
    if let (Some(src), Some(dst)) = (src, dst) {
        for id in install_plugins(&src, &dst) {
            println!("plugin : installed {id} (switch it on in Cinder's Plugins page)");
        }
    }
}

fn install_plugins(src: &std::path::Path, dst: &std::path::Path) -> Vec<String> {
    let mut installed = Vec::new();
    let Ok(entries) = std::fs::read_dir(src) else {
        return installed;
    };
    for e in entries.flatten() {
        let from = e.path();
        let to = dst.join(e.file_name());
        if !from.join("plugin.json").is_file() || to.exists() {
            continue;
        }
        let copied = std::fs::create_dir_all(&to).is_ok()
            && std::fs::read_dir(&from).is_ok_and(|files| {
                files
                    .flatten()
                    .filter(|f| f.path().is_file())
                    .all(|f| std::fs::copy(f.path(), to.join(f.file_name())).is_ok())
            });
        if copied {
            installed.push(e.file_name().to_string_lossy().into_owned());
        } else {
            // don't leave half a plugin behind
            let _ = std::fs::remove_dir_all(&to);
        }
    }
    installed.sort();
    installed
}

/// cinder.dll as installed and updated, cinder_core.dll as cargo builds it
fn default_core_path(dir: &std::path::Path) -> PathBuf {
    let installed = dir.join(update::DLL_NAME);
    let built = dir.join("cinder_core.dll");
    if !installed.is_file() && built.is_file() {
        built
    } else {
        installed
    }
}

fn process_alive(h: HANDLE) -> bool {
    // WAIT_TIMEOUT (0x102) = still running
    unsafe { WaitForSingleObject(h, 0) == 0x0000_0102 }
}

// win32 helpers

struct ProcGuard(HANDLE);
impl ProcGuard {
    fn release(self) {
        std::mem::forget(self);
    }
}
impl Drop for ProcGuard {
    fn drop(&mut self) {
        unsafe { TerminateProcess(self.0, 1) };
    }
}

fn close(h: HANDLE) {
    if !h.is_null() {
        unsafe { CloseHandle(h) };
    }
}

fn to_wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// LoadLibraryW prefers the path without the \\?\ prefix canonicalize adds
fn strip_unc(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().into_owned();
    s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
}

fn last_error() -> u32 {
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

#[cfg(test)]
mod plugin_install_tests {
    use super::install_plugins;

    #[test]
    fn bundled_plugins_are_copied_once_and_never_overwritten() {
        let root = std::env::temp_dir().join(format!("cinder-install-{}", std::process::id()));
        let (src, dst) = (root.join("src"), root.join("dst"));
        for id in ["a", "b"] {
            std::fs::create_dir_all(src.join(id)).unwrap();
            std::fs::write(src.join(id).join("plugin.json"), "{}").unwrap();
            std::fs::write(src.join(id).join("plugin.wasm"), id).unwrap();
        }
        std::fs::create_dir_all(src.join("not-a-plugin")).unwrap();
        // a "b" already there stays
        std::fs::create_dir_all(dst.join("b")).unwrap();
        std::fs::write(dst.join("b").join("plugin.wasm"), "mine").unwrap();

        assert_eq!(install_plugins(&src, &dst), vec!["a".to_string()]);
        assert_eq!(
            std::fs::read_to_string(dst.join("a").join("plugin.wasm")).unwrap(),
            "a"
        );
        assert_eq!(
            std::fs::read_to_string(dst.join("b").join("plugin.wasm")).unwrap(),
            "mine"
        );
        assert!(!dst.join("not-a-plugin").exists());
        assert!(
            install_plugins(&src, &dst).is_empty(),
            "second time: nothing to do"
        );
        assert!(install_plugins(&root.join("missing"), &dst).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
