//! Cinder's layer in Discord's DirectComposition tree.
//!
//! Discord's window shows one DirectComposition surface, as the content of a
//! visual. Cinder adds a child visual of its own to that visual: children
//! draw over their parent's content. The child's content is a swap chain on
//! Cinder's own Direct3D device ([`crate::egui_d3d::SwapTarget`]), so Cinder
//! draws on its own thread and never uses Discord's device.
//!
//! Changes to the tree only show once Discord commits them; Cinder makes its
//! changes right before Discord's own `Commit` (see `overlay`). The swap
//! chain's frames show without a commit.
//!
//! Method slots are from the Windows SDK's `dcomp.h`. Where an interface
//! overloads a method, MSVC puts the overloads in reverse order, so e.g.
//! `SetOffsetX(float)` comes after `SetOffsetX(IDCompositionAnimation*)`.

use crate::com::{check, method, out, query, Com, Obj};
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::RECT;

// IDCompositionDevice (v1) and IDCompositionDevice2 (desktop devices).
pub(crate) const DEV_COMMIT: usize = 3;
const DEV1_CREATE_VISUAL: usize = 7;
const DEV2_CREATE_VISUAL: usize = 6;
// IDCompositionVisual
const VIS_SET_OFFSET_X: usize = 4;
const VIS_SET_OFFSET_Y: usize = 6;
const VIS_SET_CLIP_RECT: usize = 14;
pub(crate) const VIS_SET_CONTENT: usize = 15;
const VIS_ADD_VISUAL: usize = 16;
const VIS_REMOVE_VISUAL: usize = 17;

pub(crate) const IID_IDCOMPOSITIONDEVICE: GUID =
    GUID::from_u128(0xc37ea93a_e7aa_450d_b16f_9746cb0407f3);
const IID_IDCOMPOSITIONDEVICE2: GUID = GUID::from_u128(0x75f6468d_1b8e_447c_9bc6_75fea80b5b25);

#[repr(C)]
struct D2dRect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

/// A new visual on `device` (any DirectComposition device interface).
///
/// # Safety
/// `device` is a live DirectComposition device, used on this thread now.
pub(crate) unsafe fn create_visual(device: Obj) -> Result<Com, String> {
    type CreateVisual = unsafe extern "system" fn(Obj, *mut Obj) -> HRESULT;
    let (dev, slot) = if let Some(d) = query(device, &IID_IDCOMPOSITIONDEVICE2) {
        (d, DEV2_CREATE_VISUAL)
    } else if let Some(d) = query(device, &IID_IDCOMPOSITIONDEVICE) {
        (d, DEV1_CREATE_VISUAL)
    } else {
        return Err("not a DirectComposition device".into());
    };
    let create: CreateVisual = method(dev.0, slot);
    let mut v: Obj = std::ptr::null_mut();
    out(create(dev.0, &mut v), v, "CreateVisual")
}

/// A new visual on a v1 device, through its own `CreateVisual`.
///
/// # Safety
/// `device` is a live v1 `IDCompositionDevice`.
pub(crate) unsafe fn create_visual_v1(device: Obj) -> Result<Com, String> {
    let create: unsafe extern "system" fn(Obj, *mut Obj) -> HRESULT =
        method(device, DEV1_CREATE_VISUAL);
    let mut v: Obj = std::ptr::null_mut();
    out(create(device, &mut v), v, "CreateVisual (v1)")
}

/// # Safety
/// `visual` is a live visual; `content` a surface or composition swap chain (or null).
pub(crate) unsafe fn set_content(visual: Obj, content: Obj) -> Result<(), String> {
    let f: unsafe extern "system" fn(Obj, Obj) -> HRESULT = method(visual, VIS_SET_CONTENT);
    check(f(visual, content), "SetContent")
}

