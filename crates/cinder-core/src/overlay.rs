//! Experimental: drawing Cinder's pages inside Discord's own settings.
//!
//! Phoenix draws with Direct3D 11. Its window's frames go into a
//! DirectComposition surface: Discord asks the surface for a texture with
//! `IDCompositionSurface::BeginDraw`, draws into it, and hands it back with
//! `EndDraw`. Cinder hooks those two (in `dcomp.dll`) and draws into the
//! texture just before `EndDraw`, so its drawing is part of Discord's frame.
//! Windows in HDR draw into a swap chain instead; `IDXGISwapChain::Present`
//! and `Present1` (in `dxgi.dll`) are hooked for that path.
//!
//! Only the surface the size of Discord's main window is drawn on, never an
//! image or video layer. Surface sizes come from hooking the device's
//! `CreateSurface`/`CreateVirtualSurface` and the virtual surface's `Resize`.
//!
//! What is drawn comes from [`crate::page_area`], which knows where Discord's
//! settings page is in each frame (or that it isn't on screen):
//!
//! - While one of Cinder's rows is selected ([`sidebar_click::SHOWN_ROW`]),
//!   Cinder's panel covers Discord's page area. Discord still switches pages
//!   itself, so the row highlights natively ([`crate::page_nav`] makes the
//!   highlight and the header treat the page as Cinder's).
//! - Discord caches views that haven't changed, so the page area stays where
//!   it was last laid out until Discord redraws most of it without laying it
//!   out: the settings closed.
//! - The panel is first filled with Discord's page colour (`ClearView`: no
//!   shaders, and none of Discord's render state is touched), only inside the
//!   part of the surface Discord is redrawing.
//! - Over it, Cinder's page itself: a DirectComposition visual of Cinder's,
//!   added on top of the visual that shows Discord's surface, with a swap
//!   chain that Cinder draws into on its own thread and device
//!   ([`crate::page_view`], [`crate::dcomp_layer`]). The visual is added,
//!   moved and removed right before Discord's own `Commit`, so it changes in
//!   the same frame as Discord's page.
//!
//! To see which visual shows Discord's surface, `SetContent` must be hooked
//! before Discord builds its window. So when the experiment is on, `DllMain`
//! points Discord's imports of `DCompositionCreateDevice3` and
//! `DCompositionCreateDevice` at Cinder
//! ([`arm_at_startup`]), and all the hooks go in as Discord creates its
//! DirectComposition device.
//!
//! The DLLs' methods are found from throwaway objects Cinder makes itself; the
//! COM method slots are Microsoft's published interface layouts (checked
//! against the Windows SDK headers), not offsets into Discord.

use crate::breaker;
use crate::page_area::{self, PAGE_AREA};
use crate::paths;
use crate::settings::Settings;
use crate::sidebar_click::{self, NO_ROW, SHOWN_ROW};
use crate::threads::ThreadFreeze;
use retour::RawDetour;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, TRUE};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    GW_OWNER,
};

use crate::com::{method, proc_address, query, release, Com, Obj};

// COM slots, from the Windows SDK headers (IDXGISwapChain1Vtbl, dcomp.h, …).
const SC_GET_DEVICE: usize = 7;
const SC_PRESENT: usize = 8;
const SC_GET_BUFFER: usize = 9;
const SC_GET_DESC: usize = 12;
const SC_PRESENT1: usize = 22;
const FACTORY2_CREATE_FOR_COMPOSITION: usize = 24;
const DEV_CREATE_RTV: usize = 9;
const DEV_GET_IMMEDIATE_CONTEXT: usize = 40;
const CTX1_CLEAR_VIEW: usize = 132;
const TEX_GET_DEVICE: usize = 3;
const DCOMP2_CREATE_SURFACE: usize = 8;
const DCOMP2_CREATE_VIRTUAL_SURFACE: usize = 9;
const SURF_BEGIN_DRAW: usize = 3;
const SURF_END_DRAW: usize = 4;
const VSURF_RESIZE: usize = 8;

const IID_ID3D11DEVICE: GUID = GUID::from_u128(0xdb6f6ddb_ac77_4e88_8253_819df9bbf140);
const IID_ID3D11TEXTURE2D: GUID = GUID::from_u128(0x6f15aaf2_d208_4e89_9ab4_489535d34f9c);
const IID_ID3D11DEVICECONTEXT1: GUID = GUID::from_u128(0xbb2c6faa_b5fb_4082_8e6b_388b8cfa90e1);
const IID_IDXGIFACTORY2: GUID = GUID::from_u128(0x50c83a1c_e072_4c48_87b0_3630fa36a6d0);
const IID_IDXGIDEVICE: GUID = GUID::from_u128(0x54ec77fa_1377_44e6_8c32_88fd5f44c84c);
const IID_IDCOMPOSITIONDESKTOPDEVICE: GUID =
    GUID::from_u128(0x5f4633fe_1e08_4cb8_8c75_ce24333f5602);

const DXGI_PRESENT_TEST: u32 = 1;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;
const DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL: u32 = 3;
const DXGI_ALPHA_MODE_PREMULTIPLIED: u32 = 1;
const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
const D3D_DRIVER_TYPE_WARP: u32 = 5;
const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
const D3D11_SDK_VERSION: u32 = 7;

/// Cinder orange (#ff8a3d), opaque.
#[cfg(test)]
const ORANGE: [f32; 4] = rgb(0xff, 0x8a, 0x3d);
/// The panel's fill: Discord's page background, as the active theme has it.
fn panel() -> [f32; 4] {
    crate::ui::style_refresh();
    let c = crate::ui::content();
    rgb(c.r(), c.g(), c.b())
}
/// How many changes of the views' bounds are described in the log.
const LOG_VIEWS: u32 = 40;
/// A redraw covering this share of the page area without laying it out
/// means the settings closed.
const CLOSED_COVER: f32 = 0.9;

const fn rgb(r: u8, g: u8, b: u8) -> [f32; 4] {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}
/// Draw errors in a row after which drawing stops for the session.
const MAX_ERRORS: u32 = 20;
/// How many surfaces / draws are described in the log, for diagnosis.
const LOG_FIRST: u32 = 12;
/// How many surface sizes are remembered.
const MAX_SURFACES: usize = 256;

#[repr(C)]
struct SwapChainDesc1 {
    width: u32,
    height: u32,
    format: u32,
    stereo: BOOL,
    sample_count: u32,
    sample_quality: u32,
    buffer_usage: u32,
    buffer_count: u32,
    scaling: u32,
    swap_effect: u32,
    alpha_mode: u32,
    flags: u32,
}

/// `DXGI_SWAP_CHAIN_DESC`; only the size is read.
#[repr(C)]
#[derive(Default)]
struct SwapChainDesc {
    width: u32,
    height: u32,
    refresh_num: u32,
    refresh_den: u32,
    format: u32,
    scanline_ordering: u32,
    scaling: u32,
    sample_count: u32,
    sample_quality: u32,
    buffer_usage: u32,
    buffer_count: u32,
    output_window: usize,
    windowed: BOOL,
    swap_effect: u32,
    flags: u32,
}

// ------------------------------------------------------------- state ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayState {
    Off,
    Applied,
    Failed(String),
    /// The previous session with drawing on ended abruptly; switched off.
    AutoDisabled,
}

static STATE: OnceLock<OverlayState> = OnceLock::new();
static MARKER_W: OnceLock<Vec<u16>> = OnceLock::new();

pub fn startup_state() -> OverlayState {
    STATE.get().cloned().unwrap_or(OverlayState::Off)
}

/// Frames Cinder has drawn into, and the size of the last one.
pub fn frames_drawn() -> (u64, u32, u32) {
    (
        DRAWN.load(Ordering::Relaxed),
        LAST_W.load(Ordering::Relaxed),
        LAST_H.load(Ordering::Relaxed),
    )
}

fn marker() -> Option<std::path::PathBuf> {
    paths::root().map(|r| r.join("overlay-pending"))
}

/// Whether drawing is on for this session, decided once at start-up.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arm {
    Off,
    AutoDisabled,
    On,
}
static ARM: OnceLock<Arm> = OnceLock::new();

/// Decide whether drawing is on this session (switching it off after a
/// session that ended abruptly), and put the crash marker down if it is.
fn arm() -> Arm {
    *ARM.get_or_init(|| {
        let mut settings = Settings::load();
        let marker = marker();
        if !settings.experimental_overlay {
            if let Some(m) = &marker {
                let _ = std::fs::remove_file(m);
            }
            Arm::Off
        } else if marker.as_ref().is_some_and(|m| m.exists()) {
            log::warn!("overlay: Discord didn't close normally last time with drawing on; switching it off");
            settings.experimental_overlay = false;
            if let Err(e) = settings.save() {
                log::warn!("overlay: couldn't save settings: {e}");
            }
            if let Some(m) = &marker {
                let _ = std::fs::remove_file(m);
            }
            Arm::AutoDisabled
        } else {
            // The marker goes down first: a crash while installing counts too.
            if let Some(m) = &marker {
                if let Some(dir) = m.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(m, std::process::id().to_string());
                use std::os::windows::ffi::OsStrExt;
                let _ = MARKER_W.set(m.as_os_str().encode_wide().chain(Some(0)).collect());
            }
            Arm::On
        }
    })
}

/// Run from `DllMain`, before Discord's own code starts: if drawing is on,
/// route Discord's DirectComposition device imports through Cinder, so the
/// hooks go in as Discord sets up its window. Loader-lock safe (a file read
/// and write, and one pointer written into Discord's import table).
pub fn arm_at_startup() {
    if arm() != Arm::On {
        return;
    }
    match unsafe { route_device_creation() } {
        Ok(()) => log::info!("overlay: will hook DirectComposition as Discord sets it up"),
        Err(e) => log::warn!("overlay: can't hook DirectComposition early ({e}); Cinder's pages will be a plain panel"),
    }
}

