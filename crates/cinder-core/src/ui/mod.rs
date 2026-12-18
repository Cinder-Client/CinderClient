//! Cinder's settings window (phase 1 of the settings entry).
//!
//! Opened with **Ctrl+Shift+Comma** (the `,` key next to M) while a Discord window is focused. A small
//! thread polls the keyboard instead of registering a global hotkey, so the
//! combination is never taken away from other apps, and it does nothing unless
//! the foreground window belongs to this (Phoenix's) process.
//!
//! The window runs its own event loop on its own thread (winit `any_thread`),
//! created on first use. It is deliberately *not* owned by Discord's window:
//! a cross-thread owner links the two threads' input queues, and then a stall
//! in either would freeze both.
//!
//! winit can create only one event loop per process, so closing the window
//! hides it instead, and the hotkey shows it again.
//!
//! Cinder's rows in Discord's own settings sidebar open the window too, through
//! [`request_open`]: the click only leaves a request, and the hotkey thread
//! opens the window, so no window work ever runs on Discord's UI thread.

mod app;
mod style;
mod widgets;

pub(crate) use app::SettingsApp;
pub(crate) use style::apply as apply_style;
pub(crate) use style::content;
pub(crate) use style::refresh as style_refresh;

use crate::breaker;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::OnceLock;
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_MENU, VK_OEM_COMMA, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    SetForegroundWindow, SetWindowPos, ShowWindowAsync, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SW_HIDE, SW_RESTORE, SW_SHOW,
};

pub const HOTKEY_LABEL: &str = "Ctrl+Shift+Comma";

/// The active theme's brand colour (RGB), for what Cinder draws outside egui.
pub(crate) fn theme_brand() -> [u8; 3] {
    style::refresh();
    let c = style::brand();
    [c.r(), c.g(), c.b()]
}

/// The window loop has been started (it starts on first hotkey press).
static STARTED: AtomicBool = AtomicBool::new(false);
/// The window loop ended or failed; it cannot be restarted in this process.
static DEAD: AtomicBool = AtomicBool::new(false);
/// Our window's HWND once created (0 before).
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();

/// A page of the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Page {
    Plugins,
    Themes,
    About,
}

impl Page {
    const ALL: [Page; 3] = [Page::Plugins, Page::Themes, Page::About];
}

const NO_PAGE: u8 = u8::MAX;
/// The page the window was asked to show and hasn't shown yet.
static REQUESTED_PAGE: AtomicU8 = AtomicU8::new(NO_PAGE);
/// Someone asked for the window to open.
static OPEN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Ask for the window to open on `page`. Only two atomic stores: safe from
/// any thread, hooks included. The hotkey thread does the opening.
pub(crate) fn request_open(page: Page) {
    REQUESTED_PAGE.store(page as u8, Ordering::SeqCst);
    OPEN_REQUESTED.store(true, Ordering::SeqCst);
}

/// The requested page, once.
fn take_requested_page() -> Option<Page> {
    Page::ALL
        .get(REQUESTED_PAGE.swap(NO_PAGE, Ordering::SeqCst) as usize)
        .copied()
}

/// Start the hotkey watcher. Cheap: no window exists until first use.
pub fn start() {
    let spawned = std::thread::Builder::new()
        .name("cinder-hotkey".into())
        .spawn(|| {
            let _ = breaker::guard("ui.hotkey", hotkey_loop);
        });
    match spawned {
        Ok(_) => log::info!("settings: press {HOTKEY_LABEL} in Discord to open Cinder settings"),
        Err(e) => log::error!("settings: could not start the hotkey thread: {e}"),
    }
}

fn hotkey_loop() {
    let mut was_down = false;
    loop {
        std::thread::sleep(Duration::from_millis(40));
        let down = combo_down();
        if down && !was_down && foreground_is_ours() {
            let _ = breaker::guard("ui.toggle", toggle);
        }
        was_down = down;
        if OPEN_REQUESTED.swap(false, Ordering::SeqCst) {
            let _ = breaker::guard("ui.open", open);
        }
    }
}

fn combo_down() -> bool {
    key_down(VK_CONTROL) && key_down(VK_SHIFT) && key_down(VK_OEM_COMMA) && !key_down(VK_MENU)
}