/// Place `visual` at `r`'s top-left (in its parent's pixels), showing only `r`'s size.
///
/// # Safety
/// `visual` is a live visual.
pub(crate) unsafe fn set_bounds(visual: Obj, r: RECT) -> Result<(), String> {
    let x: unsafe extern "system" fn(Obj, f32) -> HRESULT = method(visual, VIS_SET_OFFSET_X);
    let y: unsafe extern "system" fn(Obj, f32) -> HRESULT = method(visual, VIS_SET_OFFSET_Y);
    let clip: unsafe extern "system" fn(Obj, *const D2dRect) -> HRESULT =
        method(visual, VIS_SET_CLIP_RECT);
    check(x(visual, r.left as f32), "SetOffsetX")?;
    check(y(visual, r.top as f32), "SetOffsetY")?;
    let c = D2dRect {
        left: 0.0,
        top: 0.0,
        right: (r.right - r.left) as f32,
        bottom: (r.bottom - r.top) as f32,
    };
    check(clip(visual, &c), "SetClip")
}

/// Add `child` above all of `parent`'s other children.
///
/// # Safety
/// Both are live visuals of the same device; `child` has no parent.
pub(crate) unsafe fn add_on_top(parent: Obj, child: Obj) -> Result<(), String> {
    let add: unsafe extern "system" fn(Obj, Obj, i32, Obj) -> HRESULT =
        method(parent, VIS_ADD_VISUAL);
    // No reference visual and insertAbove = FALSE: in front of every sibling.
    check(add(parent, child, 0, std::ptr::null_mut()), "AddVisual")
}