type CreateDeviceFn = unsafe extern "system" fn(Obj, *const GUID, *mut Obj) -> HRESULT;
/// Discord's `DCompositionCreateDevice3` and `DCompositionCreateDevice`, as
/// its import table had them.
static CREATE_DEVICE3: AtomicUsize = AtomicUsize::new(0);
static CREATE_DEVICE: AtomicUsize = AtomicUsize::new(0);
static EARLY: AtomicBool = AtomicBool::new(false);

unsafe fn route_device_creation() -> Result<(), String> {
    let module = crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
    let routes: [(&str, &AtomicUsize, usize); 2] = [
        (
            "DCompositionCreateDevice3",
            &CREATE_DEVICE3,
            create_device3_hook as *const () as usize,
        ),
        (
            "DCompositionCreateDevice",
            &CREATE_DEVICE,
            create_device_hook as *const () as usize,
        ),
    ];
    let mut routed = 0;
    for (name, original, hook) in routes {
        let Some(slot) = crate::imports::slot(module.base, module.size, "dcomp.dll", name) else {
            continue;
        };
        if *slot == 0 {
            continue;
        }
        original.store(*slot, Ordering::SeqCst);
        crate::image::write_readonly(slot as usize, &hook.to_le_bytes())?;
        routed += 1;
    }
    if routed == 0 {
        return Err("Discord imports no DirectComposition device function".into());
    }
    Ok(())
}

unsafe extern "system" fn create_device3_hook(
    dxgi: Obj,
    iid: *const GUID,
    out: *mut Obj,
) -> HRESULT {
    let original: CreateDeviceFn = std::mem::transmute(CREATE_DEVICE3.load(Ordering::SeqCst));
    let hr = original(dxgi, iid, out);
    device_made(hr);
    hr
}

unsafe extern "system" fn create_device_hook(
    dxgi: Obj,
    iid: *const GUID,
    out: *mut Obj,
) -> HRESULT {
    let original: CreateDeviceFn = std::mem::transmute(CREATE_DEVICE.load(Ordering::SeqCst));
    let hr = original(dxgi, iid, out);
    device_made(hr);
    hr
}

/// Discord made a DirectComposition device: the hooks must be in before it
/// makes anything with it (waits for them if the worker is putting them in).
fn device_made(hr: HRESULT) {
    if hr >= 0 && !EARLY.swap(true, Ordering::SeqCst) {
        let _ = breaker::guard("overlay.early", || match install() {
            Ok(()) => log::info!("overlay: hooked DirectComposition as Discord set it up"),
            Err(e) => {
                log::warn!("overlay: couldn't hook DirectComposition as Discord set it up: {e}")
            }
        });
    }
}

/// Run on the worker thread at start-up (not from `DllMain`: it loads and
/// creates Direct3D objects).
pub fn start() {
    let state = match arm() {
        Arm::Off => OverlayState::Off,
        Arm::AutoDisabled => OverlayState::AutoDisabled,
        Arm::On => start_drawing(),
    };
    let _ = STATE.set(state);
}

fn start_drawing() -> OverlayState {
    spawn_window_tracker();
    // Usually already in: Discord created its DirectComposition device
    // through Cinder's import hook (see `arm_at_startup`).
    match install() {
        Ok(()) => {
            log::info!("overlay: drawing inside Discord's window is on");
            match breaker::guard("overlay.page_area", install_page_area).unwrap_or(Err("panicked".into())) {
                Ok(()) => {
                    sidebar_click::IN_PAGE.store(true, Ordering::SeqCst);
                    log::info!("overlay: Cinder's rows now open their pages inside Discord's settings");
                    crate::page_view::start();
                }
                Err(e) => log::warn!("overlay: can't find Discord's settings page, so Cinder's rows open the window: {e}"),
            }
            OverlayState::Applied
        }
        Err(e) => {
            // Not a crash: the next start shouldn't switch drawing off.
            if let Some(m) = marker() {
                let _ = std::fs::remove_file(m);
            }
            log::warn!("overlay: not installed: {e}");
            OverlayState::Failed(e)
        }
    }
}

/// Find where Discord's settings page is drawn, and hook it.
fn install_page_area() -> Result<(), String> {
    let module = crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
    let pe = module
        .parse()
        .map_err(|e| format!("can't read Discord's image: {e}"))?;
    let t0 = std::time::Instant::now();
    let l = page_area::locate_cached(&pe, module.base as u64)?;
    page_area::install(module.base as usize, &l)?;
    // The sidebar's own pieces, to make the borrowed pages look like Cinder's.
    // Found at start-up, before the sidebar was patched.
    let found = crate::sidebar::found().ok_or("Cinder's sidebar rows aren't in")?;
    let nav = crate::page_nav::locate_cached(&pe, found.sidebar_fn, found.label_fn)?;
    crate::page_nav::install(module.base as usize, &nav)?;
    log::info!(
        "overlay: found the settings views and pages in {} ms",
        t0.elapsed().as_millis()
    );
    Ok(())
}

/// Run from `DllMain` at process detach (normal exit only). No allocation.
pub fn on_exit() {
    if let Some(w) = MARKER_W.get() {
        unsafe { windows_sys::Win32::Storage::FileSystem::DeleteFileW(w.as_ptr()) };
    }
}

// ------------------------------------------------------------- probe ---

