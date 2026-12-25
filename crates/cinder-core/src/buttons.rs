//! what cinder draws in discord's window: read all and plugins' items in the top bar, the
//! file-name toggle next to the composer buttons, the spotify player above the user panel
//!
//! each is a small layered window owned by discord's (stays right above it, minimises
//! with it, not in the taskbar) and never activated so discord keeps the keyboard.
//! anchors and dock say where they go, this thread moves them every few ms. in-app
//! notifications stack at the top right, under discord's top bar

use crate::notifications::{self, Kind as NoticeKind, Notice};
use crate::spotify::{Command, Repeat, Track};
use crate::top_bar::{self, Item};
use crate::{anchors, dock, icon_buttons};
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, GdiFlush, GetTextExtentPoint32W, GetTextFaceW, GetTextMetricsW, SelectObject,
    SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    BLENDFUNCTION, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_EDITCONTROL, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HDC, TEXTMETRICW,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetWindowLongPtrW, IsIconic, IsWindow, IsWindowVisible, LoadCursorW,
    MsgWaitForMultipleObjects, PeekMessageW, RegisterClassExW, SetCursor, SetWindowLongPtrW,
    ShowWindow, TranslateMessage, UpdateLayeredWindow, GWL_EXSTYLE, HTTRANSPARENT, IDC_ARROW,
    IDC_HAND, MA_NOACTIVATE, MSG, PM_REMOVE, QS_ALLINPUT, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST,
    WM_SETCURSOR, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02a3;
const TICK: Duration = Duration::from_millis(16);
const TIP_AFTER: Duration = Duration::from_millis(450);

static STARTED: OnceLock<Result<(), String>> = OnceLock::new();

/// once, buttons only show while their plugin is on
pub(crate) fn start() -> Result<(), String> {
    anchors::install()?;
    start_thread()
}

/// toasts only need the thread, not discord's views
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn start_toasts() -> Result<(), String> {
    start_thread()
}

fn start_thread() -> Result<(), String> {
    STARTED
        .get_or_init(|| {
            crate::overlay::spawn_window_tracker();
            std::thread::Builder::new()
                .name("cinder-buttons".into())
                .spawn(|| {
                    if crate::breaker::guard("buttons.thread", run).is_err() {
                        log::error!("buttons: stopped; they're gone until Discord restarts");
                    }
                })
                .map_err(|e| format!("can't start the buttons: {e}"))?;
            Ok(())
        })
        .clone()
}

// colours

/// straight rgba, not premultiplied
#[derive(Clone, Copy, PartialEq, Debug)]
struct Rgba(u8, u8, u8, u8);

const fn hex(v: u32) -> Rgba {
    Rgba((v >> 16) as u8, (v >> 8) as u8, v as u8, 255)
}

const BLURPLE: Rgba = hex(0x5865f2);
const BLURPLE_DARK: Rgba = hex(0x4752c4);
const GREEN: Rgba = hex(0x23a55a);
const RED: Rgba = hex(0xda373c);
const TEXT: Rgba = hex(0xdbdee1);
const ICON: Rgba = hex(0xb5bac1);
const WHITE: Rgba = hex(0xffffff);
const TIP_BG: Rgba = hex(0x111214);
const MUTED: Rgba = hex(0x949ba4);
const HOVER: Rgba = Rgba(255, 255, 255, 20);
/// invisible but still the window's (fully clear pixels let clicks through)
const CLEAR: Rgba = Rgba(0, 0, 0, 1);

// canvas

/// premultiplied bgra, top row first
#[derive(Clone)]
struct Canvas {
    w: i32,
    h: i32,
    px: Vec<[u8; 4]>,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![[0; 4]; (w.max(1) * h.max(1)) as usize],
        }
    }

    fn blend(&mut self, i: usize, c: Rgba, a: f32) {
        let a = (a * c.3 as f32 / 255.0).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let d = &mut self.px[i];
        let mix = |s: u8, d: u8| (s as f32 * a + d as f32 * (1.0 - a)).round() as u8;
        *d = [
            mix(c.2, d[0]),
            mix(c.1, d[1]),
            mix(c.0, d[2]),
            (255.0 * a + d[3] as f32 * (1.0 - a)).round() as u8,
        ];
    }

    /// `src` (same size) moved `dx` right at `alpha`, only rows `rows`
    fn over(&mut self, src: &Canvas, dx: i32, alpha: f32, rows: std::ops::Range<i32>) {
        if alpha <= 0.0 || src.w != self.w || src.h != self.h {
            return;
        }
        let w = self.w;
        for y in rows.start.max(0)..rows.end.min(self.h) {
            for x in 0..w {
                let sx = x - dx;
                if sx < 0 || sx >= w {
                    continue;
                }
                let s = src.px[(y * w + sx) as usize];
                if s[3] == 0 {
                    continue;
                }
                let a = s[3] as f32 / 255.0 * alpha;
                let d = &mut self.px[(y * w + x) as usize];
                for i in 0..4 {
                    d[i] = (s[i] as f32 * alpha + d[i] as f32 * (1.0 - a))
                        .round()
                        .min(255.0) as u8;
                }
            }
        }
    }

    fn round_rect(&mut self, r: [f32; 4], radius: f32, c: Rgba) {
        let (x0, y0, x1, y1) = bbox(self, r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = sdf(r, radius, x as f32 + 0.5, y as f32 + 0.5);
                let cover = (0.5 - d).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.blend((y * self.w + x) as usize, c, cover);
                }
            }
        }
    }

    /// round ends, crossings painted once (the chip preview's arrows)
    #[cfg(test)]
    fn strokes(&mut self, segs: &[[f32; 4]], width: f32, c: Rgba) {
        for (i, cover) in self.stroke_cover(segs, width) {
            self.blend(i, c, cover);
        }
    }

    fn cut_strokes(&mut self, segs: &[[f32; 4]], width: f32) {
        for (i, cover) in self.stroke_cover(segs, width) {
            self.cut(i, cover);
        }
    }

    fn cut_round_rect(&mut self, r: [f32; 4], radius: f32) {
        let (x0, y0, x1, y1) = bbox(self, r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = sdf(r, radius, x as f32 + 0.5, y as f32 + 0.5);
                self.cut((y * self.w + x) as usize, (0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    fn cut(&mut self, i: usize, a: f32) {
        if a > 0.0 {
            let keep = 1.0 - a.min(1.0);
            for v in &mut self.px[i] {
                *v = (*v as f32 * keep).round() as u8;
            }
        }
    }

    fn stroke_cover(&self, segs: &[[f32; 4]], width: f32) -> Vec<(usize, f32)> {
        let r = width / 2.0;
        let mut out = Vec::new();
        if segs.is_empty() {
            return out;
        }
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for s in segs {
            lo = [lo[0].min(s[0]).min(s[2]), lo[1].min(s[1]).min(s[3])];
            hi = [hi[0].max(s[0]).max(s[2]), hi[1].max(s[1]).max(s[3])];
        }
        let area = [lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1]];
        let (x0, y0, x1, y1) = bbox(self, area, r + 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let d = segs
                    .iter()
                    .map(|&[x0, y0, x1, y1]| {
                        let (dx, dy) = (x1 - x0, y1 - y0);
                        let len2 = (dx * dx + dy * dy).max(1e-6);
                        let t = (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0);
                        ((px - x0 - t * dx).powi(2) + (py - y0 - t * dy).powi(2)).sqrt()
                    })
                    .fold(f32::MAX, f32::min);
                let cover = (r - d + 0.5).clamp(0.0, 1.0);
                if cover > 0.0 {
                    out.push(((y * self.w + x) as usize, cover));
                }
            }
        }
        out
    }

    fn text(&mut self, text: &str, face: &str, size: i32, weight: i32, c: Rgba) {
        let all = [0, 0, self.w, self.h];
        self.text_in(text, face, size, weight, all, CENTRED, c);
    }

    #[allow(clippy::too_many_arguments)]
    fn text_in(
        &mut self,
        text: &str,
        face: &str,
        size: i32,
        weight: i32,
        r: [i32; 4],
        flags: u32,
        c: Rgba,
    ) {
        let Some(mask) = render_text(text, face, size, weight, r, flags, self.w, self.h) else {
            return;
        };
        for (i, m) in mask.into_iter().enumerate() {
            if m > 0 {
                self.blend(i, c, m as f32 / 255.0);
            }
        }
    }
}

/// negative inside
fn sdf(r: [f32; 4], radius: f32, x: f32, y: f32) -> f32 {
    let radius = radius.min(r[2] / 2.0).min(r[3] / 2.0).max(0.0);
    let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    let (hw, hh) = (r[2] / 2.0 - radius, r[3] / 2.0 - radius);
    let (qx, qy) = ((x - cx).abs() - hw, (y - cy).abs() - hh);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

/// end exclusive
fn bbox(c: &Canvas, r: [f32; 4], grow: f32) -> (i32, i32, i32, i32) {
    let x0 = ((r[0] - grow).floor() as i32).clamp(0, c.w);
    let y0 = ((r[1] - grow).floor() as i32).clamp(0, c.h);
    let x1 = ((r[0] + r[2] + grow).ceil() as i32).clamp(0, c.w);
    let y1 = ((r[1] + r[3] + grow).ceil() as i32).clamp(0, c.h);
    (x0, y0, x1, y1)
}

const CENTRED: u32 = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
/// one line, ... if it doesn't fit
const LINE: u32 = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// caller deletes it
fn font(face: &str, size: i32, weight: i32) -> windows_sys::Win32::Graphics::Gdi::HFONT {
    const ANTIALIASED_QUALITY: u32 = 4;
    let face = wide(face);
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            ANTIALIASED_QUALITY,
            0,
            face.as_ptr(),
        )
    }
}