/// # Safety
/// `child` is a child of `parent`.
pub(crate) unsafe fn remove(parent: Obj, child: Obj) -> Result<(), String> {
    let f: unsafe extern "system" fn(Obj, Obj) -> HRESULT = method(parent, VIS_REMOVE_VISUAL);
    check(f(parent, child), "RemoveVisual")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egui_d3d::{Gpu, SwapTarget};
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const DESKTOP_CREATE_TARGET_FOR_HWND: usize = 24;
    const TARGET_SET_ROOT: usize = 3;
    const CTX_CLEAR_RTV: usize = 50;
    const IID_IDCOMPOSITIONDESKTOPDEVICE: GUID =
        GUID::from_u128(0x5f4633fe_1e08_4cb8_8c75_ce24333f5602);

    unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    fn fill(gpu: &Gpu, target: &SwapTarget, rgba: [f32; 4]) {
        let rtv = target.back_buffer(gpu).unwrap();
        unsafe {
            method::<unsafe extern "system" fn(Obj, Obj, *const [f32; 4])>(gpu.ctx.0, CTX_CLEAR_RTV)(
                gpu.ctx.0, rtv.0, &rgba,
            )
        };
        drop(rtv);
        target.present().unwrap();
    }

    fn pump(ms: u64) {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Screen pixel as (r, g, b).
    fn screen_pixel(x: i32, y: i32) -> (u8, u8, u8) {
        unsafe {
            let dc = GetDC(std::ptr::null_mut());
            let c = GetPixel(dc, x, y);
            ReleaseDC(std::ptr::null_mut(), dc);
            (
                (c & 0xff) as u8,
                ((c >> 8) & 0xff) as u8,
                ((c >> 16) & 0xff) as u8,
            )
        }
    }

    /// What Cinder does in Discord, in a window of its own: a window showing
    /// a "Discord" swap chain from one device, with Cinder's visual from a
    /// second device on top, moved, clipped, then removed. Needs a desktop
    /// (it shows a small window for about a second).
    #[test]
    #[ignore = "shows a window and reads the screen"]
    fn a_swap_chain_from_another_device_shows_over_the_window() {
        unsafe {
            let class: Vec<u16> = "CinderLayerTest\0".encode_utf16().collect();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
            let (x0, y0) = (120, 120);
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class.as_ptr(),
                class.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                x0,
                y0,
                320,
                200,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null::<c_void>(),
            );
            assert!(!hwnd.is_null());

            // "Discord": its own device, dcomp device, target, root visual and grey content.
            let discord = Gpu::new().unwrap();
            type Create3 = unsafe extern "system" fn(Obj, *const GUID, *mut Obj) -> HRESULT;
            let create3: Create3 = std::mem::transmute(
                crate::com::proc_address("dcomp.dll", b"DCompositionCreateDevice3\0").unwrap(),
            );
            let mut dcomp: Obj = std::ptr::null_mut();
            let dcomp = out(
                create3(
                    discord.device.0,
                    &IID_IDCOMPOSITIONDESKTOPDEVICE,
                    &mut dcomp,
                ),
                dcomp,
                "DCompositionCreateDevice3",
            )
            .unwrap();
            let create_target: unsafe extern "system" fn(Obj, HWND, i32, *mut Obj) -> HRESULT =
                method(dcomp.0, DESKTOP_CREATE_TARGET_FOR_HWND);
            let mut target: Obj = std::ptr::null_mut();
            let target = out(
                create_target(dcomp.0, hwnd, 1, &mut target),
                target,
                "CreateTargetForHwnd",
            )
            .unwrap();
            let root = create_visual(dcomp.0).unwrap();
            check(
                method::<unsafe extern "system" fn(Obj, Obj) -> HRESULT>(target.0, TARGET_SET_ROOT)(
                    target.0, root.0,
                ),
                "SetRoot",
            )
            .unwrap();
            let base = SwapTarget::new(&discord, 320, 200).unwrap();
            fill(&discord, &base, [0.5, 0.5, 0.5, 1.0]);
            set_content(root.0, base.chain.0).unwrap();
            let commit = |d: &Com| {
                check(
                    method::<unsafe extern "system" fn(Obj) -> HRESULT>(d.0, DEV_COMMIT)(d.0),
                    "Commit",
                )
                .unwrap()
            };
            commit(&dcomp);
            pump(300);
            assert_eq!(
                screen_pixel(x0 + 100, y0 + 60),
                (0x7f, 0x7f, 0x7f),
                "the window shows its own content"
            );

            // Cinder: another device, a red swap chain, a child visual at (50,40) clipped to 100×80.
            let cinder = Gpu::new().unwrap();
            let ours = SwapTarget::new(&cinder, 100, 80).unwrap();
            fill(&cinder, &ours, [1.0, 0.0, 0.0, 1.0]);
            let layer = create_visual(dcomp.0).unwrap();
            set_content(layer.0, ours.chain.0).unwrap();
            set_bounds(
                layer.0,
                RECT {
                    left: 50,
                    top: 40,
                    right: 150,
                    bottom: 120,
                },
            )
            .unwrap();
            add_on_top(root.0, layer.0).unwrap();
            commit(&dcomp);
            pump(300);
            assert_eq!(
                screen_pixel(x0 + 100, y0 + 60),
                (0xff, 0, 0),
                "Cinder's layer shows on top"
            );
            assert_eq!(
                screen_pixel(x0 + 160, y0 + 60),
                (0x7f, 0x7f, 0x7f),
                "clipped to its size (the buffer is wider)"
            );
            assert_eq!(
                screen_pixel(x0 + 20, y0 + 20),
                (0x7f, 0x7f, 0x7f),
                "outside it: the window"
            );

            // A new frame shows without a commit.
            fill(&cinder, &ours, [0.0, 0.0, 1.0, 1.0]);
            pump(300);
            assert_eq!(
                screen_pixel(x0 + 100, y0 + 60),
                (0, 0, 0xff),
                "new frames show without a commit"
            );

            remove(root.0, layer.0).unwrap();
            commit(&dcomp);
            pump(300);
            assert_eq!(
                screen_pixel(x0 + 100, y0 + 60),
                (0x7f, 0x7f, 0x7f),
                "removed"
            );
            DestroyWindow(hwnd);
        }
    }
}
