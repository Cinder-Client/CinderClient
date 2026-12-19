//! Cinder's buttons in Discord's window: Read All in the top bar, next to
//! back and forward (the Read All Notifications plugin), and the file-name
//! toggle next to the composer's buttons (the Anonymise File Names plugin);
//! and the welcome tour's card, the first time Cinder runs.
//!
//! Each button is a small window of Cinder's own on top of Discord's: owned
//! by it (so it stays just above it, minimises with it and isn't in the
//! taskbar), layered (drawn with transparency) and never activated, so
//! Discord keeps the keyboard. [`crate::anchors`] says where they go; this
//! thread moves them there every few milliseconds.

use crate::anchors;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, GdiFlush, GetTextExtentPoint32W, GetTextFaceW, SelectObject, SetBkMode,
    SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, HDC, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    IsIconic, IsWindow, IsWindowVisible, LoadCursorW, MsgWaitForMultipleObjects, PeekMessageW,
    RegisterClassExW, SetCursor, ShowWindow, TranslateMessage, UpdateLayeredWindow, HTTRANSPARENT,
    IDC_ARROW, IDC_HAND, MA_NOACTIVATE, MSG, PM_REMOVE, QS_ALLINPUT, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_SETCURSOR,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02a3;
const TICK: Duration = Duration::from_millis(16);
const TIP_AFTER: Duration = Duration::from_millis(450);
/// The tour shows once Discord's window has been up this long.
const TOUR_AFTER: Duration = Duration::from_secs(3);

static STARTED: OnceLock<Result<(), String>> = OnceLock::new();

/// Start following Discord's window for a plugin's button (once; the
/// buttons show only while their plugin is on).
pub(crate) fn start() -> Result<(), String> {
    anchors::install()?;
    start_thread()
}

/// The thread that keeps Cinder's windows over Discord's (once).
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

mod tour;
pub(crate) use tour::{arm_tour, show_tour};

// --------------------------------------------------------------- colours ---

/// Straight (not premultiplied) RGBA.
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
/// Read All while it works; the tour's quieter text.
const MUTED: Rgba = hex(0x949ba4);
const HOVER: Rgba = Rgba(255, 255, 255, 20);
/// Invisible, but still the window's (clicks on fully clear pixels go through).
const CLEAR: Rgba = Rgba(0, 0, 0, 1);

// --------------------------------------------------------------- canvas ---