/// A throwaway Direct3D 11 device.
unsafe fn test_device() -> Result<Com, String> {
    type CreateDevice = unsafe extern "system" fn(
        Obj,
        u32,
        *mut c_void,
        u32,
        *const u32,
        u32,
        u32,
        *mut Obj,
        *mut u32,
        *mut Obj,
    ) -> HRESULT;
    let create_device: CreateDevice =
        std::mem::transmute(proc_address("d3d11.dll", b"D3D11CreateDevice\0")?);
    let mut hr = -1;
    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device: Obj = std::ptr::null_mut();
        hr = create_device(
            std::ptr::null_mut(),
            driver,
            std::ptr::null_mut(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            std::ptr::null(),
            0,
            D3D11_SDK_VERSION,
            &mut device,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        if hr >= 0 && !device.is_null() {
            return Ok(Com(device));
        }
    }
    Err(format!("can't create a Direct3D 11 device ({hr:#x})"))
}

/// A composition swap chain of `w`×`h` on `device`.
unsafe fn test_swap_chain_on(device: &Com, w: u32, h: u32) -> Result<Com, String> {
    type CreateFactory2 = unsafe extern "system" fn(u32, *const GUID, *mut Obj) -> HRESULT;
    type CreateForComposition =
        unsafe extern "system" fn(Obj, Obj, *const SwapChainDesc1, Obj, *mut Obj) -> HRESULT;
    let create_factory: CreateFactory2 =
        std::mem::transmute(proc_address("dxgi.dll", b"CreateDXGIFactory2\0")?);
    let mut factory: Obj = std::ptr::null_mut();
    let hr = create_factory(0, &IID_IDXGIFACTORY2, &mut factory);
    if hr < 0 || factory.is_null() {
        return Err(format!("can't create a DXGI factory ({hr:#x})"));
    }
    let factory = Com(factory);
    let desc = SwapChainDesc1 {
        width: w,
        height: h,
        format: DXGI_FORMAT_B8G8R8A8_UNORM,
        stereo: 0,
        sample_count: 1,
        sample_quality: 0,
        buffer_usage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        buffer_count: 2,
        scaling: 0,
        swap_effect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        alpha_mode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        flags: 0,
    };
    let create: CreateForComposition = method(factory.0, FACTORY2_CREATE_FOR_COMPOSITION);
    let mut sc: Obj = std::ptr::null_mut();
    let hr = create(factory.0, device.0, &desc, std::ptr::null_mut(), &mut sc);
    if hr < 0 || sc.is_null() {
        return Err(format!("can't create a test swap chain ({hr:#x})"));
    }
    Ok(Com(sc))
}

/// A DirectComposition desktop device on `device`, made the way Phoenix makes its own.
unsafe fn test_dcomp_device(device: &Com) -> Result<Com, String> {
    type CreateDevice3 = unsafe extern "system" fn(Obj, *const GUID, *mut Obj) -> HRESULT;
    let create: CreateDevice3 =
        std::mem::transmute(proc_address("dcomp.dll", b"DCompositionCreateDevice3\0")?);
    let mut dcomp: Obj = std::ptr::null_mut();
    let hr = create(device.0, &IID_IDCOMPOSITIONDESKTOPDEVICE, &mut dcomp);
    if hr < 0 || dcomp.is_null() {
        return Err(format!("can't create a DirectComposition device ({hr:#x})"));
    }
    Ok(Com(dcomp))
}

/// A v1 DirectComposition device (`DCompositionCreateDevice`) on `device`,
/// as GPUI makes its renderer's.
unsafe fn test_dcomp_device_v1(device: &Com) -> Result<Com, String> {
    type CreateDevice = unsafe extern "system" fn(Obj, *const GUID, *mut Obj) -> HRESULT;
    let create: CreateDevice =
        std::mem::transmute(proc_address("dcomp.dll", b"DCompositionCreateDevice\0")?);
    let dxgi = query(device.0, &IID_IDXGIDEVICE).ok_or("the device isn't a DXGI device")?;
    let mut dcomp: Obj = std::ptr::null_mut();
    let hr = create(
        dxgi.0,
        &crate::dcomp_layer::IID_IDCOMPOSITIONDEVICE,
        &mut dcomp,
    );
    if hr < 0 || dcomp.is_null() {
        return Err(format!(
            "can't create a v1 DirectComposition device ({hr:#x})"
        ));
    }
    Ok(Com(dcomp))
}

/// A surface (or virtual surface) of `w`×`h` on a DirectComposition device
/// (the slots are the same on v1 and desktop devices).
unsafe fn test_surface(dcomp: &Com, virtual_surface: bool, w: u32, h: u32) -> Result<Com, String> {
    let slot = if virtual_surface {
        DCOMP2_CREATE_VIRTUAL_SURFACE
    } else {
        DCOMP2_CREATE_SURFACE
    };
    let create: CreateSurfaceFn = method(dcomp.0, slot);
    let mut s: Obj = std::ptr::null_mut();
    let hr = create(
        dcomp.0,
        w,
        h,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_ALPHA_MODE_PREMULTIPLIED,
        &mut s,
    );
    if hr < 0 || s.is_null() {
        return Err(format!("can't create a test surface ({hr:#x})"));
    }
    Ok(Com(s))
}

/// Code addresses of the methods Cinder hooks.
struct Methods {
    present: usize,
    present1: usize,
    create_surface: usize,
    create_virtual_surface: usize,
    resize: usize,
    begin_draw: usize,
    end_draw: usize,
    /// The virtual surface's, if it has its own.
    begin_draw_v: Option<usize>,
    end_draw_v: Option<usize>,
    commit: usize,
    set_content: usize,
    /// A v1 device's: create surface, create virtual surface, commit, a visual's SetContent.
    v1: [usize; 4],
}

unsafe fn find_methods() -> Result<Methods, String> {
    let device = test_device()?;
    let sc = test_swap_chain_on(&device, 64, 64)?;
    let dcomp = test_dcomp_device(&device)?;
    let surface = test_surface(&dcomp, false, 64, 64)?;
    let vsurface = test_surface(&dcomp, true, 64, 64)?;
    let (begin_draw, end_draw) = (
        method::<usize>(surface.0, SURF_BEGIN_DRAW),
        method::<usize>(surface.0, SURF_END_DRAW),
    );
    let (bv, ev) = (
        method::<usize>(vsurface.0, SURF_BEGIN_DRAW),
        method::<usize>(vsurface.0, SURF_END_DRAW),
    );
    let visual = crate::dcomp_layer::create_visual(dcomp.0)?;
    let v1 = test_dcomp_device_v1(&device)?;
    let v1_visual = crate::dcomp_layer::create_visual_v1(v1.0)?;
    Ok(Methods {
        v1: [
            method(v1.0, DCOMP2_CREATE_SURFACE),
            method(v1.0, DCOMP2_CREATE_VIRTUAL_SURFACE),
            method(v1.0, crate::dcomp_layer::DEV_COMMIT),
            method(v1_visual.0, crate::dcomp_layer::VIS_SET_CONTENT),
        ],
        commit: method(dcomp.0, crate::dcomp_layer::DEV_COMMIT),
        set_content: method(visual.0, crate::dcomp_layer::VIS_SET_CONTENT),
        present: method(sc.0, SC_PRESENT),
        present1: method(sc.0, SC_PRESENT1),
        create_surface: method(dcomp.0, DCOMP2_CREATE_SURFACE),
        create_virtual_surface: method(dcomp.0, DCOMP2_CREATE_VIRTUAL_SURFACE),
        resize: method(vsurface.0, VSURF_RESIZE),
        begin_draw,
        end_draw,
        begin_draw_v: (bv != begin_draw).then_some(bv),
        end_draw_v: (ev != end_draw).then_some(ev),
    })
}

// ----------------------------------------------------------- install ---

type PresentFn = unsafe extern "system" fn(Obj, u32, u32) -> HRESULT;
type Present1Fn = unsafe extern "system" fn(Obj, u32, u32, *const c_void) -> HRESULT;
type CreateSurfaceFn = unsafe extern "system" fn(Obj, u32, u32, u32, u32, *mut Obj) -> HRESULT;
type ResizeFn = unsafe extern "system" fn(Obj, u32, u32) -> HRESULT;
type BeginDrawFn =
    unsafe extern "system" fn(Obj, *const RECT, *const GUID, *mut Obj, *mut POINT) -> HRESULT;
type EndDrawFn = unsafe extern "system" fn(Obj) -> HRESULT;

// The original code behind each hook.
static PRESENT: AtomicUsize = AtomicUsize::new(0);
static PRESENT1: AtomicUsize = AtomicUsize::new(0);
static CREATE_SURFACE: AtomicUsize = AtomicUsize::new(0);
static CREATE_VIRTUAL_SURFACE: AtomicUsize = AtomicUsize::new(0);
static RESIZE: AtomicUsize = AtomicUsize::new(0);
static BEGIN_DRAW: AtomicUsize = AtomicUsize::new(0);
static END_DRAW: AtomicUsize = AtomicUsize::new(0);
static BEGIN_DRAW_V: AtomicUsize = AtomicUsize::new(0);
static END_DRAW_V: AtomicUsize = AtomicUsize::new(0);
static COMMIT: AtomicUsize = AtomicUsize::new(0);
static SET_CONTENT: AtomicUsize = AtomicUsize::new(0);
// The same for v1 devices (`DCompositionCreateDevice`, IDCompositionDevice),
// whose methods are separate code: GPUI's renderer uses one.
static CREATE_SURFACE_V1: AtomicUsize = AtomicUsize::new(0);
static CREATE_VIRTUAL_SURFACE_V1: AtomicUsize = AtomicUsize::new(0);
static COMMIT_V1: AtomicUsize = AtomicUsize::new(0);
static SET_CONTENT_V1: AtomicUsize = AtomicUsize::new(0);

static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();

fn install() -> Result<(), String> {
    INSTALLED.get_or_init(install_once).clone()
}

fn install_once() -> Result<(), String> {
    let m = unsafe { find_methods()? };
    let mut plan: Vec<(usize, usize, &'static AtomicUsize, &str)> = vec![
        (
            m.present,
            present_hook as *const () as usize,
            &PRESENT,
            "Present",
        ),
        (
            m.present1,
            present1_hook as *const () as usize,
            &PRESENT1,
            "Present1",
        ),
        (
            m.create_surface,
            create_surface_hook as *const () as usize,
            &CREATE_SURFACE,
            "CreateSurface",
        ),
        (
            m.create_virtual_surface,
            create_virtual_surface_hook as *const () as usize,
            &CREATE_VIRTUAL_SURFACE,
            "CreateVirtualSurface",
        ),
        (
            m.resize,
            resize_hook as *const () as usize,
            &RESIZE,
            "Resize",
        ),
        (
            m.begin_draw,
            begin_draw_hook as *const () as usize,
            &BEGIN_DRAW,
            "BeginDraw",
        ),
        (
            m.end_draw,
            end_draw_hook as *const () as usize,
            &END_DRAW,
            "EndDraw",
        ),
        (
            m.commit,
            commit_hook as *const () as usize,
            &COMMIT,
            "Commit",
        ),
        (
            m.set_content,
            set_content_hook as *const () as usize,
            &SET_CONTENT,
            "SetContent",
        ),
    ];
    let v1_hooks: [(usize, &'static AtomicUsize, &str); 4] = [
        (
            create_surface_v1_hook as *const () as usize,
            &CREATE_SURFACE_V1,
            "CreateSurface (v1)",
        ),
        (
            create_virtual_surface_v1_hook as *const () as usize,
            &CREATE_VIRTUAL_SURFACE_V1,
            "CreateVirtualSurface (v1)",
        ),
        (
            commit_v1_hook as *const () as usize,
            &COMMIT_V1,
            "Commit (v1)",
        ),
        (
            set_content_v1_hook as *const () as usize,
            &SET_CONTENT_V1,
            "SetContent (v1)",
        ),
    ];
    for (target, (hook, original, name)) in m.v1.into_iter().zip(v1_hooks) {
        if !plan.iter().any(|p| p.0 == target) {
            plan.push((target, hook, original, name));
        }
    }
    if let Some(f) = m.begin_draw_v {
        plan.push((
            f,
            begin_draw_v_hook as *const () as usize,
            &BEGIN_DRAW_V,
            "BeginDraw (virtual)",
        ));
    }
    if let Some(f) = m.end_draw_v {
        plan.push((
            f,
            end_draw_v_hook as *const () as usize,
            &END_DRAW_V,
            "EndDraw (virtual)",
        ));
    }
    let mut detours: Vec<&'static RawDetour> = Vec::new();
    for &(target, hook, original, name) in &plan {
        let d = unsafe { RawDetour::new(target as *const (), hook as *const ()) }
            .map_err(|e| format!("can't build the {name} hook: {e}"))?;
        let d: &'static RawDetour = Box::leak(Box::new(d));
        original.store(d.trampoline() as *const () as usize, Ordering::SeqCst);
        detours.push(d);
    }
    // Discord's render thread may be inside one of these right now: write the
    // patches with every other thread suspended. No allocation in here, and
    // all or nothing.
    let failed = {
        let _freeze = ThreadFreeze::all_other_threads();
        let mut failed = None;
        for (i, d) in detours.iter().enumerate() {
            if unsafe { d.enable() }.is_err() {
                failed = Some(i);
                for done in &detours[..i] {
                    let _ = unsafe { done.disable() };
                }
                break;
            }
        }
        failed
    };
    if let Some(i) = failed {
        return Err(format!("can't enable the {} hook", plan[i].3));
    }
    let names: Vec<&str> = plan.iter().map(|p| p.3).collect();
    log::info!("overlay: hooked {}", names.join(", "));
    Ok(())
}

// -------------------------------------------------------- main window ---

/// Client size of Discord's main window, in pixels (0 = unknown).
static MAIN_W: AtomicU32 = AtomicU32::new(0);
static MAIN_H: AtomicU32 = AtomicU32::new(0);
static MAIN_HWND: AtomicUsize = AtomicUsize::new(0);

/// Discord's main window, once seen (null before).
pub(crate) fn main_hwnd() -> HWND {
    MAIN_HWND.load(Ordering::Relaxed) as HWND
}

fn main_size() -> (u32, u32) {
    (
        MAIN_W.load(Ordering::Relaxed),
        MAIN_H.load(Ordering::Relaxed),
    )
}

/// Keep [`MAIN_W`]/[`MAIN_H`] current: the largest visible, unowned top-level
/// window of this process that isn't Cinder's own.
pub(crate) fn spawn_window_tracker() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(spawn_tracker_thread);
}

fn spawn_tracker_thread() {
    let _ = std::thread::Builder::new()
        .name("cinder-overlay".into())
        .spawn(|| loop {
            let _ = breaker::guard("overlay.track", track_main_window);
            std::thread::sleep(Duration::from_millis(250));
        });
}

fn track_main_window() {
    struct Best {
        pid: u32,
        ours: HWND,
        size: (u32, u32),
        hwnd: HWND,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let best = &mut *(lp as *mut Best);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != best.pid
            || hwnd == best.ours
            || IsWindowVisible(hwnd) == 0
            || IsIconic(hwnd) != 0
            || !GetWindow(hwnd, GW_OWNER).is_null()
        {
            return TRUE;
        }
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetClientRect(hwnd, &mut r) != 0 {
            let size = (
                (r.right - r.left).max(0) as u32,
                (r.bottom - r.top).max(0) as u32,
            );
            if size.0 as u64 * size.1 as u64 > best.size.0 as u64 * best.size.1 as u64 {
                best.size = size;
                best.hwnd = hwnd;
            }
        }
        TRUE
    }
    let mut best = Best {
        pid: unsafe { GetCurrentProcessId() },
        ours: crate::ui::settings_hwnd(),
        size: (0, 0),
        hwnd: std::ptr::null_mut(),
    };
    unsafe { EnumWindows(Some(each), &mut best as *mut Best as LPARAM) };
    if (best.size.0, best.size.1) != main_size() {
        log::info!(
            "overlay: Discord's window is {}x{}",
            best.size.0,
            best.size.1
        );
    }
    MAIN_W.store(best.size.0, Ordering::Relaxed);
    MAIN_H.store(best.size.1, Ordering::Relaxed);
    if !best.hwnd.is_null() {
        MAIN_HWND.store(best.hwnd as usize, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------- surfaces ---

/// The DirectComposition surfaces Discord made: (surface, w, h, device; 0
/// when made before the hooks).
static SURFACES: Mutex<Vec<(usize, u32, u32, usize)>> = Mutex::new(Vec::new());
static SURFACES_LOGGED: AtomicU32 = AtomicU32::new(0);
static DRAWS_LOGGED: AtomicU32 = AtomicU32::new(0);

/// `device`: the one that made it, if known (a resize keeps what's known).
fn note_surface(s: Obj, w: u32, h: u32, device: Option<Obj>, what: &str) {
    let Ok(mut v) = SURFACES.lock() else { return };
    let known = v.iter().find(|e| e.0 == s as usize).map_or(0, |e| e.3);
    v.retain(|e| e.0 != s as usize);
    if v.len() >= MAX_SURFACES {
        v.remove(0);
    }
    v.push((s as usize, w, h, device.map_or(known, |d| d as usize)));
    drop(v);
    if SURFACES_LOGGED.fetch_add(1, Ordering::Relaxed) < LOG_FIRST {
        let (mw, mh) = main_size();
        log::info!(
            "overlay: {what} {w}x{h} at {:#x} (window {mw}x{mh})",
            s as usize
        );
    }
}

fn surface_size(s: Obj) -> Option<(u32, u32)> {
    let v = SURFACES.lock().ok()?;
    v.iter().find(|e| e.0 == s as usize).map(|e| (e.1, e.2))
}

fn surface_device(s: Obj) -> usize {
    SURFACES
        .lock()
        .ok()
        .and_then(|v| v.iter().find(|e| e.0 == s as usize).map(|e| e.3))
        .unwrap_or(0)
}

/// A device's `CreateSurface`/`CreateVirtualSurface`, through `original`.
// The COM method's own arguments, plus which original to call.
#[allow(clippy::too_many_arguments)]
unsafe fn surface_made(
    original: &AtomicUsize,
    dev: Obj,
    w: u32,
    h: u32,
    fmt: u32,
    alpha: u32,
    out: *mut Obj,
    what: &str,
) -> HRESULT {
    let original: CreateSurfaceFn = std::mem::transmute(original.load(Ordering::Relaxed));
    let hr = original(dev, w, h, fmt, alpha, out);
    if hr >= 0 && !out.is_null() {
        let s = *out;
        let _ = breaker::guard("overlay.surface", || note_surface(s, w, h, Some(dev), what));
    }
    hr
}

unsafe extern "system" fn create_surface_hook(
    dev: Obj,
    w: u32,
    h: u32,
    fmt: u32,
    alpha: u32,
    out: *mut Obj,
) -> HRESULT {
    surface_made(&CREATE_SURFACE, dev, w, h, fmt, alpha, out, "surface")
}

unsafe extern "system" fn create_virtual_surface_hook(
    dev: Obj,
    w: u32,
    h: u32,
    fmt: u32,
    alpha: u32,
    out: *mut Obj,
) -> HRESULT {
    surface_made(
        &CREATE_VIRTUAL_SURFACE,
        dev,
        w,
        h,
        fmt,
        alpha,
        out,
        "virtual surface",
    )
}

unsafe extern "system" fn create_surface_v1_hook(
    dev: Obj,
    w: u32,
    h: u32,
    fmt: u32,
    alpha: u32,
    out: *mut Obj,
) -> HRESULT {
    surface_made(
        &CREATE_SURFACE_V1,
        dev,
        w,
        h,
        fmt,
        alpha,
        out,
        "surface (v1 device)",
    )
}

unsafe extern "system" fn create_virtual_surface_v1_hook(
    dev: Obj,
    w: u32,
    h: u32,
    fmt: u32,
    alpha: u32,
    out: *mut Obj,
) -> HRESULT {
    surface_made(
        &CREATE_VIRTUAL_SURFACE_V1,
        dev,
        w,
        h,
        fmt,
        alpha,
        out,
        "virtual surface (v1 device)",
    )
}

unsafe extern "system" fn resize_hook(s: Obj, w: u32, h: u32) -> HRESULT {
    let original: ResizeFn = std::mem::transmute(RESIZE.load(Ordering::Relaxed));
    let hr = original(s, w, h);
    if hr >= 0 {
        let _ = breaker::guard("overlay.surface", || {
            note_surface(s, w, h, None, "resized surface")
        });
    }
    hr
}

/// A draw on Discord's main surface between `BeginDraw` and `EndDraw`.
#[derive(Clone, Copy)]
struct Pending {
    surface: Obj,
    /// The texture Discord draws into (our own reference).
    texture: Obj,
    /// The part of the surface being drawn, in surface pixels.
    rect: RECT,
    /// Where `rect`'s top-left is in the texture.
    offset: POINT,
    size: (u32, u32),
}

thread_local! {
    static PENDING: Cell<Option<Pending>> = const { Cell::new(None) };
}

unsafe extern "system" fn begin_draw_hook(
    s: Obj,
    rect: *const RECT,
    iid: *const GUID,
    obj: *mut Obj,
    off: *mut POINT,
) -> HRESULT {
    let original: BeginDrawFn = std::mem::transmute(BEGIN_DRAW.load(Ordering::Relaxed));
    let hr = original(s, rect, iid, obj, off);
    after_begin_draw(hr, s, rect, obj, off);
    hr
}

unsafe extern "system" fn begin_draw_v_hook(
    s: Obj,
    rect: *const RECT,
    iid: *const GUID,
    obj: *mut Obj,
    off: *mut POINT,
) -> HRESULT {
    let original: BeginDrawFn = std::mem::transmute(BEGIN_DRAW_V.load(Ordering::Relaxed));
    let hr = original(s, rect, iid, obj, off);
    after_begin_draw(hr, s, rect, obj, off);
    hr
}

unsafe extern "system" fn end_draw_hook(s: Obj) -> HRESULT {
    before_end_draw(s);
    let original: EndDrawFn = std::mem::transmute(END_DRAW.load(Ordering::Relaxed));
    original(s)
}

unsafe extern "system" fn end_draw_v_hook(s: Obj) -> HRESULT {
    before_end_draw(s);
    let original: EndDrawFn = std::mem::transmute(END_DRAW_V.load(Ordering::Relaxed));
    original(s)
}

/// After Discord's `BeginDraw`: if this is the main window's surface, keep
/// what's needed to draw into it at `EndDraw`.
fn after_begin_draw(hr: HRESULT, s: Obj, rect: *const RECT, obj: *mut Obj, off: *mut POINT) {
    if hr < 0 || obj.is_null() || off.is_null() || STOPPED.load(Ordering::Relaxed) {
        return;
    }
    let _ = breaker::guard("overlay.begin", || unsafe {
        // A stale one (Discord never called EndDraw) is let go.
        if let Some(p) = PENDING.with(|c| c.take()) {
            release(p.texture);
        }
        let main = main_size();
        // A surface made before the hooks went in has no known size; one
        // that Discord redraws whole at exactly the window's size is its window's.
        let size = surface_size(s).or_else(|| {
            let whole = !rect.is_null()
                && ((*rect).left, (*rect).top, (*rect).right, (*rect).bottom)
                    == (0, 0, main.0 as i32, main.1 as i32);
            (whole && main.0 > 0).then(|| {
                note_surface(s, main.0, main.1, None, "surface seen drawn whole");
                main
            })
        });
        let full = size.map(|(w, h)| RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        });
        let r = if rect.is_null() { full } else { Some(*rect) };
        if DRAWS_LOGGED.fetch_add(1, Ordering::Relaxed) < LOG_FIRST {
            let rs = r
                .map(|r| {
                    format!(
                        "{},{} {}x{}",
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top
                    )
                })
                .unwrap_or("?".into());
            log::info!(
                "overlay: BeginDraw on {:#x}: surface {size:?}, update {rs}, offset {},{} (window {}x{})",
                s as usize,
                (*off).x,
                (*off).y,
                main.0,
                main.1
            );
        }
        let (Some(size), Some(r)) = (size, r) else {
            return;
        };
        if main.0 == 0 || size != main {
            return;
        }
        page_area::drawing();
        note_main(s);
        let Some(tex) = query(*obj, &IID_ID3D11TEXTURE2D) else {
            return;
        };
        let texture = tex.0;
        std::mem::forget(tex); // the reference moves into PENDING
        PENDING.with(|c| {
            c.set(Some(Pending {
                surface: s,
                texture,
                rect: r,
                offset: *off,
                size,
            }))
        });
    });
}

/// Before Discord's `EndDraw`: draw into the texture Discord drew into.
fn before_end_draw(s: Obj) {
    let Some(p) = PENDING.with(|c| c.take()) else {
        return;
    };
    if p.surface != s {
        unsafe { release(p.texture) };
        return;
    }
    MAIN_DRAWN.with(|c| c.set(true));
    let tex = Com(p.texture);
    settings_closing();
    let frame = page_area::current();
    let area = breaker::guard("overlay.track", || open_area(&frame, Some(p.rect)))
        .ok()
        .flatten();
    publish_view(area, &frame);
    let plan = plan(area, SHOWN_ROW.load(Ordering::Relaxed));
    // Only inside the part being drawn: the rest of the surface keeps what it has.
    let (dx, dy) = (p.offset.x - p.rect.left, p.offset.y - p.rect.top);
    let clipped: Vec<([f32; 4], Vec<RECT>)> = plan
        .into_iter()
        .map(|(color, rects)| {
            let rects = rects
                .into_iter()
                .filter_map(|r| intersect(r, p.rect))
                .map(|c| RECT {
                    left: c.left + dx,
                    top: c.top + dy,
                    right: c.right + dx,
                    bottom: c.bottom + dy,
                })
                .collect();
            (color, rects)
        })
        .filter(|(_, rects): &([f32; 4], Vec<RECT>)| !rects.is_empty())
        .collect();
    if clipped.is_empty() {
        return;
    }
    record(
        breaker::guard("overlay.draw", || unsafe { fill(tex.0, &clipped) })
            .unwrap_or(Err("panicked")),
        p.size,
    );
}

/// A view's bounds in surface pixels.
fn to_px(b: page_area::Bounds, scale: f32) -> Option<RECT> {
    let [x, y, w, h] = b.map(|v| v * scale);
    let ok = [x, y, w, h]
        .iter()
        .all(|v| v.is_finite() && v.abs() < 100_000.0)
        && w >= 1.0
        && h >= 1.0;
    ok.then(|| RECT {
        left: x.round() as i32,
        top: y.round() as i32,
        right: (x + w).round() as i32,
        bottom: (y + h).round() as i32,
    })
}

/// The window's scale factor, if the one Discord reported is believable.
fn scale_of(frame: &page_area::Frame) -> f32 {
    if (0.25..=16.0).contains(&frame.scale) {
        frame.scale
    } else {
        1.0
    }
}

/// What to draw this frame, in surface pixels, in drawing order:
/// (colour, rectangles). `area` is the settings page area, if on screen.
fn plan(area: Option<RECT>, shown_row: u8) -> Vec<([f32; 4], Vec<RECT>)> {
    match (area, sidebar_click::target(shown_row)) {
        (Some(area), Some(_)) => vec![(panel(), vec![area])],
        _ => Vec::new(),
    }
}

thread_local! {
    /// The page area while the settings are on screen, in surface pixels.
    static OPEN_AREA: Cell<Option<RECT>> = const { Cell::new(None) };
    /// What was last described in the log.
    static LOGGED: Cell<Option<(Option<RECT>, u8)>> = const { Cell::new(None) };
}
static VIEWS_LOGGED: AtomicU32 = AtomicU32::new(0);

/// How much of `r` lies inside `cover`, from 0 to 1.
fn covered(r: RECT, cover: RECT) -> f32 {
    let area = |r: RECT| ((r.right - r.left).max(0) as f32) * ((r.bottom - r.top).max(0) as f32);
    match intersect(r, cover) {
        Some(i) if area(r) > 0.0 => area(i) / area(r),
        _ => 0.0,
    }
}

thread_local! {
    /// In the frame being drawn: (frame, the page area was redrawn whole,
    /// the sidebar was).
    static CLOSING: Cell<(u64, bool, bool)> = const { Cell::new((0, false, false)) };
}

/// Whether Discord redrawing `update` (without laying out any settings view)
/// means the settings closed: in this frame, both the page area `area` and
/// the settings sidebar have been redrawn (almost) whole. Switching pages
/// redraws the page area but not the sidebar; closing redraws everything
/// the settings covered, perhaps in more than one piece. And only shortly
/// after a key press: Discord also repaints everything without laying
/// anything out, e.g. when its window is uncovered or a page opens. (Esc,
/// the close button and clicks outside the settings hide Cinder's page as
/// they happen: see `page_view`.)
fn closing(frame: &page_area::Frame, scale: f32, area: RECT, update: RECT) -> bool {
    let (id, mut page, mut sidebar) = CLOSING.with(|c| c.get());
    if id != frame.id {
        (page, sidebar) = (false, false);
    }
    page |= covered(area, update) >= CLOSED_COVER;
    let sidebar_px = frame.last[page_area::SIDEBAR_VIEW].and_then(|b| to_px(b, scale));
    sidebar |= sidebar_px.is_none_or(|s| covered(s, update) >= CLOSED_COVER);
    CLOSING.with(|c| c.set((frame.id, page, sidebar)));
    page && sidebar
        && frame.views.iter().all(Option::is_none)
        && crate::page_view::dismissed_recently()
}

/// Where the settings page area is on screen, if it is. `update` is the part
/// Discord is redrawing (none: don't look for the settings closing). Notices
/// the settings closing, and describes changes in the log.
fn open_area(frame: &page_area::Frame, update: Option<RECT>) -> Option<RECT> {
    let scale = scale_of(frame);
    let area = match frame.views[PAGE_AREA].and_then(|b| to_px(b, scale)) {
        Some(a) => {
            OPEN_AREA.with(|c| c.set(Some(a)));
            Some(a)
        }
        None => {
            let last = OPEN_AREA.with(|c| c.get());
            match (last, update) {
                (Some(l), Some(u)) if closing(frame, scale, l, u) => {
                    OPEN_AREA.with(|c| c.set(None));
                    if SHOWN_ROW.swap(NO_ROW, Ordering::Relaxed) != NO_ROW {
                        log::info!(
                            "overlay: the settings closed (redrawn at {},{} {}x{}); Cinder's page is hidden",
                            u.left,
                            u.top,
                            u.right - u.left,
                            u.bottom - u.top
                        );
                    }
                    None
                }
                _ => last,
            }
        }
    };
    let now = (area, SHOWN_ROW.load(Ordering::Relaxed));
    let same = LOGGED
        .with(|c| c.get())
        .is_some_and(|(a, r)| same_rect(a, now.0) && r == now.1);
    if !same && VIEWS_LOGGED.fetch_add(1, Ordering::Relaxed) < LOG_VIEWS {
        LOGGED.with(|c| c.set(Some(now)));
        let page = sidebar_click::target(now.1)
            .map(|p| format!("{p:?}"))
            .unwrap_or_else(|| "none".into());
        let at = area
            .map(|r| {
                format!(
                    "{},{} {}x{}",
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top
                )
            })
            .unwrap_or_else(|| "not on screen".into());
        log::info!(
            "overlay: settings page area {at} (scale {:.2}); Cinder page: {page}",
            frame.scale
        );
    }
    area
}

fn same_rect(a: Option<RECT>, b: Option<RECT>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
        }
        (None, None) => true,
        _ => false,
    }
}

fn intersect(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.left < r.right && r.top < r.bottom).then_some(r)
}