struct Dib {
    dc: HDC,
    bitmap: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    old: windows_sys::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Dib {
    fn new(w: i32, h: i32) -> Option<Dib> {
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            Some(Dib {
                dc,
                bitmap,
                old,
                bits: bits as *mut u8,
                w,
                h,
            })
        }
    }

    fn bytes(&mut self) -> &mut [u8] {
        unsafe { GdiFlush() };
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// coverage 0..=255 of `text` drawn in `r` with DrawText `flags`
#[allow(clippy::too_many_arguments)]
fn render_text(
    text: &str,
    face: &str,
    size: i32,
    weight: i32,
    r: [i32; 4],
    flags: u32,
    w: i32,
    h: i32,
) -> Option<Vec<u8>> {
    let mut dib = Dib::new(w, h)?;
    let f = font(face, size, weight);
    if f.is_null() {
        return None;
    }
    unsafe {
        let old = SelectObject(dib.dc, f);
        SetTextColor(dib.dc, 0x00ff_ffff);
        SetBkMode(dib.dc, TRANSPARENT as _);
        let mut t: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT {
            left: r[0],
            top: r[1],
            right: r[0] + r[2],
            bottom: r[1] + r[3],
        };
        DrawTextW(dib.dc, t.as_mut_ptr(), t.len() as i32, &mut rect, flags);
        SelectObject(dib.dc, old);
        DeleteObject(f);
    }
    Some(
        dib.bytes()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| ((p[0] as u16 + p[1] as u16 + p[2] as u16) / 3) as u8)
            .collect(),
    )
}

/// asking for a missing one makes gdi pick another
fn font_exists(face: &str) -> bool {
    let Some(dib) = Dib::new(1, 1) else {
        return false;
    };
    let f = font(face, 12, 400);
    let mut got = [0u16; 64];
    let n = unsafe {
        let old = SelectObject(dib.dc, f);
        let n = GetTextFaceW(dib.dc, got.len() as i32, got.as_mut_ptr());
        SelectObject(dib.dc, old);
        DeleteObject(f);
        n
    };
    n > 0
        && String::from_utf16_lossy(&got[..(n as usize).saturating_sub(1)])
            .eq_ignore_ascii_case(face)
}

fn text_width(text: &str, face: &str, size: i32, weight: i32) -> i32 {
    let Some(dib) = Dib::new(1, 1) else {
        return text.len() as i32 * size / 2;
    };
    let f = font(face, size, weight);
    let t: Vec<u16> = text.encode_utf16().collect();
    let mut s = SIZE { cx: 0, cy: 0 };
    unsafe {
        let old = SelectObject(dib.dc, f);
        GetTextExtentPoint32W(dib.dc, t.as_ptr(), t.len() as i32, &mut s);
        SelectObject(dib.dc, old);
        DeleteObject(f);
    }
    s.cx
}

/// how many lines it wraps to in `room` pixels, and how tall a line is
fn text_lines(text: &str, face: &str, size: i32, weight: i32, room: i32) -> (i32, i32) {
    let Some(dib) = Dib::new(1, 1) else {
        return (1, size * 4 / 3);
    };
    let f = font(face, size, weight);
    let t: Vec<u16> = text.encode_utf16().collect();
    let mut r = RECT {
        left: 0,
        top: 0,
        right: room.max(1),
        bottom: 0,
    };
    let mut tm: TEXTMETRICW = unsafe { std::mem::zeroed() };
    let h = unsafe {
        let old = SelectObject(dib.dc, f);
        GetTextMetricsW(dib.dc, &mut tm);
        let flags = DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX;
        let h = DrawTextW(dib.dc, t.as_ptr(), t.len() as i32, &mut r, flags);
        SelectObject(dib.dc, old);
        DeleteObject(f);
        h
    };
    if tm.tmHeight <= 0 {
        return (1, size * 4 / 3);
    }
    ((h / tm.tmHeight).max(1), tm.tmHeight)
}

fn present(hwnd: HWND, canvas: &Canvas, x: i32, y: i32, alpha: u8) {
    let Some(mut dib) = Dib::new(canvas.w, canvas.h) else {
        return;
    };
    for (d, s) in dib
        .bytes()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(&canvas.px)
    {
        d.copy_from_slice(s);
    }
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let at = POINT { x, y };
    let size = SIZE {
        cx: canvas.w,
        cy: canvas.h,
    };
    let src = POINT { x: 0, y: 0 };
    unsafe {
        UpdateLayeredWindow(
            hwnd,
            std::ptr::null_mut(),
            &at,
            &size,
            dib.dc,
            &src,
            0,
            &blend,
            ULW_ALPHA,
        );
    }
}

// buttons

const READ_ALL: usize = 0;
const TOGGLE: usize = 1;
const PLAYER: usize = 2;
/// the first of the top bar items
const ITEM: usize = 3;
const ITEMS: usize = 8;
/// plugins' buttons next to the message box's own
const BOX: usize = ITEM + ITEMS;
const BOXES: usize = 4;
/// in-app notifications, oldest at the top
const TOAST: usize = BOX + BOXES;
const TOASTS: usize = notifications::SHOWN;
const TIP: usize = TOAST + TOASTS;
const WINDOW_COUNT: usize = TIP + 1;
/// the first ones can take the mouse, the tip lets it through to discord
const CLICKABLE: usize = TIP;

/// redrawn only when this changes
#[derive(Clone, PartialEq, Debug, Default)]
struct Look {
    w: i32,
    h: i32,
    scale_bits: u32,
    hover: bool,
    pressed: bool,
    state: u8,
    text: String,
    /// a top bar item's colour
    tint: Option<Rgba>,
    player: Option<player::Look>,
    toast: Option<ToastLook>,
}

#[derive(Clone, PartialEq, Debug)]
struct ToastLook {
    title: String,
    text: String,
    kind: NoticeKind,
    source: Option<String>,
    /// text lines it got room for
    lines: u8,
    /// px, the font's own
    line_h: u16,
    alpha: u8,
}

type Shown = Option<(Look, [i32; 2])>;

thread_local! {
    static WINDOWS: Cell<[HWND; WINDOW_COUNT]> =
        const { Cell::new([std::ptr::null_mut(); WINDOW_COUNT]) };
    static HOVERED: Cell<[bool; CLICKABLE]> =
        const { Cell::new([false; CLICKABLE]) };
    static PRESSED: Cell<[bool; CLICKABLE]> =
        const { Cell::new([false; CLICKABLE]) };
    static HOVER_SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
    /// what the item windows show, none = not in use
    static SLOTS: RefCell<[Option<(top_bar::Key, Item)>; ITEMS + BOXES]> =
        const { RefCell::new([const { None }; ITEMS + BOXES]) };
    static SHOWN: RefCell<[Shown; WINDOW_COUNT]> = const { RefCell::new([const { None }; WINDOW_COUNT]) };
    /// which notice each toast window shows
    static TOAST_IDS: Cell<[u64; TOASTS]> = const { Cell::new([0; TOASTS]) };
}

fn which(hwnd: HWND) -> Option<usize> {
    WINDOWS.with(|w| w.get().iter().position(|&h| h == hwnd))
}

fn set_flag(cell: &'static std::thread::LocalKey<Cell<[bool; CLICKABLE]>>, k: usize, v: bool) {
    cell.with(|c| {
        let mut a = c.get();
        if k < CLICKABLE {
            a[k] = v;
        }
        c.set(a);
    });
}

fn flag(cell: &'static std::thread::LocalKey<Cell<[bool; CLICKABLE]>>, k: usize) -> bool {
    k < CLICKABLE && cell.with(|c| c.get()[k])
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let k = which(hwnd);
    match (msg, k) {
        (WM_MOUSEACTIVATE, _) => MA_NOACTIVATE as LRESULT,
        (WM_NCHITTEST, Some(k)) if k >= CLICKABLE => HTTRANSPARENT as LRESULT,
        (WM_SETCURSOR, Some(k)) if k < CLICKABLE => {
            let hand = match k {
                PLAYER => player::hovered().is_some(),
                READ_ALL | TOGGLE | TOAST..TIP => true,
                _ => slot(k).is_some_and(|(_, i)| i.button),
            };
            let cursor = if hand { IDC_HAND } else { IDC_ARROW };
            SetCursor(LoadCursorW(std::ptr::null_mut(), cursor));
            1
        }
        (WM_MOUSEMOVE, Some(k)) if k < CLICKABLE => {
            if k == PLAYER && player::moved(point(lp)) {
                HOVER_SINCE.with(|h| h.set(Some(Instant::now())));
            }
            if !flag(&HOVERED, k) {
                set_flag(&HOVERED, k, true);
                HOVER_SINCE.with(|h| h.set(Some(Instant::now())));
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut t);
            }
            0
        }
        // dragging the seek bar out of it
        (WM_MOUSELEAVE, Some(PLAYER)) if GetCapture() == hwnd => {
            set_flag(&HOVERED, PLAYER, false);
            0
        }
        (WM_CAPTURECHANGED, Some(PLAYER)) => {
            player::let_go();
            set_flag(&PRESSED, PLAYER, false);
            0
        }
        (WM_MOUSELEAVE, Some(k)) if k < CLICKABLE => {
            set_flag(&HOVERED, k, false);
            set_flag(&PRESSED, k, false);
            HOVER_SINCE.with(|h| h.set(None));
            0
        }
        (WM_LBUTTONDOWN, Some(k)) if k < CLICKABLE => {
            if k == PLAYER {
                player::pressed(point(lp));
            }
            set_flag(&PRESSED, k, true);
            SetCapture(hwnd);
            0
        }
        (WM_LBUTTONUP, Some(PLAYER)) => {
            let _ = std::panic::catch_unwind(|| player::released(point(lp)));
            set_flag(&PRESSED, PLAYER, false);
            ReleaseCapture();
            0
        }
        (WM_LBUTTONUP, Some(k)) if k < CLICKABLE => {
            let was = flag(&PRESSED, k);
            set_flag(&PRESSED, k, false);
            ReleaseCapture();
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetClientRect(hwnd, &mut r);
            let [x, y] = point(lp);
            if was && x >= 0 && y >= 0 && x < r.right && y < r.bottom {
                let _ = std::panic::catch_unwind(|| clicked(k));
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn point(lp: LPARAM) -> [i32; 2] {
    [
        (lp & 0xffff) as i16 as i32,
        ((lp >> 16) & 0xffff) as i16 as i32,
    ]
}

fn clicked(k: usize) {
    match k {
        READ_ALL => crate::read_all::request(),
        TOGGLE => crate::uploads::set_paused(!crate::uploads::paused()),
        PLAYER => {}
        TOAST..TIP => notifications::dismiss(TOAST_IDS.with(|t| t.get()[k - TOAST])),
        _ => {
            if let Some((key, item)) = slot(k) {
                if item.icon {
                    icon_buttons::clicked(&key);
                } else {
                    top_bar::clicked(&key);
                }
            }
        }
    }
}

/// the item window `k` shows
fn slot(k: usize) -> Option<(top_bar::Key, Item)> {
    let i = k.checked_sub(ITEM).filter(|i| *i < ITEMS + BOXES)?;
    SLOTS.with(|s| s.borrow()[i].clone())
}

const CLASS: &str = "CinderButton";

fn register() -> bool {
    let class = wide(CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(proc),
        hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
        lpszClassName: class.as_ptr(),
        ..unsafe { std::mem::zeroed() }
    };
    unsafe { RegisterClassExW(&wc) != 0 }
}

fn create(owner: HWND) -> [HWND; WINDOW_COUNT] {
    let class = wide(CLASS);
    let make = |k: usize| unsafe {
        let mut ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if k >= CLICKABLE {
            ex |= WS_EX_TRANSPARENT;
        }
        CreateWindowExW(
            ex,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            owner,
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    // the last ends up on top
    std::array::from_fn(make)
}

fn hide(k: usize) {
    let hwnd = WINDOWS.with(|w| w.get()[k]);
    let was = SHOWN.with(|s| s.borrow_mut()[k].take());
    if was.is_some() && !hwnd.is_null() {
        unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
    if k < CLICKABLE {
        set_flag(&HOVERED, k, false);
        set_flag(&PRESSED, k, false);
    }
}

fn show(k: usize, look: Look, at: [i32; 2], draw: impl FnOnce(&Look) -> Canvas) {
    let hwnd = WINDOWS.with(|w| w.get()[k]);
    if hwnd.is_null() {
        return;
    }
    let before = SHOWN.with(|s| s.borrow()[k].clone());
    if before.as_ref() == Some(&(look.clone(), at)) {
        return;
    }
    let canvas = draw(&look);
    let alpha = look.toast.as_ref().map_or(255, |t| t.alpha);
    present(hwnd, &canvas, at[0], at[1], alpha);
    if before.is_none() {
        unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    }
    SHOWN.with(|s| s.borrow_mut()[k] = Some((look, at)));
}

const UI_FONT: &str = "Segoe UI";
/// falls back to other fonts for plain symbols
const EMOJI_FONT: &str = "Segoe UI Emoji";
const ICON_FONTS: [&str; 2] = ["Segoe Fluent Icons", "Segoe MDL2 Assets"];
/// segoe "Ringer" (bell) under read all's check
const BELL: &str = "\u{EA8F}";
/// segoe "Hide" (crossed eye) and "View" (eye)
const EYE_CROSSED: &str = "\u{ED1A}";
const EYE: &str = "\u{E890}";

fn icon_font() -> &'static str {
    static FACE: OnceLock<&'static str> = OnceLock::new();
    FACE.get_or_init(|| {
        ICON_FONTS
            .into_iter()
            .find(|f| font_exists(f))
            .unwrap_or(ICON_FONTS[1])
    })
}

/// grey like the top bar's own buttons, blurple on hover, green done, red failed
fn draw_read_all(l: &Look) -> Canvas {
    let mut c = Canvas::new(l.w, l.h);
    let scale = f32::from_bits(l.scale_bits).max(1.0);
    let (w, h) = (l.w as f32, l.h as f32);
    let back = match l.state {
        2 => Some(GREEN),
        3 => Some(RED),
        _ if l.pressed => Some(BLURPLE_DARK),
        _ if l.hover => Some(BLURPLE),
        _ => None,
    };
    // all of it takes clicks
    c.round_rect(
        [0.0, 0.0, w, h],
        (4.0 * scale).min(h / 2.0),
        back.unwrap_or(CLEAR),
    );
    let ink = match (back, l.state) {
        (Some(_), _) => WHITE,
        (None, 1) => MUTED,
        (None, _) => ICON,
    };
    // bell + a check badge at its lower right, drawn on its own canvas so the badge's
    // gap cuts the bell and not the background
    let mut icon = Canvas::new(l.w, l.h);
    let m = w.min(h);
    let size = (m * 0.66).round() as i32;
    let shift = (m * 0.06).round() as i32;
    icon.text_in(
        BELL,
        icon_font(),
        size,
        400,
        [-shift, -shift, l.w, l.h],
        CENTRED,
        ink,
    );
    let d = m * 0.44;
    let (bx, by) = (
        w / 2.0 + m * 0.5 - d - m * 0.02,
        h / 2.0 + m * 0.5 - d - m * 0.02,
    );
    let gap = (1.3 * scale).max(m * 0.06);
    icon.cut_round_rect(
        [bx - gap, by - gap, d + 2.0 * gap, d + 2.0 * gap],
        d / 2.0 + gap,
    );
    icon.round_rect([bx, by, d, d], d / 2.0, ink);
    let u = d / 12.0;
    icon.cut_strokes(
        &[
            [bx + 3.4 * u, by + 6.2 * u, bx + 5.3 * u, by + 8.1 * u],
            [bx + 5.3 * u, by + 8.1 * u, bx + 8.8 * u, by + 4.3 * u],
        ],
        (1.7 * u).max(1.2),
    );
    c.over(&icon, 0, 1.0, 0..l.h);
    c
}

fn draw_toggle(l: &Look) -> Canvas {
    let mut c = Canvas::new(l.w, l.h);
    let s = f32::from_bits(l.scale_bits);
    let r = [0.0, 0.0, l.w as f32, l.h as f32];
    c.round_rect(r, 6.0 * s, if l.hover { HOVER } else { CLEAR });
    let on = l.state == 1;
    let colour = match (on, l.hover) {
        (true, _) => BLURPLE,
        (false, true) => TEXT,
        (false, false) => ICON,
    };
    let size = (l.h as f32 * 0.6).round() as i32;
    c.text(
        if on { EYE_CROSSED } else { EYE },
        icon_font(),
        size,
        400,
        colour,
    );
    c
}

/// a plugin's icon, looks like the toggle
fn draw_icon(l: &Look) -> Canvas {
    let mut c = Canvas::new(l.w, l.h);
    let s = f32::from_bits(l.scale_bits);
    let back = match (l.hover, l.pressed) {
        (_, true) => Rgba(255, 255, 255, 36),
        (true, _) => HOVER,
        _ => CLEAR,
    };
    c.round_rect([0.0, 0.0, l.w as f32, l.h as f32], 6.0 * s, back);
    let colour = match (l.state == 1, l.hover) {
        (true, _) => BLURPLE,
        (false, true) => TEXT,
        (false, false) => ICON,
    };
    let face = if icon_buttons::from_icon_font(&l.text) {
        icon_font()
    } else {
        EMOJI_FONT
    };
    let size = (l.h as f32 * 0.6).round() as i32;
    c.text(&l.text, face, size, 400, colour);
    c
}

fn draw_tip(l: &Look) -> Canvas {
    let mut c = Canvas::new(l.w, l.h);
    let s = f32::from_bits(l.scale_bits);
    c.round_rect([0.0, 0.0, l.w as f32, l.h as f32], 5.0 * s, TIP_BG);
    c.text(&l.text, UI_FONT, (13.0 * s).round() as i32, 600, TEXT);
    c
}

/// lighter so it reads on the dark bar, dark colours more so
fn ink(c: Rgba) -> Rgba {
    let mix = |v: u8, by: f32| (v as f32 + (255.0 - v as f32) * by).round() as u8;
    let mut by = 0.14;
    loop {
        let l = Rgba(mix(c.0, by), mix(c.1, by), mix(c.2, by), 255);
        let bright = 0.299 * l.0 as f32 + 0.587 * l.1 as f32 + 0.114 * l.2 as f32;
        if bright >= 125.0 || by >= 1.0 {
            return l;
        }
        by += 0.05;
    }
}

/// a plugin's text: a pill with a dot in its colour, or grey like discord's own
fn draw_item(l: &Look) -> Canvas {
    let mut c = Canvas::new(l.w, l.h);
    let s = f32::from_bits(l.scale_bits);
    let (w, h) = (l.w as f32, l.h as f32);
    let button = l.state == 1;
    let (hover, pressed) = (button && l.hover, button && l.pressed);
    let (left, colour) = match l.tint {
        Some(t) => {
            let a = match (hover, pressed) {
                (_, true) => 90,
                (true, _) => 64,
                _ => 38,
            };
            c.round_rect([0.0, 0.0, w, h], h / 2.0, Rgba(t.0, t.1, t.2, a));
            let d = 6.0 * s;
            c.round_rect([8.0 * s, (h - d) / 2.0, d, d], d / 2.0, t);
            (PILL_LEFT, ink(t))
        }
        None => {
            let back = match (hover, pressed) {
                (_, true) => Rgba(255, 255, 255, 36),
                (true, _) => HOVER,
                _ => CLEAR,
            };
            c.round_rect([0.0, 0.0, w, h], 4.0 * s, back);
            (PLAIN_SIDE, if hover { TEXT } else { ICON })
        }
    };
    let left = (left * s).round() as i32;
    let right = (if l.tint.is_some() {
        PILL_RIGHT
    } else {
        PLAIN_SIDE
    } * s)
        .round() as i32;
    c.text_in(
        &l.text,
        UI_FONT,
        (12.0 * s).round() as i32,
        600,
        [left, 0, l.w - left - right, l.h],
        LINE,
        colour,
    );
    c
}

const PILL_LEFT: f32 = 18.0;
const PILL_RIGHT: f32 = 9.0;
const PLAIN_SIDE: f32 = 8.0;
const ITEM_WIDEST: f32 = 220.0;

/// every digit is as wide as a 0 so a clock doesn't wobble. 2px for rounding
fn item_width(item: &Item, s: f32) -> i32 {
    let sides = if item.color.is_some() {
        PILL_LEFT + PILL_RIGHT
    } else {
        2.0 * PLAIN_SIDE
    };
    let text = text_width(&item.text, UI_FONT, (12.0 * s).round() as i32, 600);
    (text + (sides * s).round() as i32 + 2).min((ITEM_WIDEST * s).round() as i32)
}

/// a row right of read all, or starting in its place while that's off. stops at the first
/// one that would end past `limit`
fn item_places(
    read_all: [i32; 4],
    read_all_on: bool,
    widths: &[i32],
    s: f32,
    limit: i32,
) -> Vec<[i32; 4]> {
    let gap = (8.0 * s).round() as i32;
    let h = (20.0 * s).round() as i32;
    let y = read_all[1] + (read_all[3] - h) / 2;
    let mut x = read_all[0] + if read_all_on { read_all[2] + gap } else { 0 };
    let mut out = Vec::new();
    for &w in widths {
        if x + w > limit {
            break;
        }
        out.push([x, y, w, h]);
        x += w + gap;
    }
    out
}

/// discord's title is in the middle of the bar, the items stay left of it
fn item_limit(window: i32, s: f32) -> i32 {
    window / 2 - (120.0 * s).round() as i32
}

/// lets the mouse through to discord, or not
fn let_through(hwnd: HWND, through: bool) {
    unsafe {
        let was = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let bit = WS_EX_TRANSPARENT as isize;
        let now = if through { was | bit } else { was & !bit };
        if now != was {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, now);
        }
    }
}

/// the old call-timer() switch, drawn like a plugin's item
fn call_timer() -> Option<(top_bar::Key, Item)> {
    let text = crate::voice::clock(crate::voice::elapsed()?);
    let item = Item {
        text,
        color: Some([GREEN.0, GREEN.1, GREEN.2]),
        ..Item::default()
    };
    Some(((String::new(), 0), item))
}

fn icon_item(b: icon_buttons::Button) -> Item {
    Item {
        text: b.icon,
        tooltip: b.tooltip,
        button: true,
        icon: true,
        active: b.active,
        ..Item::default()
    }
}

/// going left from the file-name toggle, or starting in its place while that's off
fn box_places(toggle: [i32; 4], gap: i32, limit: i32, toggle_on: bool, n: usize) -> Vec<[i32; 4]> {
    let [x, y, w, h] = toggle;
    (0..n.min(BOXES) as i32)
        .map(|i| [x - (i + toggle_on as i32) * (w + gap), y, w, h])
        .take_while(|r| r[0] >= limit)
        .collect()
}

fn tick_boxes(places: &anchors::Places, toggle: Option<[i32; 4]>, toggle_on: bool) -> Vec<Placed> {
    let buttons = icon_buttons::at(icon_buttons::Place::MessageBox);
    let at = toggle.map_or(Vec::new(), |t| {
        let (gap, limit) = (places.toggle_gap, places.toggle_limit);
        box_places(t, gap, limit, toggle_on, buttons.len())
    });
    let items = buttons.into_iter().map(|(k, b)| (k, icon_item(b)));
    items.zip(at).collect()
}

type Placed = ((top_bar::Key, Item), [i32; 4]);

fn tick_items(client: &RECT, places: &anchors::Places, read_all_on: bool) -> Vec<Placed> {
    let s = places.scale.max(1.0);
    let icons = icon_buttons::at(icon_buttons::Place::TopBar);
    let items: Vec<(top_bar::Key, Item)> = call_timer()
        .into_iter()
        .chain(top_bar::items())
        .chain(icons.into_iter().map(|(k, b)| (k, icon_item(b))))
        .collect();
    let at = match places.read_all {
        Some(r) if r[1] >= 0 && r[1] + r[3] <= client.bottom => {
            let width = |i: &Item| if i.icon { r[2] } else { item_width(i, s) };
            let widths: Vec<i32> = items.iter().map(|(_, i)| width(i)).collect();
            let mut at = item_places(r, read_all_on, &widths, s, item_limit(client.right, s));
            for (at, (_, i)) in at.iter_mut().zip(&items) {
                if i.icon {
                    // as high as read all
                    *at = [at[0], r[1], r[2], r[3]];
                }
            }
            at
        }
        _ => Vec::new(),
    };
    items.into_iter().zip(at).collect()
}

/// `n` windows from `first`, the ones left over are hidden
fn show_items(origin: POINT, s: f32, first: usize, n: usize, placed: Vec<Placed>) {
    let mut row = placed.into_iter();
    for k in first..first + n {
        let i = k - ITEM;
        let Some(((key, item), r)) = row.next() else {
            SLOTS.with(|s| s.borrow_mut()[i] = None);
            hide(k);
            continue;
        };
        let takes_mouse = item.button || item.tooltip.is_some();
        // another item moved in here: a press on the old one isn't a click on this one
        let same = slot(k).is_some_and(|(was, w)| was == key && w.icon == item.icon);
        if !same || !takes_mouse {
            set_flag(&HOVERED, k, false);
            set_flag(&PRESSED, k, false);
        }
        let hwnd = WINDOWS.with(|w| w.get()[k]);
        if !hwnd.is_null() {
            let_through(hwnd, !takes_mouse);
        }
        let look = Look {
            w: r[2],
            h: r[3],
            scale_bits: s.to_bits(),
            hover: flag(&HOVERED, k),
            pressed: flag(&PRESSED, k),
            state: if item.icon { item.active } else { item.button } as u8,
            text: item.text.clone(),
            tint: item.color.map(|[r, g, b]| Rgba(r, g, b, 255)),
            ..Look::default()
        };
        let draw = if item.icon { draw_icon } else { draw_item };
        SLOTS.with(|s| s.borrow_mut()[i] = Some((key, item)));
        show(k, look, [origin.x + r[0], origin.y + r[1]], draw);
    }
}

/// the player and the room for it. nothing of either without a song
fn tick_player(origin: POINT, client: &RECT) {
    let shown = crate::spotify::now().and_then(|t| {
        let p = dock::place()?;
        let compact = crate::spotify::compact();
        let open = !compact || flag(&HOVERED, PLAYER) || flag(&PRESSED, PLAYER);
        let (low, high) = match (crate::spotify::folded(), compact, open) {
            (true, ..) => (player::TINY, player::TINY),
            (_, false, _) => (player::HIGH, player::HIGH),
            (_, true, true) => (player::LOW, player::HIGH),
            (_, true, false) => (player::LOW, player::LOW),
        };
        let top = p.card[1] - high;
        // some of the lists has to stay
        (top >= 240.0).then_some((t, p, top, low, high))
    });
    let Some((t, p, top, low, high)) = shown else {
        dock::set_player(None, 0.0);
        hide(PLAYER);
        return;
    };
    let b = [p.card[0], top, p.card[2], high];
    dock::set_player(Some(b), low);
    let r = anchors::px([b[0], b[1], b[2], high + player::FOOT], p.scale);
    if p.covered || r[0] + r[2] > client.right || r[1] + r[3] > client.bottom {
        hide(PLAYER);
        return;
    }
    let look = Look {
        w: r[2],
        h: r[3],
        scale_bits: p.scale.to_bits(),
        player: Some(player::look(&t, r[2], r[3], p.scale)),
        ..Look::default()
    };
    show(PLAYER, look, [origin.x + r[0], origin.y + r[1]], |l| {
        player::draw(l, t.cover.as_deref())
    });
}

/// a click or esc may close what's over the player
fn watch_clicks(discord: HWND, origin: POINT) {
    thread_local!(static DOWN: Cell<[bool; 3]> = const { Cell::new([false; 3]) });
    let keys = [VK_LBUTTON, VK_RBUTTON, VK_ESCAPE];
    // the low bit: pressed since the last look, so a quick one counts too
    let state = keys.map(|k| unsafe { GetAsyncKeyState(k as i32) } as u16);
    let down = state.map(|s| s & 0x8000 != 0);
    let before = DOWN.with(|d| d.replace(down));
    if unsafe { GetForegroundWindow() } != discord {
        return;
    }
    let pressed = |i: usize| !before[i] && (down[i] || state[i] & 1 != 0);
    if pressed(2) {
        dock::clicked(None);
    }
    if pressed(0) || pressed(1) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        dock::clicked(Some([p.x - origin.x, p.y - origin.y]));
    }
}

fn tick() {
    let discord = crate::overlay::main_hwnd();
    let owner = WINDOWS.with(|w| w.get());
    let usable = !discord.is_null()
        && unsafe {
            IsWindow(discord) != 0 && IsWindowVisible(discord) != 0 && IsIconic(discord) == 0
        };
    let read_all_on = crate::read_all::showing();
    let toggle_on = crate::uploads::active();
    let player_on = crate::spotify::showing();
    let items_on = top_bar::in_use() || icon_buttons::in_use() || crate::voice::showing();
    let toasts_on = notifications::any();
    // toasts only need the window, not discord's views
    anchors::set_active(read_all_on || toggle_on || player_on || items_on);
    let any = read_all_on || toggle_on || player_on || items_on || toasts_on;
    if !player_on {
        dock::set_player(None, 0.0);
    }
    if !usable || !any {
        (0..WINDOW_COUNT).for_each(hide);
        return;
    }
    let ours_ok = owner
        .iter()
        .all(|&h| !h.is_null() && unsafe { IsWindow(h) != 0 });
    let owned_by = OWNER.with(|o| o.get());
    if !ours_ok || owned_by != discord {
        (0..WINDOW_COUNT).for_each(hide);
        for h in owner {
            if !h.is_null() {
                unsafe { DestroyWindow(h) };
            }
        }
        WINDOWS.with(|w| w.set(create(discord)));
        OWNER.with(|o| o.set(discord));
    }

    let places = anchors::places();
    let mut origin = POINT { x: 0, y: 0 };
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe {
        ClientToScreen(discord, &mut origin);
        GetClientRect(discord, &mut client);
    }
    let fits = |r: &[i32; 4]| {
        r[2] > 0
            && r[3] > 0
            && r[0] >= 0
            && r[1] >= 0
            && r[0] + r[2] <= client.right
            && r[1] + r[3] <= client.bottom
    };
    let scale_bits = places.scale.to_bits();

    match places.read_all.filter(|r| read_all_on && fits(r)) {
        Some(r) => {
            let (p, ago) = crate::read_all::progress();
            let state = match p {
                crate::read_all::Progress::Working if ago < 10_000 => 1,
                crate::read_all::Progress::Done if ago < 1_500 => 2,
                crate::read_all::Progress::Failed if ago < 2_500 => 3,
                _ => 0,
            };
            let look = Look {
                w: r[2],
                h: r[3],
                scale_bits,
                hover: flag(&HOVERED, READ_ALL),
                pressed: flag(&PRESSED, READ_ALL),
                state,
                ..Look::default()
            };
            show(
                READ_ALL,
                look,
                [origin.x + r[0], origin.y + r[1]],
                draw_read_all,
            );
        }
        None => hide(READ_ALL),
    }

    match places.toggle.filter(|r| toggle_on && fits(r)) {
        Some(r) => {
            let look = Look {
                w: r[2],
                h: r[3],
                scale_bits,
                hover: flag(&HOVERED, TOGGLE),
                pressed: flag(&PRESSED, TOGGLE),
                state: (!crate::uploads::paused()) as u8,
                ..Look::default()
            };
            show(
                TOGGLE,
                look,
                [origin.x + r[0], origin.y + r[1]],
                draw_toggle,
            );
        }
        None => hide(TOGGLE),
    }

    let s = places.scale.max(1.0);
    let row = tick_items(&client, &places, read_all_on);
    show_items(origin, s, ITEM, ITEMS, row);
    let boxes = tick_boxes(&places, places.toggle.filter(|r| fits(r)), toggle_on);
    show_items(origin, s, BOX, BOXES, boxes);

    if player_on {
        watch_clicks(discord, origin);
        tick_player(origin, &client);
    } else {
        hide(PLAYER);
    }
    tick_toasts(discord, origin, &client);

    let hovered =
        (0..CLICKABLE).find(|&k| flag(&HOVERED, k) && SHOWN.with(|s| s.borrow()[k].is_some()));
    let since = HOVER_SINCE.with(|h| h.get());
    match (hovered, since) {
        (Some(k), Some(t))
            if t.elapsed() >= TIP_AFTER
                && (k != PLAYER || (player::tip().is_some() && !flag(&PRESSED, k)))
                && (k < ITEM || slot(k).is_some_and(|(_, i)| i.tooltip.is_some())) =>
        {
            let zone = player::tip().filter(|_| k == PLAYER);
            let item = slot(k).and_then(|(_, i)| i.tooltip).unwrap_or_default();
            let text = match k {
                ITEM.. => item.as_str(),
                PLAYER => zone.map_or("", |z| z.0),
                READ_ALL => match crate::read_all::progress() {
                    (crate::read_all::Progress::Failed, ago) if ago < 2_500 => {
                        "Couldn't mark them read (see Cinder's log)"
                    }
                    _ => "Mark all servers as read",
                },
                _ if crate::uploads::paused() => "Random file names: off (click to turn on)",
                _ => "Random file names: on (click to turn off)",
            };
            let s = places.scale.max(1.0);
            let size = (13.0 * s).round() as i32;
            let w = text_width(text, UI_FONT, size, 600) + (20.0 * s) as i32;
            let h = (30.0 * s) as i32;
            let Some((look_k, at)) = SHOWN.with(|sh| sh.borrow()[k].clone()) else {
                return;
            };
            let gap = (8.0 * s) as i32;
            let at = if let Some((_, r)) = zone {
                [
                    (at[0] + r[0] + (r[2] - w) / 2).max(origin.x + gap),
                    at[1] + r[1] - h - gap / 2,
                ]
            } else if k == READ_ALL || (ITEM..BOX).contains(&k) {
                // under it, kept inside the window
                [
                    (at[0] + look_k.w / 2 - w / 2).max(origin.x + gap),
                    at[1] + look_k.h + gap,
                ]
            } else {
                // and not past the right edge
                let x = (at[0] + look_k.w / 2 - w / 2).min(origin.x + client.right - w - gap);
                [x.max(origin.x + gap), at[1] - h - gap]
            };
            let look = Look {
                w,
                h,
                scale_bits,
                text: text.into(),
                ..Look::default()
            };
            show(TIP, look, at, draw_tip);
        }
        _ => hide(TIP),
    }

    // pointer left without the window noticing (it moved or hid)
    if hovered.is_some() {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        for k in 0..CLICKABLE {
            if let Some((l, at)) = SHOWN.with(|s| s.borrow()[k].clone()) {
                let inside = p.x >= at[0] && p.y >= at[1] && p.x < at[0] + l.w && p.y < at[1] + l.h;
                if !inside && !flag(&PRESSED, k) {
                    set_flag(&HOVERED, k, false);
                }
            }
        }
    }
}

thread_local! {
    static OWNER: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
}

// in-app notifications

const TOAST_WIDTH: f32 = 340.0;
const TOAST_PAD: f32 = 12.0;
const TOAST_ICON: f32 = 28.0;
const TOAST_GAP: f32 = 8.0;
/// under discord's top bar
const TOAST_TOP: f32 = 44.0;
const TOAST_BG: Rgba = hex(0x1e1f22);
const TOAST_HOVER_BG: Rgba = hex(0x26272b);
const TOAST_EDGE: Rgba = hex(0x34363c);
const YELLOW: Rgba = hex(0xf0b232);

fn kind_colour(k: NoticeKind) -> Rgba {
    match k {
        NoticeKind::Info => BLURPLE,
        NoticeKind::Success => GREEN,
        NoticeKind::Warning => YELLOW,
        NoticeKind::Error => RED,
    }
}

fn kind_glyph(k: NoticeKind) -> &'static str {
    match k {
        NoticeKind::Info => "\u{E946}",
        NoticeKind::Success => "\u{E73E}",
        NoticeKind::Warning => "\u{E7BA}",
        NoticeKind::Error => "\u{E711}",
    }
}

/// how tall a toast is at scale `s` with `lines` lines of text
fn toast_height(s: f32, lines: u8, line_h: i32, source: bool) -> i32 {
    let mut h = TOAST_PAD * 2.0 + 20.0;
    if source {
        h += 17.0;
    }
    (h * s).round() as i32 + lines as i32 * line_h
}

fn toast_look(n: &Notice, s: f32, now: Instant, hover: bool) -> Look {
    let w = (TOAST_WIDTH * s).round() as i32;
    let room = w - ((TOAST_PAD * 2.0 + TOAST_ICON + 6.0) * s) as i32;
    let (lines, line_h) = match n.text.as_str() {
        "" => (0, 0),
        t => {
            let (n, h) = text_lines(t, UI_FONT, (13.0 * s).round() as i32, 400, room);
            (n.clamp(1, 4) as u8, h)
        }
    };
    let h = toast_height(s, lines, line_h, n.source.is_some());
    Look {
        w,
        h,
        scale_bits: s.to_bits(),
        hover,
        toast: Some(ToastLook {
            title: n.title.clone(),
            text: n.text.clone(),
            kind: n.kind,
            source: n.source.clone(),
            lines,
            line_h: line_h as u16,
            alpha: (n.opacity(now) * 255.0).round() as u8,
        }),
        ..Look::default()
    }
}

fn draw_toast(l: &Look) -> Canvas {
    let mut c = Canvas::new(l.w, l.h);
    let Some(t) = &l.toast else { return c };
    let s = f32::from_bits(l.scale_bits);
    let (w, h) = (l.w as f32, l.h as f32);
    let colour = kind_colour(t.kind);
    c.round_rect([0.0, 0.0, w, h], 8.0 * s, TOAST_EDGE);
    let bg = if l.hover { TOAST_HOVER_BG } else { TOAST_BG };
    c.round_rect([s, s, w - 2.0 * s, h - 2.0 * s], 7.0 * s, bg);
    c.round_rect([s, s, 3.0 * s, h - 2.0 * s], 1.5 * s, colour);

    let pad = (TOAST_PAD * s).round() as i32;
    let icon = (TOAST_ICON * s).round() as i32;
    c.text_in(
        kind_glyph(t.kind),
        icon_font(),
        (17.0 * s).round() as i32,
        400,
        [pad, pad, icon, (20.0 * s) as i32],
        CENTRED,
        colour,
    );
    let x = pad + icon + (6.0 * s) as i32;
    let room = l.w - x - pad;
    let mut y = pad;
    let title_h = (20.0 * s).round() as i32;
    c.text_in(
        &t.title,
        UI_FONT,
        (14.0 * s).round() as i32,
        600,
        [x, y, room, title_h],
        LINE,
        WHITE,
    );
    y += title_h;
    if t.lines > 0 {
        let line_h = t.line_h as i32;
        let flags = DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS | DT_NOPREFIX;
        let r = [x, y, room, line_h * t.lines as i32];
        c.text_in(
            &t.text,
            UI_FONT,
            (13.0 * s).round() as i32,
            400,
            r,
            flags,
            TEXT,
        );
        y += line_h * t.lines as i32;
    }
    if let Some(src) = &t.source {
        let r = [x, y + (1.0 * s) as i32, room, (16.0 * s) as i32];
        c.text_in(src, UI_FONT, (11.5 * s).round() as i32, 600, r, LINE, MUTED);
    }
    c
}

fn tick_toasts(discord: HWND, origin: POINT, client: &RECT) {
    if crate::ui::settings_in_front() {
        (TOAST..TIP).for_each(hide);
        TOAST_IDS.with(|t| t.set([0; TOASTS]));
        return;
    }
    let up = notifications::showing();
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(discord) };
    let s = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
    let now = Instant::now();
    let mut ids = [0u64; TOASTS];
    let mut y = origin.y + (TOAST_TOP * s).round() as i32;
    for (k, id) in ids.iter_mut().enumerate() {
        let Some(n) = up.get(k) else {
            hide(TOAST + k);
            continue;
        };
        let look = toast_look(n, s, now, flag(&HOVERED, TOAST + k));
        let x = origin.x + client.right - look.w - (16.0 * s).round() as i32;
        // a narrow window or a short one: no room
        if x < origin.x || y + look.h > origin.y + client.bottom {
            hide(TOAST + k);
            continue;
        }
        *id = n.id;
        let h = look.h;
        show(TOAST + k, look, [x, y], draw_toast);
        y += h + (TOAST_GAP * s).round() as i32;
    }
    TOAST_IDS.with(|t| t.set(ids));
}

fn run() {
    if !register() {
        log::warn!("buttons: can't register their window class");
        return;
    }
    log::info!("buttons: on");
    loop {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if crate::breaker::guard("buttons.tick", tick).is_err() {
            (0..WINDOW_COUNT).for_each(hide);
            dock::set_player(None, 0.0);
            std::thread::sleep(Duration::from_secs(1));
        }
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, TICK.as_millis() as u32, QS_ALLINPUT)
        };
    }
}