/// Premultiplied BGRA pixels, top row first.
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

    /// Paint `c` over pixel `i` with coverage `a` (0..=1).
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

    /// A rounded rectangle, anti-aliased.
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

    /// Line segments `segs` (`[x0, y0, x1, y1]`), `width` thick with round
    /// ends, anti-aliased, in `c` (where they cross is painted once).
    fn strokes(&mut self, segs: &[[f32; 4]], width: f32, c: Rgba) {
        for (i, cover) in self.stroke_cover(segs, width) {
            self.blend(i, c, cover);
        }
    }

    /// Takes away what [`Canvas::strokes`] would paint (makes it clear).
    fn cut_strokes(&mut self, segs: &[[f32; 4]], width: f32) {
        for (i, cover) in self.stroke_cover(segs, width) {
            self.cut(i, cover);
        }
    }

    /// Takes away a rounded rectangle (makes it clear).
    fn cut_round_rect(&mut self, r: [f32; 4], radius: f32) {
        let (x0, y0, x1, y1) = bbox(self, r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = sdf(r, radius, x as f32 + 0.5, y as f32 + 0.5);
                self.cut((y * self.w + x) as usize, (0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    /// Clears pixel `i` by `a` (0..=1).
    fn cut(&mut self, i: usize, a: f32) {
        if a > 0.0 {
            let keep = 1.0 - a.min(1.0);
            for v in &mut self.px[i] {
                *v = (*v as f32 * keep).round() as u8;
            }
        }
    }

    /// The pixels segments `segs`, `width` thick, cover, and by how much.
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

    /// `text`, centred in the canvas, in `face` at `size` pixels.
    fn text(&mut self, text: &str, face: &str, size: i32, weight: i32, c: Rgba) {
        let all = [0, 0, self.w, self.h];
        self.text_in(text, face, size, weight, all, CENTRED, c);
    }

    /// `text` in rectangle `r` (`x, y, w, h`), laid out by DrawText `flags`.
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

/// How far (`x`, `y`) is outside rounded rectangle `r` (negative inside).
fn sdf(r: [f32; 4], radius: f32, x: f32, y: f32) -> f32 {
    let radius = radius.min(r[2] / 2.0).min(r[3] / 2.0).max(0.0);
    let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    let (hw, hh) = (r[2] / 2.0 - radius, r[3] / 2.0 - radius);
    let (qx, qy) = ((x - cx).abs() - hw, (y - cy).abs() - hh);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

/// The pixels (`x0, y0, x1, y1`, end exclusive) of `c` that `r`, grown by
/// `grow`, touches.
fn bbox(c: &Canvas, r: [f32; 4], grow: f32) -> (i32, i32, i32, i32) {
    let x0 = ((r[0] - grow).floor() as i32).clamp(0, c.w);
    let y0 = ((r[1] - grow).floor() as i32).clamp(0, c.h);
    let x1 = ((r[0] + r[2] + grow).ceil() as i32).clamp(0, c.w);
    let y1 = ((r[1] + r[3] + grow).ceil() as i32).clamp(0, c.h);
    (x0, y0, x1, y1)
}

fn to_f(r: [i32; 4]) -> [f32; 4] {
    [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32]
}

/// One line, centred both ways.
const CENTRED: u32 = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
/// Left aligned, wrapped at the rectangle's width.
const WRAPPED: u32 = DT_LEFT | DT_WORDBREAK | DT_NOPREFIX;
/// One line, left aligned, centred vertically.
const LEFT_LINE: u32 = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// A GDI font (caller deletes it).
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

/// A 32-bit DIB of `w`×`h` selected into a new memory DC.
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

/// How much each pixel of a `w`×`h` canvas is covered by `text` drawn in
/// `r` with DrawText `flags` (0..=255).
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

/// The height of `text` wrapped at `width`.
fn text_height(text: &str, face: &str, size: i32, weight: i32, width: i32) -> i32 {
    let Some(dib) = Dib::new(1, 1) else {
        return size * 2;
    };
    let f = font(face, size, weight);
    let mut t: Vec<u16> = text.encode_utf16().collect();
    let mut r = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: 0,
    };
    unsafe {
        let old = SelectObject(dib.dc, f);
        DrawTextW(dib.dc, t.as_mut_ptr(), t.len() as i32, &mut r, WRAPPED | DT_CALCRECT);
        SelectObject(dib.dc, old);
        DeleteObject(f);
    }
    r.bottom
}

/// Whether Windows has `face` (asked for a missing one, GDI picks another).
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

/// `text`'s width in `face` at `size` pixels.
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

/// Put `canvas` on screen as window `hwnd` at `x`, `y`, `alpha` opaque.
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

// -------------------------------------------------------------- buttons ---

const READ_ALL: usize = 0;
const TOGGLE: usize = 1;
const TIP: usize = 2;
const CARD: usize = 3;
const WINDOW_COUNT: usize = 4;

/// What a button looks like (redrawn only when this changes).
#[derive(Clone, PartialEq, Debug)]
struct Look {
    w: i32,
    h: i32,
    scale_bits: u32,
    hover: bool,
    pressed: bool,
    state: u8,
    text: String,
}

/// What a window shows, and where (screen), if it's shown.
type Shown = Option<(Look, [i32; 2])>;

thread_local! {
    static WINDOWS: Cell<[HWND; WINDOW_COUNT]> =
        const { Cell::new([std::ptr::null_mut(); WINDOW_COUNT]) };
    static HOVERED: Cell<[bool; 2]> = const { Cell::new([false; 2]) };
    static PRESSED: Cell<[bool; 2]> = const { Cell::new([false; 2]) };
    static HOVER_SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
    static SHOWN: RefCell<[Shown; WINDOW_COUNT]> = const { RefCell::new([None, None, None, None]) };
    /// The tour card's part under the pointer and the part pressed (see
    /// [`tour::Part`]).
    static CARD_HOVER: Cell<u8> = const { Cell::new(0) };
    static CARD_DOWN: Cell<u8> = const { Cell::new(0) };
    static CARD_TRACKING: Cell<bool> = const { Cell::new(false) };
    /// Since when Discord's window has been up (the tour waits a moment).
    static UP_SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn which(hwnd: HWND) -> Option<usize> {
    WINDOWS.with(|w| w.get().iter().position(|&h| h == hwnd))
}

fn set_flag(cell: &'static std::thread::LocalKey<Cell<[bool; 2]>>, k: usize, v: bool) {
    cell.with(|c| {
        let mut a = c.get();
        if k < 2 {
            a[k] = v;
        }
        c.set(a);
    });
}

fn flag(cell: &'static std::thread::LocalKey<Cell<[bool; 2]>>, k: usize) -> bool {
    k < 2 && cell.with(|c| c.get()[k])
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let k = which(hwnd);
    match (msg, k) {
        (WM_MOUSEACTIVATE, _) => MA_NOACTIVATE as LRESULT,
        (WM_NCHITTEST, Some(TIP)) => HTTRANSPARENT as LRESULT,
        (WM_SETCURSOR, Some(CARD)) => {
            let hand = CARD_HOVER.with(|h| h.get()) != 0;
            SetCursor(LoadCursorW(
                std::ptr::null_mut(),
                if hand { IDC_HAND } else { IDC_ARROW },
            ));
            1
        }
        (WM_MOUSEMOVE, Some(CARD)) => {
            CARD_HOVER.with(|h| h.set(tour::part_at(lp)));
            if !CARD_TRACKING.with(|t| t.replace(true)) {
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
        (WM_MOUSELEAVE, Some(CARD)) => {
            CARD_HOVER.with(|h| h.set(0));
            CARD_DOWN.with(|d| d.set(0));
            CARD_TRACKING.with(|t| t.set(false));
            0
        }
        (WM_LBUTTONDOWN, Some(CARD)) => {
            CARD_DOWN.with(|d| d.set(tour::part_at(lp)));
            SetCapture(hwnd);
            0
        }
        (WM_LBUTTONUP, Some(CARD)) => {
            ReleaseCapture();
            let down = CARD_DOWN.with(|d| d.replace(0));
            let part = tour::part_at(lp);
            if part != 0 && part == down {
                let _ = std::panic::catch_unwind(|| tour::clicked(part));
            }
            0
        }
        (WM_SETCURSOR, Some(k)) if k < 2 => {
            SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
            1
        }
        (WM_MOUSEMOVE, Some(k)) if k < 2 => {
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
        (WM_MOUSELEAVE, Some(k)) if k < 2 => {
            set_flag(&HOVERED, k, false);
            set_flag(&PRESSED, k, false);
            HOVER_SINCE.with(|h| h.set(None));
            0
        }
        (WM_LBUTTONDOWN, Some(k)) if k < 2 => {
            set_flag(&PRESSED, k, true);
            SetCapture(hwnd);
            0
        }
        (WM_LBUTTONUP, Some(k)) if k < 2 => {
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
            let (x, y) = (
                (lp & 0xffff) as i16 as i32,
                ((lp >> 16) & 0xffff) as i16 as i32,
            );
            if was && x >= 0 && y >= 0 && x < r.right && y < r.bottom {
                let _ = std::panic::catch_unwind(|| clicked(k));
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn clicked(k: usize) {
    match k {
        READ_ALL => crate::read_all::request(),
        TOGGLE => crate::uploads::set_paused(!crate::uploads::paused()),
        _ => {}
    }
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

/// Make Cinder's windows, owned by Discord's `owner`.
fn create(owner: HWND) -> [HWND; WINDOW_COUNT] {
    let class = wide(CLASS);
    let make = |k: usize| unsafe {
        let mut ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if k == TIP {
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
    [make(READ_ALL), make(TOGGLE), make(TIP), make(CARD)]
}

fn hide(k: usize) {
    let hwnd = WINDOWS.with(|w| w.get()[k]);
    let was = SHOWN.with(|s| s.borrow_mut()[k].take());
    if was.is_some() && !hwnd.is_null() {
        unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
    if k < 2 {
        set_flag(&HOVERED, k, false);
        set_flag(&PRESSED, k, false);
    }
}

/// Show window `k` as `look` at `at` (screen), drawing it if it changed.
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
    present(hwnd, &canvas, at[0], at[1], 255);
    if before.is_none() {
        unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    }
    SHOWN.with(|s| s.borrow_mut()[k] = Some((look, at)));
}

const UI_FONT: &str = "Segoe UI";
const ICON_FONTS: [&str; 2] = ["Segoe Fluent Icons", "Segoe MDL2 Assets"];
/// Segoe's "Ringer" (a bell), under Read All's check.
const BELL: &str = "\u{EA8F}";
/// Segoe's "Hide" (an eye, crossed out) and "View" (an eye).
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

/// Read All: a bell with a check, in the gray of the top bar's own
/// buttons; on blurple when pointed at, green when done, red if it failed.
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
    // All of it takes clicks.
    c.round_rect([0.0, 0.0, w, h], (4.0 * scale).min(h / 2.0), back.unwrap_or(CLEAR));
    let ink = match (back, l.state) {
        (Some(_), _) => WHITE,
        (None, 1) => MUTED,
        (None, _) => ICON,
    };
    // A bell with a check mark in a badge at its lower right, drawn on its
    // own (the badge's gap is cut out of the bell, not the background).
    let mut icon = Canvas::new(l.w, l.h);
    let m = w.min(h);
    let size = (m * 0.66).round() as i32;
    let shift = (m * 0.06).round() as i32;
    icon.text_in(BELL, icon_font(), size, 400, [-shift, -shift, l.w, l.h], CENTRED, ink);
    let d = m * 0.44;
    let (bx, by) = (w / 2.0 + m * 0.5 - d - m * 0.02, h / 2.0 + m * 0.5 - d - m * 0.02);
    let gap = (1.3 * scale).max(m * 0.06);
    icon.cut_round_rect([bx - gap, by - gap, d + 2.0 * gap, d + 2.0 * gap], d / 2.0 + gap);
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

fn draw_tip(l: &Look) -> Canvas {
    let mut c = Canvas::new(l.w, l.h);
    let s = f32::from_bits(l.scale_bits);
    c.round_rect([0.0, 0.0, l.w as f32, l.h as f32], 5.0 * s, TIP_BG);
    c.text(&l.text, UI_FONT, (13.0 * s).round() as i32, 600, TEXT);
    c
}

/// Everything, once: where Discord's window is, what's on, where each goes.
fn tick() {
    let discord = crate::overlay::main_hwnd();
    let owner = WINDOWS.with(|w| w.get());
    let usable = !discord.is_null()
        && unsafe {
            IsWindow(discord) != 0 && IsWindowVisible(discord) != 0 && IsIconic(discord) == 0
        };
    let read_all_on = crate::read_all::showing();
    let toggle_on = crate::uploads::active();
    let tour = tour::wanted();
    anchors::set_active(read_all_on || toggle_on);
    if !usable {
        UP_SINCE.with(|u| u.set(None));
    } else if UP_SINCE.with(|u| u.get()).is_none() {
        UP_SINCE.with(|u| u.set(Some(Instant::now())));
    }
    if !usable || !(read_all_on || toggle_on || tour) {
        (0..WINDOW_COUNT).for_each(hide);
        if !usable {
            tour::reset();
        }
        return;
    }
    // (Re)make the windows for this Discord window.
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

    // The tour, once Discord has been up a moment.
    let up_for = UP_SINCE.with(|u| u.get()).map_or(Duration::ZERO, |t| t.elapsed());
    tour::frame(discord, origin, client, up_for);

    // Read All.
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
                text: String::new(),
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

    // The file-name toggle.
    match places.toggle.filter(|r| toggle_on && fits(r)) {
        Some(r) => {
            let look = Look {
                w: r[2],
                h: r[3],
                scale_bits,
                hover: flag(&HOVERED, TOGGLE),
                pressed: flag(&PRESSED, TOGGLE),
                state: (!crate::uploads::paused()) as u8,
                text: String::new(),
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

    // A tip for the one under the pointer.
    let hovered = (0..2).find(|&k| flag(&HOVERED, k) && SHOWN.with(|s| s.borrow()[k].is_some()));
    let since = HOVER_SINCE.with(|h| h.get());
    match (hovered, since) {
        (Some(k), Some(t)) if t.elapsed() >= TIP_AFTER => {
            let text = match k {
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
            let at = if k == READ_ALL {
                // Under it (it's at the top of the window), kept inside it.
                [
                    (at[0] + look_k.w / 2 - w / 2).max(origin.x + gap),
                    at[1] + look_k.h + gap,
                ]
            } else {
                [at[0] + look_k.w / 2 - w / 2, at[1] - h - gap]
            };
            let look = Look {
                w,
                h,
                scale_bits,
                hover: false,
                pressed: false,
                state: 0,
                text: text.into(),
            };
            show(TIP, look, at, draw_tip);
        }
        _ => hide(TIP),
    }

    // The pointer left without the window seeing it (it moved or hid).
    if hovered.is_some() {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        for k in 0..2 {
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
            std::thread::sleep(Duration::from_secs(1));
        }
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, TICK.as_millis() as u32, QS_ALLINPUT)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Writes Read All's looks, in a drawing of the top of the rail (the
    /// logo, the 11 px gap, a server), to the BMP named by
    /// `CINDER_CHIP_PREVIEW` (a look at it, not a check).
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
                    // The logo under the top bar, and back / forward.
                    let s40 = px(40.0) as f32;
                    col.round_rect([px(20.0) as f32, px(32.0) as f32, s40, s40], px(14.0) as f32, BLURPLE);
                    let bw = px(24.0);
                    for (x0, dir) in [(px(12.0), -1.0_f32), (px(44.0), 1.0)] {
                        let (cx, cy, a) = (x0 as f32 + bw as f32 / 2.0, px(4.0) as f32 + bw as f32 / 2.0, 4.0 * scale);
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
                        pressed: false,
                        state,
                        text: String::new(),
                    });
                    let (x0, y0) = (px(76.0), px(4.0));
                    for y in 0..h {
                        for x in 0..w {
                            let p = chip.px[(y * w + x) as usize];
                            let a = p[3] as f32 / 255.0;
                            let (tx, ty) = (x0 + x, y0 + y);
                            if tx < 0 || tx >= col.w || ty >= col.h { continue; }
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
        // Side by side with a gap, 3x, as a 24-bit BMP (bottom row first).
        let k = 3usize;
        let cw: Vec<usize> = columns.iter().map(|c| c.w as usize + 8).collect();
        let (w, h) = (cw.iter().sum::<usize>() * k, columns.iter().map(|c| c.h).max().unwrap() as usize * k);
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