// ------------------------------------------------------------- layer ---

/// Discord's window surface (the one drawn on) and the device that made it.
static MAIN_SURFACE: AtomicUsize = AtomicUsize::new(0);
static MAIN_DEVICE: AtomicUsize = AtomicUsize::new(0);

fn note_main(s: Obj) {
    if MAIN_SURFACE.swap(s as usize, Ordering::Relaxed) == s as usize {
        return;
    }
    let dev = surface_device(s);
    MAIN_DEVICE.store(dev, Ordering::Relaxed);
    if dev == 0 {
        log::info!(
            "overlay: Discord's window surface {:#x} wasn't seen being made; its device comes from its next commit",
            s as usize
        );
    } else {
        log::info!(
            "overlay: Discord's window surface is {:#x}, on device {dev:#x}",
            s as usize
        );
    }
}

/// Input closed the settings since the last frame (Discord has handled it
/// by now): Cinder's page goes with this frame.
fn settings_closing() {
    if crate::page_view::take_close() && SHOWN_ROW.swap(NO_ROW, Ordering::Relaxed) != NO_ROW {
        log::info!("overlay: the settings are closing; Cinder's page is hidden");
    }
}

/// Tell the page thread where the page area is this frame.
fn publish_view(area: Option<RECT>, frame: &page_area::Frame) {
    let scale = scale_of(frame);
    let row = SHOWN_ROW.load(Ordering::Relaxed);
    // The settings' sidebar: with the page area, where the settings are on
    // screen (and their header with the close button).
    if let Some(sidebar) = frame.last[page_area::SIDEBAR_VIEW].and_then(|b| to_px(b, scale)) {
        crate::page_view::set_settings_sidebar(sidebar);
    }
    crate::page_view::set_view(area.map(|area| crate::page_view::View { area, scale, row }));
}