mod player;

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str, color: Option<[u8; 3]>, button: bool) -> Item {
        Item {
            text: text.into(),
            color,
            button,
            ..Item::default()
        }
    }

    #[test]
    fn items_go_in_a_row_next_to_read_all() {
        let bell = [76, 4, 24, 24];
        let on = item_places(bell, true, &[60, 40, 300], 1.0, 400);
        assert_eq!(
            on,
            [[108, 6, 60, 20], [176, 6, 40, 20]],
            "no room for the 3rd"
        );
        let off = item_places(bell, false, &[60], 1.0, 400);
        assert_eq!(off[0][0], 76);
        // small windows leave room for discord's title
        assert!(item_limit(940, 1.0) <= 350);
        assert!(item_places(bell, true, &[60], 1.0, 100).is_empty());
    }

    #[test]
    fn plugin_buttons_go_left_of_the_message_boxs_own() {
        let toggle = [800, 700, 32, 32];
        let x = |on, n, limit| -> Vec<i32> {
            let at = box_places(toggle, 4, limit, on, n);
            at.iter().map(|r| r[0]).collect()
        };
        assert_eq!(x(false, 2, 0), [800, 764]);
        assert_eq!(x(true, 2, 0), [764, 728]);
        assert_eq!(x(true, 9, 0).len(), BOXES);
        assert_eq!(x(true, 4, 720), [764, 728], "the text keeps its half");
    }

    /// writes plugins' icon buttons to CINDER_ICONS_PREVIEW (bmp)
    #[test]
    #[ignore = "writes a picture; set CINDER_ICONS_PREVIEW"]
    fn icons_preview() {
        let Some(out) = std::env::var_os("CINDER_ICONS_PREVIEW") else {
            return;
        };
        let mut columns = Vec::new();
        for (icon, active, hover) in [
            ("\u{e713}", false, false),
            ("\u{e713}", false, true),
            ("\u{e713}", true, false),
            ("\u{1f600}", false, false),
            ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", false, false),
            ("\u{2764}\u{fe0f}", false, false),
            ("\u{2605}", true, true),
            ("B", false, false),
        ] {
            let look = Look {
                w: 32,
                h: 32,
                scale_bits: 1.0_f32.to_bits(),
                hover,
                state: active as u8,
                text: icon.into(),
                ..Look::default()
            };
            let mut back = Canvas::new(32, 32);
            back.round_rect([0.0, 0.0, 32.0, 32.0], 0.0, hex(0x383a40));
            back.over(&draw_icon(&look), 0, 1.0, 0..32);
            columns.push(back);
        }
        write_bmp(&columns, 3, out);
    }

    #[test]
    fn a_clock_keeps_its_width_and_long_text_has_a_limit() {
        let green = Some([0x23, 0xa5, 0x5a]);
        let w = |t: &str| item_width(&item(t, green, false), 1.0);
        assert_eq!(w("12:34"), w("11:11"));
        assert_eq!(w(&"W".repeat(40)), ITEM_WIDEST as i32);
    }

    #[test]
    fn dark_colours_still_read() {
        for c in [0x000000, 0x0000ff, 0x23a55a, 0xffffff] {
            let Rgba(r, g, b, _) = ink(hex(c));
            assert!(r as u32 + g as u32 * 2 + b as u32 >= 440, "{c:06x}");
        }
    }

    /// writes top bar items at 100% and 150% to CINDER_ITEMS_PREVIEW (bmp)
    #[test]
    #[ignore = "writes a picture; set CINDER_ITEMS_PREVIEW"]
    fn items_preview() {
        let Some(out) = std::env::var_os("CINDER_ITEMS_PREVIEW") else {
            return;
        };
        let mut columns = Vec::new();
        for s in [1.0_f32, 1.5] {
            for (i, hover) in [
                (item("1:02:33", Some([0x23, 0xa5, 0x5a]), false), false),
                (item("Water break", Some([0x58, 0x65, 0xf2]), true), false),
                (item("Water break", Some([0x58, 0x65, 0xf2]), true), true),
                (item("Notes", None, true), false),
                (item("Notes", None, true), true),
                (
                    item(&"Very long text ".repeat(3), Some([0x40, 0, 0]), false),
                    false,
                ),
            ] {
                let look = Look {
                    w: item_width(&i, s),
                    h: (20.0 * s).round() as i32,
                    scale_bits: s.to_bits(),
                    hover,
                    state: i.button as u8,
                    text: i.text,
                    tint: i.color.map(|[r, g, b]| Rgba(r, g, b, 255)),
                    ..Look::default()
                };
                let mut bar = Canvas::new(look.w, look.h);
                bar.round_rect([0.0, 0.0, look.w as f32, look.h as f32], 0.0, hex(0x1e1f22));
                bar.over(&draw_item(&look), 0, 1.0, 0..look.h);
                columns.push(bar);
            }
        }
        write_bmp(&columns, 2, out);
    }

    #[test]
    fn a_pill_is_opaque_inside_and_clear_at_its_corners() {
        let mut c = Canvas::new(48, 20);
        c.round_rect([0.0, 0.0, 48.0, 20.0], 10.0, BLURPLE);
        assert_eq!(c.px[0][3], 0, "corner");
        let mid = (10 * 48 + 24) as usize;
        assert_eq!(c.px[mid], [0xf2, 0x65, 0x58, 255]);
    }

    #[test]
    fn text_draws_something() {
        let mut c = Canvas::new(60, 20);
        c.text("Read All", UI_FONT, 12, 600, WHITE);
        assert!(c.px.iter().any(|p| p[3] > 128));
        assert!(text_width("Read All", UI_FONT, 12, 600) > 20);
    }

    #[test]
    fn the_icon_font_has_the_eye() {
        let mut c = Canvas::new(24, 24);
        c.text(EYE_CROSSED, icon_font(), 18, 400, WHITE);
        assert!(c.px.iter().any(|p| p[3] > 128));
    }

    /// writes notifications at 100% and 150% to CINDER_TOASTS_PREVIEW (bmp)
    #[test]
    #[ignore = "writes a picture; set CINDER_TOASTS_PREVIEW"]
    fn toasts_preview() {
        let Some(out) = std::env::var_os("CINDER_TOASTS_PREVIEW") else {
            return;
        };
        let now = Instant::now();
        let notice = |title: &str, text: &str, kind, source: Option<&str>| Notice {
            id: 1,
            title: title.into(),
            text: text.into(),
            kind,
            source: source.map(String::from),
            since: Some(now - Duration::from_secs(1)),
            lasts: Duration::from_secs(5),
        };
        let all = [
            notice("\"Star\" is applied", "539 colours changed in Discord's dark theme.", NoticeKind::Success, None),
            notice("Stretch break", "", NoticeKind::Info, Some("Ghost Hour")),
            notice("Couldn't install Translate", "it needs quick-reactions, which couldn't be installed: the download didn't match its checksum", NoticeKind::Error, None),
            notice("Cinder switched something off", "Discord crashed twice right after starting, so Cinder switched off its section and pages in Discord's settings. Turn them back on with Ctrl+Shift+Comma > About > Inside Discord.", NoticeKind::Warning, None),
        ];
        let mut columns = Vec::new();
        for s in [1.0_f32, 1.5] {
            let looks: Vec<Look> = all
                .iter()
                .enumerate()
                .map(|(i, n)| toast_look(n, s, now, i == 1))
                .collect();
            let gap = (TOAST_GAP * s) as i32;
            let w = looks[0].w + 2 * gap;
            let h = looks.iter().map(|l| l.h + gap).sum::<i32>() + gap;
            let mut col = Canvas::new(w, h);
            col.round_rect([0.0, 0.0, w as f32, h as f32], 0.0, hex(0x313338));
            let mut y = gap;
            for l in &looks {
                let t = draw_toast(l);
                for ty in 0..l.h {
                    for tx in 0..l.w {
                        let p = t.px[(ty * l.w + tx) as usize];
                        let a = p[3] as f32 / 255.0;
                        let d = &mut col.px[((y + ty) * w + gap + tx) as usize];
                        for i in 0..3 {
                            d[i] = (p[i] as f32 + d[i] as f32 * (1.0 - a)).round() as u8;
                        }
                    }
                }
                y += l.h + gap;
            }
            columns.push(col);
        }
        write_bmp(&columns, 1, out);
    }

    /// writes read all's looks over a drawing of the top bar to CINDER_CHIP_PREVIEW (bmp)
    #[test]
    #[ignore = "writes a picture; set CINDER_CHIP_PREVIEW"]
    fn chip_preview() {
        let Some(out) = std::env::var_os("CINDER_CHIP_PREVIEW") else {
            return;
        };
        let rail = Rgba(0x1e, 0x1f, 0x22, 255);
        let mut columns: Vec<Canvas> = Vec::new();
        for scale in [1.0_f32, 1.5] {
            let px = |v: f32| (v * scale).round() as i32;
            {
                for (state, hover) in [(0, false), (0, true), (2, false), (3, false)] {
                    let mut col = Canvas::new(px(108.0), px(80.0));
                    col.round_rect([0.0, 0.0, col.w as f32, col.h as f32], 0.0, rail);
                    let s40 = px(40.0) as f32;
                    col.round_rect(
                        [px(20.0) as f32, px(32.0) as f32, s40, s40],
                        px(14.0) as f32,
                        BLURPLE,
                    );
                    let bw = px(24.0);
                    for (x0, dir) in [(px(12.0), -1.0_f32), (px(44.0), 1.0)] {
                        let (cx, cy, a) = (
                            x0 as f32 + bw as f32 / 2.0,
                            px(4.0) as f32 + bw as f32 / 2.0,
                            4.0 * scale,
                        );
                        col.strokes(
                            &[
                                [cx - a * 1.4, cy, cx + a * 1.4, cy],
                                [cx + dir * a * 1.4, cy, cx + dir * a * 0.2, cy - a * 1.1],
                                [cx + dir * a * 1.4, cy, cx + dir * a * 0.2, cy + a * 1.1],
                            ],
                            1.4 * scale,
                            ICON,
                        );
                    }
                    let (w, h) = (bw, bw);
                    let chip = draw_read_all(&Look {
                        w,
                        h,
                        scale_bits: scale.to_bits(),
                        hover,
                        state,
                        ..Look::default()
                    });
                    let (x0, y0) = (px(76.0), px(4.0));
                    for y in 0..h {
                        for x in 0..w {
                            let p = chip.px[(y * w + x) as usize];
                            let a = p[3] as f32 / 255.0;
                            let (tx, ty) = (x0 + x, y0 + y);
                            if tx < 0 || tx >= col.w || ty >= col.h {
                                continue;
                            }
                            let d = &mut col.px[(ty * col.w + tx) as usize];
                            for i in 0..3 {
                                d[i] = (p[i] as f32 + d[i] as f32 * (1.0 - a)).round() as u8;
                            }
                        }
                    }
                    columns.push(col);
                }
            }
        }
        write_bmp(&columns, 3, out);
    }

    /// side by side, k times bigger, 24-bit (bottom row first)
    pub(super) fn write_bmp(columns: &[Canvas], k: usize, out: std::ffi::OsString) {
        let cw: Vec<usize> = columns.iter().map(|c| c.w as usize + 8).collect();
        let (w, h) = (
            cw.iter().sum::<usize>() * k,
            columns.iter().map(|c| c.h).max().unwrap() as usize * k,
        );
        let stride = (w * 3 + 3) & !3;
        let mut bmp = Vec::new();
        bmp.extend(b"BM");
        bmp.extend(((54 + stride * h) as u32).to_le_bytes());
        bmp.extend([0u8; 4]);
        bmp.extend(54u32.to_le_bytes());
        bmp.extend(40u32.to_le_bytes());
        bmp.extend((w as i32).to_le_bytes());
        bmp.extend((h as i32).to_le_bytes());
        bmp.extend(1u16.to_le_bytes());
        bmp.extend(24u16.to_le_bytes());
        bmp.extend([0u8; 24]);
        for y in (0..h).rev() {
            let mut line = Vec::with_capacity(stride);
            for (c, &cwi) in columns.iter().zip(&cw) {
                for x in 0..cwi * k {
                    let (cx, cy) = ((x / k) as i32, (y / k) as i32);
                    if cx < c.w && cy < c.h {
                        let p = c.px[(cy * c.w + cx) as usize];
                        line.extend([p[0], p[1], p[2]]);
                    } else {
                        line.extend([40, 40, 40]);
                    }
                }
            }
            line.resize(stride, 0);
            bmp.extend(line);
        }
        std::fs::write(out, bmp).unwrap();
    }
}
