//! `cinder-core` — the payload injected into Discord Phoenix.
//!
//! `DllMain` does the bare minimum (apply the theme and the settings sidebar
//! before Discord reads them, arm the overlay, spawn a worker thread); all real
//! work happens on that worker, wrapped in the circuit breaker, so a failure
//! turns a feature off without disturbing Discord.

mod anchors;
mod breaker;
mod buttons;
mod catalog;
mod com;
mod dcomp_layer;
mod egui_d3d;
mod hidden_channels;
mod image;
mod imports;
mod logging;
mod message_log;
mod overlay;
mod page_area;
mod page_nav;
mod page_view;
mod paths;
mod plugins;
mod read_all;
mod settings;
mod sidebar;
mod sidebar_click;
mod sidebar_hook;
mod sidebar_icons;
mod sidebar_rows;
mod sidebar_table;
mod switch;
#[cfg(test)]
mod testutil;
mod themes;
mod threads;
mod typing;
mod ui;
mod uploads;

use std::ffi::c_void;
use windows_sys::Win32::Foundation::{BOOL, FALSE, HINSTANCE, TRUE};
use windows_sys::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
use windows_sys::Win32::System::Threading::{CreateThread, GetCurrentProcessId};

const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_PROCESS_DETACH: u32 = 0;

/// Standard DLL entry point. Must not do heavy work (loader lock): we only
/// spawn the worker thread and return immediately.
///
/// The signature is fixed by Windows; `hinst` is an opaque module handle we
/// only hand straight back to `DisableThreadLibraryCalls`, never dereference.
#[no_mangle]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "system" fn DllMain(hinst: HINSTANCE, reason: u32, _reserved: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        unsafe { DisableThreadLibraryCalls(hinst) };

        // Theme colours must be in place before Phoenix parses its theme
        // document, and Phoenix's own code hasn't started yet: the launcher's
        // APC loads us first. So this one step runs here, synchronously. It is
        // loader-lock safe (file reads, memory writes; no threads, no loads).
        logging::init();
        let _ = breaker::guard("themes.startup", themes::apply_at_startup);
        // Same reason: Phoenix reads its settings tree once it starts.
        let _ = breaker::guard("sidebar.startup", sidebar::apply_at_startup);
        // Same reason: Discord sets up its window's DirectComposition device
        // early, and Cinder's pages need to see that happen.
        let _ = breaker::guard("overlay.arm", overlay::arm_at_startup);

        let handle = unsafe {
            CreateThread(
                std::ptr::null(),
                0,
                Some(worker),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            )
        };
        if handle.is_null() {
            return FALSE;
        }
        unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
    } else if reason == DLL_PROCESS_DETACH {
        // Discord is exiting normally. No allocation or logging here.
        sidebar::on_exit();
        overlay::on_exit();
    }
    TRUE
}

/// Worker thread. Everything here is best-effort and contained; a failure
/// disables a feature but never crashes Phoenix.
unsafe extern "system" fn worker(_param: *mut c_void) -> u32 {
    logging::init();
    // Before Discord connects, so READY's server and channel names are seen
    // (only if the message logger was on last time).
    let _ = breaker::guard("message_log.arm", message_log::arm_at_startup);
    let _ = breaker::guard("startup", startup);
    let _ = breaker::guard("overlay.start", overlay::start);
    // Before Discord's first frames, if a plugin with a button is on.
    let _ = breaker::guard("anchors.arm", anchors::arm_at_startup);
    // The welcome tour, the first time Cinder runs.
    let _ = breaker::guard("tour.arm", buttons::arm_tour);
    // Plugins run on their own thread, sandboxed.
    let _ = breaker::guard("plugins.start", plugins::start);
    // The settings window works even if a feature failed above.
    let _ = breaker::guard("ui.start", ui::start);
    0
}

fn startup() {
    let pid = unsafe { GetCurrentProcessId() };
    log::info!("=====================================================");
    log::info!(
        "cinder-core loaded inside Phoenix (pid {pid}, cinder-core v{})",
        env!("CARGO_PKG_VERSION")
    );

    // --- resolve the live image ---
    let module = match image::MainModule::current() {
        Some(m) => m,
        None => {
            log::error!("could not resolve main module; aborting startup (host untouched)");
            return;
        }
    };
    log::info!(
        "main module base 0x{:x}, size_of_image 0x{:x}",
        module.base as usize,
        module.size
    );
    log::info!("cinder-core startup complete; Phoenix running normally");
}