type SetContentFn = unsafe extern "system" fn(Obj, Obj) -> HRESULT;
type CommitFn = unsafe extern "system" fn(Obj) -> HRESULT;

/// What each visual shows: (content, the visual showing it).
static CONTENTS: Mutex<Vec<(usize, Com)>> = Mutex::new(Vec::new());
const MAX_CONTENTS: usize = 256;

unsafe extern "system" fn set_content_hook(visual: Obj, content: Obj) -> HRESULT {
    content_set(&SET_CONTENT, visual, content)
}

unsafe extern "system" fn set_content_v1_hook(visual: Obj, content: Obj) -> HRESULT {
    content_set(&SET_CONTENT_V1, visual, content)
}

unsafe fn content_set(original: &AtomicUsize, visual: Obj, content: Obj) -> HRESULT {
    let original: SetContentFn = std::mem::transmute(original.load(Ordering::Relaxed));
    let hr = original(visual, content);
    if hr >= 0 && !visual.is_null() {
        let _ = breaker::guard("overlay.content", || note_content(visual, content));
    }
    hr
}

fn note_content(visual: Obj, content: Obj) {
    let Ok(mut c) = CONTENTS.lock() else { return };
    // Released after the lock is let go.
    let mut gone: Vec<(usize, Com)> = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if c[i].1 .0 == visual {
            gone.push(c.remove(i));
        } else {
            i += 1;
        }
    }
    if !content.is_null() {
        if c.len() >= MAX_CONTENTS {
            gone.push(c.remove(0));
        }
        c.push((content as usize, unsafe { Com::add(visual) }));
    }
    drop(c);
    drop(gone);
}

