//! cinder-core, the dll that gets injected into phoenix
//! DllMain only does what has to happen before discord reads stuff, the rest runs
//! on a worker inside the circuit breaker so a failure just turns a feature off

mod anchors;
mod badges;
mod breaker;
mod buttons;
mod catalog;
mod clipboard;
mod com;
mod crash_marker;
mod dcomp_layer;
mod directory;
mod discord_data;
mod dock;
mod egui_d3d;
mod gateway;
mod hidden_channels;
mod icon_buttons;
mod image;
mod imports;
mod logging;
mod message_log;
mod desktop_icon;
mod notifications;
mod notify;
mod overlay;
mod page_area;
mod page_nav;
mod page_view;
mod paths;
mod plugin_page;
mod plugin_settings;
mod plugins;
mod read_all;
mod relations;
mod settings;
mod share;
mod sidebar;
mod links;
mod speech;
mod status;
mod system;
mod sidebar_click;
mod sidebar_hook;
mod sidebar_icons;
mod sidebar_rows;
mod sidebar_table;
mod sounds;
mod spotify;
mod switch;
#[cfg(test)]
mod testutil;
mod themes;
mod threads;
mod top_bar;
mod typing;
mod ui;
mod uploads;
mod voice;
mod web;
mod winrt;

use std::ffi::c_void;
use windows_sys::Win32::Foundation::{BOOL, FALSE, HINSTANCE, TRUE};
use windows_sys::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
use windows_sys::Win32::System::Threading::{CreateThread, GetCurrentProcessId};

const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_PROCESS_DETACH: u32 = 0;

/// loader lock: only the early bits + spawning the worker
#[no_mangle]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "system" fn DllMain(hinst: HINSTANCE, reason: u32, _reserved: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        unsafe { DisableThreadLibraryCalls(hinst) };

        // theme colours have to be in before phoenix parses its theme doc. the launcher's
        // apc loads me before phoenix code runs so this is done right here (no threads, no loads)
        logging::init();
        let _ = breaker::guard("themes.startup", themes::apply_at_startup);
        // same deal, phoenix reads the settings tree at start
        let _ = breaker::guard("sidebar.startup", sidebar::apply_at_startup);
        // sound swaps from the cache, before discord loads any sound
        let _ = breaker::guard("sounds.startup", sounds::apply_at_startup);
        // discord sets up its dcomp device early and the overlay has to see it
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
        // normal exit, no alloc or logging here
        sidebar::on_exit();
        overlay::on_exit();
        sounds::on_exit();
    }
    TRUE
}

unsafe extern "system" fn worker(_param: *mut c_void) -> u32 {
    logging::init();
    // before discord connects so READY's names get seen
    let _ = breaker::guard("message_log.arm", message_log::arm_at_startup);
    let _ = breaker::guard("discord_data.arm", discord_data::arm_at_startup);
    let _ = breaker::guard("session.watch", crash_marker::watch_session_end);
    let _ = breaker::guard("session.tell", crash_marker::tell_if_switched_off);
    let _ = breaker::guard("startup", startup);
    let _ = breaker::guard("overlay.start", overlay::start);
    let _ = breaker::guard("anchors.arm", anchors::arm_at_startup);
    let _ = breaker::guard("badges.start", badges::start);
    let _ = breaker::guard("plugins.start", plugins::start);
    let _ = breaker::guard("directory.start", directory::start);
    let _ = breaker::guard("desktop_icon.keep", || {
        desktop_icon::keep(&settings::Settings::load())
    });
    // settings window works even if something above failed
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