fn key_down(vk: u16) -> bool {
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

fn foreground_is_ours() -> bool {
    let w = unsafe { GetForegroundWindow() };
    if w.is_null() {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(w, &mut pid) };
    pid == unsafe { GetCurrentProcessId() }
}

/// The window's state after [`ensure_window`].
enum Window {
    /// Gone for this session, or being created.
    Unavailable,
    Ready(HWND),
}

/// Create the window if it doesn't exist yet. It shows itself once created.
fn ensure_window() -> Window {
    if DEAD.load(Ordering::SeqCst) {
        log::warn!("settings: the window can't be reopened in this session (see earlier errors); restart Discord");
        return Window::Unavailable;
    }
    if !STARTED.swap(true, Ordering::SeqCst) {
        let anchor = window_rect(unsafe { GetForegroundWindow() });
        let spawned = std::thread::Builder::new()
            .name("cinder-ui".into())
            .spawn(move || {
                let _ = breaker::guard("ui.window", || run_window(anchor));
                DEAD.store(true, Ordering::SeqCst);
                WINDOW.store(0, Ordering::SeqCst);
            });
        if let Err(e) = spawned {
            log::error!("settings: could not start the window thread: {e}");
            DEAD.store(true, Ordering::SeqCst);
        }
        return Window::Unavailable;
    }
    match WINDOW.load(Ordering::SeqCst) as HWND {
        hwnd if hwnd.is_null() => Window::Unavailable, // still starting up
        hwnd => Window::Ready(hwnd),
    }
}

fn toggle() {
    let Window::Ready(hwnd) = ensure_window() else {
        return;
    };
    let visible = unsafe { IsWindowVisible(hwnd) } != 0;
    if visible && unsafe { GetForegroundWindow() } == hwnd {
        hide();
    } else {
        show(hwnd);
    }
}

fn open() {
    if let Window::Ready(hwnd) = ensure_window() {
        show(hwnd);
    }
}

fn show(hwnd: HWND) {
    unsafe {
        ShowWindowAsync(
            hwnd,
            if IsIconic(hwnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(hwnd);
    }
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
    }
}

/// Our settings window, or null if it isn't open.
pub(crate) fn settings_hwnd() -> HWND {
    WINDOW.load(Ordering::SeqCst) as HWND
}

/// Hide the window (used for its close button, Esc, and the hotkey).
pub(crate) fn hide() {
    let hwnd = WINDOW.load(Ordering::SeqCst) as HWND;
    if !hwnd.is_null() {
        unsafe { ShowWindowAsync(hwnd, SW_HIDE) };
    }
}

fn run_window(anchor: Option<RECT>) {
    use eframe::egui;
    use winit::platform::windows::EventLoopBuilderExtWindows;

    log::info!("settings: opening the window");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Cinder Settings")
            .with_inner_size([1180.0, 800.0])
            .with_min_inner_size([760.0, 500.0]),
        // Essential: without this, eframe calls process::exit when its window
        // closes, which would take Discord down with it.
        run_and_return: true,
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_any_thread(true);
        })),
        ..Default::default()
    };

    let result = eframe::run_native(
        "Cinder",
        options,
        Box::new(move |cc| {
            if let Some(hwnd) = hwnd_of(cc) {
                WINDOW.store(hwnd as isize, Ordering::SeqCst);
                if let Some(a) = anchor {
                    center_over(hwnd, a);
                }
            }
            let _ = CTX.set(cc.egui_ctx.clone());
            style::apply(&cc.egui_ctx);
            Ok(Box::new(app::SettingsApp::new()))
        }),
    );
    match result {
        Ok(()) => log::info!("settings: window loop ended"),
        Err(e) => log::error!("settings: window failed: {e}"),
    }
}

fn hwnd_of(cc: &eframe::CreationContext<'_>) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
        _ => None,
    }
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    if hwnd.is_null() {
        return None;
    }
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    (unsafe { GetWindowRect(hwnd, &mut r) } != 0).then_some(r)
}

/// Center our window over Discord's (both in physical pixels).
fn center_over(hwnd: HWND, anchor: RECT) {
    let Some(ours) = window_rect(hwnd) else {
        return;
    };
    let (w, h) = (ours.right - ours.left, ours.bottom - ours.top);
    let x = anchor.left + ((anchor.right - anchor.left) - w) / 2;
    let y = anchor.top + ((anchor.bottom - anchor.top) - h) / 2;
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}