/// The visual showing `content`, if one does.
fn content_visual(content: usize) -> Option<Com> {
    let c = CONTENTS.lock().ok()?;
    c.iter()
        .rev()
        .find(|e| e.0 == content)
        .map(|e| unsafe { Com::add(e.1 .0) })
}

/// Cinder's visual in Discord's tree.
struct Layer {
    /// Discord's device it was made on.
    device: usize,
    visual: Com,
    /// Discord's visual it's a child of, while shown.
    parent: Option<Com>,
    content: Option<Com>,
    bounds: Option<(i32, i32, i32, i32)>,
}

static LAYER: Mutex<Option<Layer>> = Mutex::new(None);
static LAYER_ERRORS: AtomicU32 = AtomicU32::new(0);
static LAYER_STOPPED: AtomicBool = AtomicBool::new(false);
static LAYER_LOGGED: AtomicU32 = AtomicU32::new(0);
static NO_PARENT_LOGGED: AtomicBool = AtomicBool::new(false);
static COMMITS_LOGGED: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn commit_hook(dev: Obj) -> HRESULT {
    before_commit(dev);
    let original: CommitFn = std::mem::transmute(COMMIT.load(Ordering::Relaxed));
    original(dev)
}

unsafe extern "system" fn commit_v1_hook(dev: Obj) -> HRESULT {
    before_commit(dev);
    let original: CommitFn = std::mem::transmute(COMMIT_V1.load(Ordering::Relaxed));
    original(dev)
}

thread_local! {
    /// This thread drew on Discord's window surface since its last commit.
    static MAIN_DRAWN: Cell<bool> = const { Cell::new(false) };
}

fn before_commit(dev: Obj) {
    // Discord commits its window's frame on the thread that drew it, right
    // after: that's the window's device, however its surface was made.
    if MAIN_DRAWN.with(|c| c.replace(false))
        && MAIN_DEVICE.swap(dev as usize, Ordering::Relaxed) != dev as usize
    {
        log::info!(
            "overlay: Discord's window commits on device {:#x}",
            dev as usize
        );
    }
    let main = MAIN_DEVICE.load(Ordering::Relaxed);
    if main != 0 && dev as usize == main && !LAYER_STOPPED.load(Ordering::Relaxed) {
        let r = breaker::guard("overlay.layer", || unsafe { apply_layer(dev) })
            .unwrap_or(Err("panicked".into()));
        match r {
            Ok(()) => LAYER_ERRORS.store(0, Ordering::Relaxed),
            Err(e) => layer_failed(&e),
        }
    } else if main != 0 && COMMITS_LOGGED.fetch_add(1, Ordering::Relaxed) < 3 {
        log::info!(
            "overlay: a commit on device {:#x}, not the window's {main:#x}",
            dev as usize
        );
    }
}

fn layer_failed(e: &str) {
    let n = LAYER_ERRORS.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 3 {
        log::warn!("overlay: showing Cinder's page failed: {e}");
    }
    if n >= MAX_ERRORS && !LAYER_STOPPED.swap(true, Ordering::Relaxed) {
        log::warn!(
            "overlay: stopped showing Cinder's page after repeated failures; the panel stays empty"
        );
        crate::page_view::set_panel(None);
        if let Ok(mut l) = LAYER.lock() {
            if let Some(l) = l.as_mut() {
                if let Some(p) = l.parent.take() {
                    let _ = unsafe { crate::dcomp_layer::remove(p.0, l.visual.0) };
                }
            }
        }
    }
}

/// Right before Discord commits a frame of its window: show, move or hide
/// Cinder's page so it changes in that same frame.
unsafe fn apply_layer(dev: Obj) -> Result<(), String> {
    use crate::dcomp_layer as dl;
    let want = crate::page_view::layer();
    let mut guard = LAYER.lock().map_err(|_| "layer state poisoned")?;
    let Some((rect, chain)) = want else {
        crate::page_view::set_panel(None);
        if let Some(l) = guard.as_mut() {
            if let Some(p) = l.parent.take() {
                dl::remove(p.0, l.visual.0)?;
                if LAYER_LOGGED.fetch_add(1, Ordering::Relaxed) < LOG_VIEWS {
                    log::info!("overlay: Cinder's page is hidden");
                }
            }
        }
        return Ok(());
    };
    let Some(parent) = content_visual(MAIN_SURFACE.load(Ordering::Relaxed)) else {
        if !NO_PARENT_LOGGED.swap(true, Ordering::Relaxed) {
            log::warn!("overlay: no visual shows Discord's window surface; Cinder's page can't be shown, only the panel");
        }
        return Ok(());
    };
    if guard.as_ref().is_some_and(|l| l.device != dev as usize) {
        if let Some(mut old) = guard.take() {
            if let Some(p) = old.parent.take() {
                let _ = dl::remove(p.0, old.visual.0);
            }
        }
    }
    if guard.is_none() {
        *guard = Some(Layer {
            device: dev as usize,
            visual: dl::create_visual(dev)?,
            parent: None,
            content: None,
            bounds: None,
        });
    }
    let Some(l) = guard.as_mut() else {
        return Ok(());
    };
    if l.content.as_ref().map(|c| c.0) != Some(chain.0) {
        dl::set_content(l.visual.0, chain.0)?;
        l.content = Some(chain);
    }
    let b = (rect.left, rect.top, rect.right, rect.bottom);
    if l.bounds != Some(b) {
        dl::set_bounds(l.visual.0, rect)?;
        l.bounds = Some(b);
    }
    if l.parent.as_ref().map(|p| p.0) != Some(parent.0) {
        if let Some(old) = l.parent.take() {
            let _ = dl::remove(old.0, l.visual.0);
        }
        dl::add_on_top(parent.0, l.visual.0)?;
        l.parent = Some(parent);
        if LAYER_LOGGED.fetch_add(1, Ordering::Relaxed) < LOG_VIEWS {
            log::info!(
                "overlay: Cinder's page is on screen at {},{} {}x{}",
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top
            );
        }
    }
    crate::page_view::set_panel(Some(rect));
    Ok(())
}

// -------------------------------------------------------------- draw ---

static DRAWN: AtomicU64 = AtomicU64::new(0);
static LAST_W: AtomicU32 = AtomicU32::new(0);
static LAST_H: AtomicU32 = AtomicU32::new(0);
static ERRORS: AtomicU32 = AtomicU32::new(0);
static STOPPED: AtomicBool = AtomicBool::new(false);

fn record(result: Result<(), &'static str>, size: (u32, u32)) {
    match result {
        Ok(()) => {
            ERRORS.store(0, Ordering::Relaxed);
            if DRAWN.fetch_add(1, Ordering::Relaxed) == 0 {
                log::info!("overlay: first frame drawn ({}x{})", size.0, size.1);
            }
            LAST_W.store(size.0, Ordering::Relaxed);
            LAST_H.store(size.1, Ordering::Relaxed);
        }
        Err(e) => {
            if ERRORS.fetch_add(1, Ordering::Relaxed) + 1 >= MAX_ERRORS {
                STOPPED.store(true, Ordering::Relaxed);
                log::warn!("overlay: stopped drawing after repeated failures (last: {e})");
            }
        }
    }
}

/// Fill rectangles (texture pixels) of `texture`, one colour at a time, in order.
unsafe fn fill(texture: Obj, plan: &[([f32; 4], Vec<RECT>)]) -> Result<(), &'static str> {
    let get_device: unsafe extern "system" fn(Obj, *mut Obj) = method(texture, TEX_GET_DEVICE);
    let mut device: Obj = std::ptr::null_mut();
    get_device(texture, &mut device);
    if device.is_null() {
        return Err("texture has no device");
    }
    let device = Com(device);
    let create_rtv: unsafe extern "system" fn(Obj, Obj, *const c_void, *mut Obj) -> HRESULT =
        method(device.0, DEV_CREATE_RTV);
    let mut rtv: Obj = std::ptr::null_mut();
    if create_rtv(device.0, texture, std::ptr::null(), &mut rtv) < 0 || rtv.is_null() {
        return Err("CreateRenderTargetView failed");
    }
    let rtv = Com(rtv);
    let get_ctx: unsafe extern "system" fn(Obj, *mut Obj) =
        method(device.0, DEV_GET_IMMEDIATE_CONTEXT);
    let mut ctx: Obj = std::ptr::null_mut();
    get_ctx(device.0, &mut ctx);
    if ctx.is_null() {
        return Err("no immediate context");
    }
    let ctx = Com(ctx);
    let ctx1 = query(ctx.0, &IID_ID3D11DEVICECONTEXT1).ok_or("no Direct3D 11.1 context")?;
    let clear_view: unsafe extern "system" fn(Obj, Obj, *const [f32; 4], *const RECT, u32) =
        method(ctx1.0, CTX1_CLEAR_VIEW);
    for (color, rects) in plan {
        if !rects.is_empty() {
            clear_view(ctx1.0, rtv.0, color, rects.as_ptr(), rects.len() as u32);
        }
    }
    Ok(())
}

unsafe extern "system" fn present_hook(sc: Obj, sync: u32, flags: u32) -> HRESULT {
    before_present(sc, flags);
    let original: PresentFn = std::mem::transmute(PRESENT.load(Ordering::Relaxed));
    original(sc, sync, flags)
}

unsafe extern "system" fn present1_hook(
    sc: Obj,
    sync: u32,
    flags: u32,
    params: *const c_void,
) -> HRESULT {
    before_present(sc, flags);
    let original: Present1Fn = std::mem::transmute(PRESENT1.load(Ordering::Relaxed));
    original(sc, sync, flags, params)
}

/// Draw into the frame `sc` is about to show, if it's Discord's main window
/// (the HDR path). Contained: a panic or repeated failures stop drawing.
fn before_present(sc: Obj, flags: u32) {
    if flags & DXGI_PRESENT_TEST != 0 || STOPPED.load(Ordering::Relaxed) {
        return;
    }
    let _ = breaker::guard("overlay.present", || unsafe {
        let mut desc = SwapChainDesc::default();
        let get_desc: unsafe extern "system" fn(Obj, *mut SwapChainDesc) -> HRESULT =
            method(sc, SC_GET_DESC);
        if get_desc(sc, &mut desc) < 0 {
            return;
        }
        let size = (desc.width, desc.height);
        if size.0 == 0 || size != main_size() {
            return; // not Discord's main window (or not known yet)
        }
        settings_closing();
        let frame = page_area::current();
        let area = open_area(&frame, None);
        publish_view(area, &frame);
        let plan = plan(area, SHOWN_ROW.load(Ordering::Relaxed));
        page_area::drawing();
        if plan.is_empty() {
            return;
        }
        let get_device: unsafe extern "system" fn(Obj, *const GUID, *mut Obj) -> HRESULT =
            method(sc, SC_GET_DEVICE);
        let mut device: Obj = std::ptr::null_mut();
        if get_device(sc, &IID_ID3D11DEVICE, &mut device) < 0 || device.is_null() {
            return record(Err("not a Direct3D 11 swap chain"), size);
        }
        release(device);
        let get_buffer: unsafe extern "system" fn(Obj, u32, *const GUID, *mut Obj) -> HRESULT =
            method(sc, SC_GET_BUFFER);
        let mut tex: Obj = std::ptr::null_mut();
        if get_buffer(sc, 0, &IID_ID3D11TEXTURE2D, &mut tex) < 0 || tex.is_null() {
            return record(Err("GetBuffer failed"), size);
        }
        let tex = Com(tex);
        record(fill(tex.0, &plan), size);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::page_area::TEST_STATE as HOOKS;

    fn set_main(w: u32, h: u32) {
        MAIN_W.store(w, Ordering::SeqCst);
        MAIN_H.store(h, Ordering::SeqCst);
    }

    /// Pretend Discord laid out its settings page at `area` (logical px) and
    /// Cinder's first row is selected.
    fn show_page_at(area: page_area::Bounds) {
        page_area::set_for_test([Some(area), None, None, None], 1.0);
        SHOWN_ROW.store(0, Ordering::SeqCst);
    }

    #[test]
    fn plan_covers_the_page_area_only_for_cinder_rows() {
        let area = RECT {
            left: 20,
            top: 40,
            right: 220,
            bottom: 140,
        };
        let p = plan(Some(area), 0);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].0, panel());
        assert!(same_rect(Some(p[0].1[0]), Some(area)));
        assert!(plan(Some(area), NO_ROW).is_empty());
        assert!(plan(None, 0).is_empty());
        // Logical to surface pixels; a scale Discord never reports falls back to 1.
        let r = to_px([10.0, 20.0, 100.0, 50.0], 2.0).unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (20, 40, 220, 140));
        let frame = page_area::Frame {
            scale: f32::NAN,
            ..Default::default()
        };
        assert_eq!(scale_of(&frame), 1.0);
    }

    #[test]
    fn the_page_area_survives_cached_frames_until_redrawn_without_it() {
        let _turn = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        let laid_out = page_area::Frame {
            views: [Some([100.0, 50.0, 200.0, 100.0]), None, None, None],
            scale: 1.0,
            ..Default::default()
        };
        let cached = page_area::Frame {
            scale: 1.0,
            ..Default::default()
        };
        SHOWN_ROW.store(1, Ordering::SeqCst);
        let a = open_area(
            &laid_out,
            Some(RECT {
                left: 0,
                top: 0,
                right: 10,
                bottom: 10,
            }),
        )
        .unwrap();
        assert_eq!((a.left, a.top, a.right, a.bottom), (100, 50, 300, 150));
        // A hover redraw inside it, without laying it out: still there.
        assert!(open_area(
            &cached,
            Some(RECT {
                left: 120,
                top: 60,
                right: 200,
                bottom: 90
            })
        )
        .is_some());
        assert_eq!(SHOWN_ROW.load(Ordering::SeqCst), 1);
        // Discord redraws all of it without the page: the settings closed.
        assert!(open_area(
            &cached,
            Some(RECT {
                left: 0,
                top: 0,
                right: 400,
                bottom: 300
            })
        )
        .is_none());
        assert_eq!(SHOWN_ROW.load(Ordering::SeqCst), NO_ROW);
        assert!(open_area(
            &cached,
            Some(RECT {
                left: 120,
                top: 60,
                right: 200,
                bottom: 90
            })
        )
        .is_none());
    }

    #[test]
    fn switching_pages_is_not_closing_but_redrawing_the_sidebar_too_is() {
        let _turn = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        let sidebar = Some([10.0, 50.0, 80.0, 100.0]);
        let laid_out = page_area::Frame {
            views: [Some([100.0, 50.0, 200.0, 100.0]), None, None, sidebar],
            last: [None, None, None, sidebar],
            scale: 1.0,
            id: 1,
        };
        let cached = |id| page_area::Frame {
            last: [Some([100.0, 50.0, 200.0, 100.0]), None, None, sidebar],
            scale: 1.0,
            id,
            ..Default::default()
        };
        SHOWN_ROW.store(0, Ordering::SeqCst);
        assert!(open_area(
            &laid_out,
            Some(RECT {
                left: 0,
                top: 0,
                right: 5,
                bottom: 5
            })
        )
        .is_some());
        // Discord redraws the page area whole on switching pages: still open.
        let page = RECT {
            left: 100,
            top: 50,
            right: 300,
            bottom: 150,
        };
        assert!(open_area(&cached(2), Some(page)).is_some());
        assert_eq!(SHOWN_ROW.load(Ordering::SeqCst), 0);
        // A later frame redraws the sidebar only: still open (it's a new frame).
        assert!(open_area(
            &cached(3),
            Some(RECT {
                left: 10,
                top: 50,
                right: 90,
                bottom: 150
            })
        )
        .is_some());
        // Closing: the page area and the sidebar in one frame, in two pieces.
        assert!(open_area(&cached(4), Some(page)).is_some());
        assert!(open_area(
            &cached(4),
            Some(RECT {
                left: 0,
                top: 0,
                right: 95,
                bottom: 200
            })
        )
        .is_none());
        assert_eq!(SHOWN_ROW.load(Ordering::SeqCst), NO_ROW);
    }

    /// The swap chain path, end to end in this test process: hook, present a
    /// real swap chain the size of a pretend main window, and read the pixels back.
    #[test]
    fn draws_into_a_real_swap_chain() {
        let _turn = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        install().unwrap();
        show_page_at([200.0, 120.0, 100.0, 60.0]);
        unsafe {
            let device = test_device().unwrap();
            let sc = test_swap_chain_on(&device, 320, 200).unwrap();
            set_main(320, 200);
            let before = DRAWN.load(Ordering::SeqCst);
            let present: PresentFn = method(sc.0, SC_PRESENT);
            for _ in 0..3 {
                assert!(present(sc.0, 0, 0) >= 0, "Present failed");
            }
            assert_eq!(DRAWN.load(Ordering::SeqCst), before + 3);
            // A swap chain of another size is left alone.
            let other = test_swap_chain_on(&device, 100, 100).unwrap();
            let _ = method::<PresentFn>(other.0, SC_PRESENT)(other.0, 0, 0);
            assert_eq!(DRAWN.load(Ordering::SeqCst), before + 3);

            // The pixels really are the panel's colour inside the page area and untouched outside.
            let back = buffer0(&sc);
            fill(
                back.0,
                &plan(
                    Some(RECT {
                        left: 200,
                        top: 120,
                        right: 300,
                        bottom: 180,
                    }),
                    0,
                ),
            )
            .unwrap();
            fill(
                back.0,
                &[(
                    ORANGE,
                    vec![RECT {
                        left: 0,
                        top: 0,
                        right: 4,
                        bottom: 4,
                    }],
                )],
            )
            .unwrap();
            let (inside, outside) = read_pixels(&device, &sc, [(250, 150), (10, 10)]);
            assert_eq!(
                inside,
                [0x39, 0x33, 0x32, 0xff],
                "BGRA inside the page area"
            );
            assert_ne!(outside, inside);
            let (corner, _) = read_pixels(&device, &sc, [(1, 1), (10, 10)]);
            assert_eq!(corner, [0x3d, 0x8a, 0xff, 0xff], "BGRA of Cinder orange");
        }
        assert_eq!(ERRORS.load(Ordering::SeqCst), 0);
        assert!(!STOPPED.load(Ordering::SeqCst));
    }

    /// The DirectComposition path: surfaces Discord makes are sized through
    /// the hooks, and a draw on the main-window-sized one is drawn into.
    #[test]
    fn draws_into_a_real_dcomp_surface() {
        let _turn = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        install().unwrap();
        unsafe {
            let device = test_device().unwrap();
            let dcomp = test_dcomp_device(&device).unwrap();
            set_main(400, 300);
            // Overlaps both the whole-surface draw and the partial one below.
            show_page_at([100.0, 100.0, 250.0, 150.0]);
            for virtual_surface in [false, true] {
                let s = test_surface(&dcomp, virtual_surface, 400, 300).unwrap();
                assert_eq!(
                    surface_size(s.0),
                    Some((400, 300)),
                    "size noted (virtual: {virtual_surface})"
                );
                let before = DRAWN.load(Ordering::SeqCst);
                for update in [
                    None,
                    Some(RECT {
                        left: 200,
                        top: 200,
                        right: 400,
                        bottom: 300,
                    }),
                ] {
                    let begin: BeginDrawFn = method(s.0, SURF_BEGIN_DRAW);
                    let mut tex: Obj = std::ptr::null_mut();
                    let mut off = POINT { x: 0, y: 0 };
                    let r = update
                        .as_ref()
                        .map_or(std::ptr::null(), |r| r as *const RECT);
                    assert!(
                        begin(s.0, r, &IID_ID3D11TEXTURE2D, &mut tex, &mut off) >= 0,
                        "BeginDraw failed"
                    );
                    release(tex);
                    assert!(
                        method::<EndDrawFn>(s.0, SURF_END_DRAW)(s.0) >= 0,
                        "EndDraw failed"
                    );
                }
                assert_eq!(
                    DRAWN.load(Ordering::SeqCst),
                    before + 2,
                    "virtual: {virtual_surface}"
                );
            }
            // A surface of another size is left alone.
            let small = test_surface(&dcomp, false, 100, 100).unwrap();
            let before = DRAWN.load(Ordering::SeqCst);
            let mut tex: Obj = std::ptr::null_mut();
            let mut off = POINT { x: 0, y: 0 };
            assert!(
                method::<BeginDrawFn>(small.0, SURF_BEGIN_DRAW)(
                    small.0,
                    std::ptr::null(),
                    &IID_ID3D11TEXTURE2D,
                    &mut tex,
                    &mut off
                ) >= 0
            );
            release(tex);
            let _ = method::<EndDrawFn>(small.0, SURF_END_DRAW)(small.0);
            assert_eq!(DRAWN.load(Ordering::SeqCst), before);
            // A resized virtual surface is tracked at its new size.
            let v = test_surface(&dcomp, true, 50, 50).unwrap();
            assert!(method::<ResizeFn>(v.0, VSURF_RESIZE)(v.0, 400, 300) >= 0);
            assert_eq!(surface_size(v.0), Some((400, 300)));
        }
        assert_eq!(ERRORS.load(Ordering::SeqCst), 0);
        assert!(!STOPPED.load(Ordering::SeqCst));
    }

    /// Cinder's page goes into the visual that shows Discord's window
    /// surface, as Discord commits, and comes out when no Cinder row is shown.
    #[test]
    fn commits_show_and_hide_cinder_page_over_discords_surface() {
        use crate::page_view::{self, View};
        let _turn = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        install().unwrap();
        // GPUI's renderer uses a v1 device; the desktop one is checked too.
        for v1 in [true, false] {
            unsafe {
                let device = test_device().unwrap();
                let dcomp = if v1 {
                    test_dcomp_device_v1(&device)
                } else {
                    test_dcomp_device(&device)
                }
                .unwrap();
                set_main(400, 300);
                let s = test_surface(&dcomp, true, 400, 300).unwrap();
                assert_eq!(
                    surface_device(s.0),
                    dcomp.0 as usize,
                    "the surface's device is noted (v1: {v1})"
                );
                let root = if v1 {
                    crate::dcomp_layer::create_visual_v1(dcomp.0)
                } else {
                    crate::dcomp_layer::create_visual(dcomp.0)
                }
                .unwrap();
                crate::dcomp_layer::set_content(root.0, s.0).unwrap();
                assert_eq!(
                    content_visual(s.0 as usize).map(|v| v.0),
                    Some(root.0),
                    "the visual showing it is noted"
                );

                // A frame on it makes it Discord's window surface.
                show_page_at([100.0, 100.0, 250.0, 150.0]);
                let mut tex: Obj = std::ptr::null_mut();
                let mut off = POINT { x: 0, y: 0 };
                assert!(
                    method::<BeginDrawFn>(s.0, SURF_BEGIN_DRAW)(
                        s.0,
                        std::ptr::null(),
                        &IID_ID3D11TEXTURE2D,
                        &mut tex,
                        &mut off
                    ) >= 0
                );
                release(tex);
                assert!(method::<EndDrawFn>(s.0, SURF_END_DRAW)(s.0) >= 0);
                // Discord's surface is made some way Cinder doesn't see: the
                // device comes from the commit that follows the draw.
                MAIN_DEVICE.store(0, Ordering::SeqCst);

                let gpu = crate::egui_d3d::Gpu::new().unwrap();
                let chain = crate::egui_d3d::SwapTarget::new(&gpu, 250, 150).unwrap();
                let area = RECT {
                    left: 100,
                    top: 100,
                    right: 350,
                    bottom: 250,
                };
                let commit = || {
                    assert!(
                        method::<CommitFn>(dcomp.0, crate::dcomp_layer::DEV_COMMIT)(dcomp.0) >= 0
                    )
                };
                page_view::set_for_test(
                    Some(View {
                        area,
                        scale: 1.0,
                        row: 0,
                    }),
                    Some(Com::add(chain.chain.0)),
                );
                commit();
                assert_eq!(
                    MAIN_DEVICE.load(Ordering::SeqCst),
                    dcomp.0 as usize,
                    "learnt from the commit"
                );
                assert!(
                    same_rect(page_view::panel(), Some(area)),
                    "shown, and the mouse goes to it"
                );
                assert_eq!(
                    LAYER
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(|l| l.parent.as_ref().map(|p| p.0)),
                    Some(root.0)
                );

                // Another of Discord's rows: hidden.
                page_view::set_for_test(
                    Some(View {
                        area,
                        scale: 1.0,
                        row: NO_ROW,
                    }),
                    Some(Com::add(chain.chain.0)),
                );
                commit();
                assert!(page_view::panel().is_none());
                assert!(LAYER
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|l| l.parent.is_none()));

                // Other devices' commits are left alone.
                page_view::set_for_test(
                    Some(View {
                        area,
                        scale: 1.0,
                        row: 1,
                    }),
                    Some(Com::add(chain.chain.0)),
                );
                let other = test_dcomp_device(&device).unwrap();
                assert!(method::<CommitFn>(other.0, crate::dcomp_layer::DEV_COMMIT)(other.0) >= 0);
                assert!(page_view::panel().is_none());

                page_view::set_for_test(None, None);
                *LAYER.lock().unwrap() = None;
                MAIN_DEVICE.store(0, Ordering::SeqCst);
                MAIN_SURFACE.store(0, Ordering::SeqCst);
            }
        }
        assert_eq!(LAYER_ERRORS.load(Ordering::SeqCst), 0);
    }

    unsafe fn buffer0(sc: &Com) -> Com {
        let get_buffer: unsafe extern "system" fn(Obj, u32, *const GUID, *mut Obj) -> HRESULT =
            method(sc.0, SC_GET_BUFFER);
        let mut back: Obj = std::ptr::null_mut();
        assert!(get_buffer(sc.0, 0, &IID_ID3D11TEXTURE2D, &mut back) >= 0);
        Com(back)
    }

    /// BGRA of two pixels of `sc`'s buffer 0, through a staging copy.
    unsafe fn read_pixels(device: &Com, sc: &Com, at: [(u32, u32); 2]) -> ([u8; 4], [u8; 4]) {
        #[repr(C)]
        struct Tex2dDesc([u32; 11]);
        #[repr(C)]
        struct Mapped {
            data: *const u8,
            row_pitch: u32,
            depth_pitch: u32,
        }
        const DEV_CREATE_TEXTURE2D: usize = 5;
        const CTX_MAP: usize = 14;
        const CTX_UNMAP: usize = 15;
        const CTX_COPY_RESOURCE: usize = 47;
        let back = buffer0(sc);
        // Width, Height, Mips, Array, Format, Count, Quality, Usage=STAGING, Bind, CPU=READ, Misc
        let desc = Tex2dDesc([
            320,
            200,
            1,
            1,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            1,
            0,
            3,
            0,
            0x20000,
            0,
        ]);
        let create: unsafe extern "system" fn(
            Obj,
            *const Tex2dDesc,
            *const c_void,
            *mut Obj,
        ) -> HRESULT = method(device.0, DEV_CREATE_TEXTURE2D);
        let mut staging: Obj = std::ptr::null_mut();
        assert!(create(device.0, &desc, std::ptr::null(), &mut staging) >= 0);
        let staging = Com(staging);
        let get_ctx: unsafe extern "system" fn(Obj, *mut Obj) =
            method(device.0, DEV_GET_IMMEDIATE_CONTEXT);
        let mut ctx: Obj = std::ptr::null_mut();
        get_ctx(device.0, &mut ctx);
        let ctx = Com(ctx);
        method::<unsafe extern "system" fn(Obj, Obj, Obj)>(ctx.0, CTX_COPY_RESOURCE)(
            ctx.0, staging.0, back.0,
        );
        let mut m = Mapped {
            data: std::ptr::null(),
            row_pitch: 0,
            depth_pitch: 0,
        };
        let map: unsafe extern "system" fn(Obj, Obj, u32, u32, u32, *mut Mapped) -> HRESULT =
            method(ctx.0, CTX_MAP);
        assert!(map(ctx.0, staging.0, 0, 1, 0, &mut m) >= 0);
        let px = |(x, y): (u32, u32)| {
            let p = m.data.add((y * m.row_pitch + x * 4) as usize);
            [*p, *p.add(1), *p.add(2), *p.add(3)]
        };
        let out = (px(at[0]), px(at[1]));
        method::<unsafe extern "system" fn(Obj, Obj, u32)>(ctx.0, CTX_UNMAP)(ctx.0, staging.0, 0);
        out
    }
}
