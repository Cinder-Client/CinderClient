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

// ----------------------------------------------------------------- tour ---

/// The welcome tour is to be shown, and at which step.
static TOUR: AtomicBool = AtomicBool::new(false);
static TOUR_STEP: AtomicUsize = AtomicUsize::new(0);

/// The tour's steps: title and text.
const STEPS: [(&str, &str); 6] = [
    (
        "Welcome to Cinder",
        "Cinder adds plugins and themes to Discord. This short tour shows you where \
         everything is.",
    ),
    (
        "Cinder's settings",
        "Open Discord's settings (the gear by your name, at the bottom left). The Cinder \
         section in the sidebar has Plugins and Themes. Ctrl+Shift+Comma opens the same \
         pages in a window of their own.",
    ),
    (
        "Plugins",
        "Switch plugins on in Cinder \u{2192} Plugins: Message Logger, Show Hidden Channels, \
         Invisible Typing, Anonymise File Names and Read All Notifications. Each one starts \
         within a few seconds. To add more, put a plugin's folder in \
         %LocalAppData%\\Cinder\\plugins.",
    ),
    (
        "Themes",
        "Cinder \u{2192} Themes recolours Discord as soon as you pick one. Nine themes are \
         built in, and you can make your own.",
    ),
    (
        "Two new buttons",
        "Read All Notifications adds a double-check button at the top left, next to back \
         and forward: one click marks every server as read. Anonymise File Names adds an \
         eye next to the emoji button, to switch random names for the files you upload \
         on or off.",
    ),
    (
        "You're all set",
        "Enjoy Cinder! You can take this tour again from Cinder's About page \
         (Ctrl+Shift+Comma).",
    ),
];

/// At start-up: the first time Cinder runs, show the tour.
pub(crate) fn arm_tour() -> Result<(), String> {
    if crate::settings::Settings::load().tutorial_seen {
        return Ok(());
    }
    log::info!("tour: first start, the welcome tour will show");
    show_tour()
}

/// Show the tour from its first step (again).
pub(crate) fn show_tour() -> Result<(), String> {
    TOUR_STEP.store(0, Ordering::SeqCst);
    TOUR.store(true, Ordering::SeqCst);
    start_thread()
}

/// The tour was finished or skipped: it doesn't show again.
fn end_tour(how: &str) {
    TOUR.store(false, Ordering::SeqCst);
    log::info!("tour: {how} at step {}", TOUR_STEP.load(Ordering::SeqCst) + 1);
    let mut s = crate::settings::Settings::load();
    s.tutorial_seen = true;
    if let Err(e) = s.save() {
        log::warn!("tour: couldn't save that it was seen: {e}");
    }
}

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
/// The tour's card, its edge, its second button, and its step label.
const CARD_BG: Rgba = hex(0x2b2d31);
const CARD_EDGE: Rgba = Rgba(255, 255, 255, 22);
const SECONDARY: Rgba = hex(0x4e5058);
const SECONDARY_HOVER: Rgba = hex(0x6d6f78);
const LABEL: Rgba = hex(0x949cf7);
const HOVER: Rgba = Rgba(255, 255, 255, 20);
/// Invisible, but still the window's (clicks on fully clear pixels go through).
const CLEAR: Rgba = Rgba(0, 0, 0, 1);

// --------------------------------------------------------------- canvas ---

/// Premultiplied BGRA pixels, top row first.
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
        let radius = radius.min(r[2] / 2.0).min(r[3] / 2.0);
        let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        let (hw, hh) = (r[2] / 2.0 - radius, r[3] / 2.0 - radius);
        for y in 0..self.h {
            for x in 0..self.w {
                let (px, py) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let (qx, qy) = (px.abs() - hw, py.abs() - hh);
                let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
                let d = outside + qx.max(qy).min(0.0) - radius;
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
        let r = width / 2.0;
        for y in 0..self.h {
            for x in 0..self.w {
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
                    self.blend((y * self.w + x) as usize, c, cover);
                }
            }
        }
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

/// Put `canvas` on screen as window `hwnd` at `x`, `y`.
fn present(hwnd: HWND, canvas: &Canvas, x: i32, y: i32) {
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
        SourceConstantAlpha: 255,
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
    /// The tour card's layout as last drawn, the part under the pointer and
    /// the part pressed (see [`Part`]).
    static CARD_LAYOUT: Cell<Option<CardLayout>> = const { Cell::new(None) };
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
            CARD_HOVER.with(|h| h.set(card_part_at(lp)));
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
            CARD_DOWN.with(|d| d.set(card_part_at(lp)));
            SetCapture(hwnd);
            0
        }
        (WM_LBUTTONUP, Some(CARD)) => {
            ReleaseCapture();
            let down = CARD_DOWN.with(|d| d.replace(0));
            let part = card_part_at(lp);
            if part != 0 && part == down {
                let _ = std::panic::catch_unwind(|| card_clicked(part));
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
    present(hwnd, &canvas, at[0], at[1]);
    if before.is_none() {
        unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    }
    SHOWN.with(|s| s.borrow_mut()[k] = Some((look, at)));
}

const UI_FONT: &str = "Segoe UI";
const ICON_FONTS: [&str; 2] = ["Segoe Fluent Icons", "Segoe MDL2 Assets"];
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

/// Read All: a double check mark, in the gray of the top bar's own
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
    // Two check marks, the second over the first (on a 24-unit grid).
    let m = w.min(h) * 0.86;
    let u = m / 24.0;
    let (ox, oy) = ((w - m) / 2.0, (h - m) / 2.0 + 0.5 * u);
    let seg = |a: [f32; 4]| [ox + a[0] * u, oy + a[1] * u, ox + a[2] * u, oy + a[3] * u];
    let segs = [
        // The back one: its long arm starts past the front one's short arm.
        seg([2.0, 12.5, 6.5, 17.0]),
        seg([10.9, 12.6, 16.0, 7.5]),
        // The front one.
        seg([8.0, 12.5, 12.5, 17.0]),
        seg([12.5, 17.0, 22.0, 7.5]),
    ];
    c.strokes(&segs, (2.6 * u).max(1.5), ink);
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

// ---------------------------------------------------------- tour card ---

/// The card's parts that take clicks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum Part {
    Skip = 1,
    Back = 2,
    Next = 3,
}

/// Where everything on the tour's card is (pixels, in its window).
#[derive(Clone, Copy, PartialEq, Debug)]
struct CardLayout {
    w: i32,
    h: i32,
    card: [i32; 4],
    label: [i32; 4],
    title: [i32; 4],
    body: [i32; 4],
    /// Not on the last step (Finish does the same).
    skip: Option<[i32; 4]>,
    back: Option<[i32; 4]>,
    next: [i32; 4],
}

const CARD_WIDTH: f32 = 420.0;
const LABEL_SIZE: f32 = 11.0;
const TITLE_SIZE: f32 = 20.0;
const BODY_SIZE: f32 = 14.0;
const BUTTON_SIZE: f32 = 14.0;

fn next_label(step: usize) -> &'static str {
    if step + 1 >= STEPS.len() {
        "Finish"
    } else {
        "Next"
    }
}

fn card_layout(step: usize, s: f32) -> CardLayout {
    let px = |v: f32| (v * s).round() as i32;
    let (title, body) = STEPS[step.min(STEPS.len() - 1)];
    // Room around the card for its shadow.
    let m = px(18.0);
    let pad = px(24.0);
    let card_w = px(CARD_WIDTH);
    let inner = card_w - 2 * pad;
    let label = [m + pad, m + pad, inner, px(16.0)];
    let title_h = text_height(title, UI_FONT, px(TITLE_SIZE), 700, inner);
    let title = [m + pad, label[1] + label[3] + px(6.0), inner, title_h];
    let body_h = text_height(body, UI_FONT, px(BODY_SIZE), 400, inner);
    let body = [m + pad, title[1] + title_h + px(8.0), inner, body_h];
    let bh = px(34.0);
    let by = body[1] + body_h + px(24.0);
    let bw = |t: &str| (text_width(t, UI_FONT, px(BUTTON_SIZE), 600) + px(32.0)).max(px(88.0));
    let next_w = bw(next_label(step));
    let next = [m + card_w - pad - next_w, by, next_w, bh];
    let back = (step > 0).then(|| {
        let w = bw("Back");
        [next[0] - px(8.0) - w, by, w, bh]
    });
    let skip_w = text_width("Skip tour", UI_FONT, px(BUTTON_SIZE), 600) + px(16.0);
    let skip = (step + 1 < STEPS.len()).then(|| [m + pad - px(8.0), by, skip_w, bh]);
    let card_h = by - m + bh + pad;
    CardLayout {
        w: card_w + 2 * m,
        h: card_h + 2 * m,
        card: [m, m, card_w, card_h],
        label,
        title,
        body,
        skip,
        back,
        next,
    }
}

fn contains(r: &[i32; 4], x: i32, y: i32) -> bool {
    x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3]
}

/// Which part of the card a mouse message's `lp` is over (0 = none).
fn card_part_at(lp: LPARAM) -> u8 {
    let (x, y) = (
        (lp & 0xffff) as i16 as i32,
        ((lp >> 16) & 0xffff) as i16 as i32,
    );
    let Some(l) = CARD_LAYOUT.with(|c| c.get()) else {
        return 0;
    };
    if contains(&l.next, x, y) {
        Part::Next as u8
    } else if l.back.is_some_and(|b| contains(&b, x, y)) {
        Part::Back as u8
    } else if l.skip.is_some_and(|r| contains(&r, x, y)) {
        Part::Skip as u8
    } else {
        0
    }
}

fn card_clicked(part: u8) {
    let step = TOUR_STEP.load(Ordering::SeqCst);
    match part {
        p if p == Part::Next as u8 => {
            if step + 1 >= STEPS.len() {
                end_tour("finished");
            } else {
                TOUR_STEP.store(step + 1, Ordering::SeqCst);
            }
        }
        p if p == Part::Back as u8 => TOUR_STEP.store(step.saturating_sub(1), Ordering::SeqCst),
        p if p == Part::Skip as u8 => end_tour("skipped"),
        _ => {}
    }
}

fn to_f(r: [i32; 4]) -> [f32; 4] {
    [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32]
}

/// The tour's card: `l.state` is the step, and in its high bits the part
/// under the pointer.
fn draw_card(l: &Look) -> Canvas {
    let s = f32::from_bits(l.scale_bits);
    let step = (l.state & 0x0f) as usize;
    let hover = l.state >> 4;
    let layout = card_layout(step, s);
    let mut c = Canvas::new(l.w, l.h);
    let px = |v: f32| (v * s).round() as i32;
    let card = to_f(layout.card);
    let radius = 8.0 * s;
    // A soft shadow: rings of faint black, a little below the card.
    let m = layout.card[0] as f32;
    let rings = (m as i32).max(1);
    for i in (1..=rings).rev() {
        let g = i as f32;
        c.round_rect(
            [card[0] - g, card[1] - g + 3.0 * s, card[2] + 2.0 * g, card[3] + 2.0 * g],
            radius + g,
            Rgba(0, 0, 0, 7),
        );
    }
    c.round_rect(card, radius, CARD_EDGE);
    c.round_rect(
        [card[0] + 1.0, card[1] + 1.0, card[2] - 2.0, card[3] - 2.0],
        radius - 1.0,
        CARD_BG,
    );
    let (title, body) = STEPS[step.min(STEPS.len() - 1)];
    let label = format!("CINDER TOUR  \u{b7}  {} OF {}", step + 1, STEPS.len());
    c.text_in(&label, UI_FONT, px(LABEL_SIZE), 700, layout.label, LEFT_LINE, LABEL);
    c.text_in(title, UI_FONT, px(TITLE_SIZE), 700, layout.title, WRAPPED, WHITE);
    c.text_in(body, UI_FONT, px(BODY_SIZE), 400, layout.body, WRAPPED, TEXT);
    let bs = px(BUTTON_SIZE);
    let r = 4.0 * s;
    // Skip: quiet text, brighter when pointed at.
    if let Some(r) = layout.skip {
        let skip_c = if hover == Part::Skip as u8 { TEXT } else { MUTED };
        c.text_in("Skip tour", UI_FONT, bs, 600, r, CENTRED, skip_c);
    }
    if let Some(b) = layout.back {
        let bg = if hover == Part::Back as u8 { SECONDARY_HOVER } else { SECONDARY };
        c.round_rect(to_f(b), r, bg);
        c.text_in("Back", UI_FONT, bs, 600, b, CENTRED, WHITE);
    }
    let bg = if hover == Part::Next as u8 { BLURPLE_DARK } else { BLURPLE };
    c.round_rect(to_f(layout.next), r, bg);
    c.text_in(next_label(step), UI_FONT, bs, 600, layout.next, CENTRED, WHITE);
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
    let tour = TOUR.load(Ordering::SeqCst);
    anchors::set_active(read_all_on || toggle_on);
    if !usable {
        UP_SINCE.with(|u| u.set(None));
    } else if UP_SINCE.with(|u| u.get()).is_none() {
        UP_SINCE.with(|u| u.set(Some(Instant::now())));
    }
    if !usable || !(read_all_on || toggle_on || tour) {
        (0..WINDOW_COUNT).for_each(hide);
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
    if tour && up_for >= TOUR_AFTER {
        let scale = unsafe { GetDpiForWindow(discord) } as f32 / 96.0;
        let step = TOUR_STEP.load(Ordering::SeqCst).min(STEPS.len() - 1);
        let l = card_layout(step, scale.max(1.0));
        if l.w <= client.right && l.h <= client.bottom {
            CARD_LAYOUT.with(|c| c.set(Some(l)));
            let look = Look {
                w: l.w,
                h: l.h,
                scale_bits: scale.max(1.0).to_bits(),
                hover: false,
                pressed: CARD_DOWN.with(|d| d.get()) != 0,
                state: step as u8 | CARD_HOVER.with(|h| h.get()) << 4,
                text: String::new(),
            };
            let at = [
                origin.x + (client.right - l.w) / 2,
                origin.y + (client.bottom - l.h) * 2 / 5,
            ];
            show(CARD, look, at, draw_card);
        } else {
            hide(CARD);
        }
    } else {
        hide(CARD);
    }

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
                    let mut col = Canvas::new(px(80.0), px(80.0));
                    col.round_rect([0.0, 0.0, col.w as f32, col.h as f32], 0.0, rail);
                    // The logo under the top bar, and back / forward.
                    let s40 = px(40.0) as f32;
                    col.round_rect([px(20.0) as f32, px(32.0) as f32, s40, s40], px(14.0) as f32, BLURPLE);
                    let bw = px(20.0);
                    for (x0, dir) in [(px(36.0), -1.0_f32), (px(58.0), 1.0)] {
                        let (cx, cy, a) = (x0 as f32 + bw as f32 / 2.0, px(6.0) as f32 + bw as f32 / 2.0, 4.0 * scale);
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
                    let (x0, y0) = (px(14.0), px(6.0));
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

    #[test]
    fn the_tour_card_lays_out_inside_itself() {
        for step in 0..STEPS.len() {
            for scale in [1.0, 1.5] {
                let l = card_layout(step, scale);
                let inside = |r: &[i32; 4]| {
                    r[0] >= l.card[0]
                        && r[1] >= l.card[1]
                        && r[0] + r[2] <= l.card[0] + l.card[2]
                        && r[1] + r[3] <= l.card[1] + l.card[3]
                };
                assert!(l.card[0] + l.card[2] <= l.w && l.card[1] + l.card[3] <= l.h);
                for r in [l.label, l.title, l.body, l.next] {
                    assert!(inside(&r), "step {step}: {r:?} outside {:?}", l.card);
                }
                assert!(l.body[3] > 0 && l.title[3] > 0);
                assert_eq!(l.back.is_some(), step > 0);
                assert_eq!(l.skip.is_some(), step + 1 < STEPS.len());
                if let Some(b) = l.back {
                    assert!(inside(&b) && b[0] + b[2] <= l.next[0]);
                }
                if let (Some(k), Some(b)) = (l.skip, l.back) {
                    assert!(inside(&k) && k[0] + k[2] <= b[0]);
                }
            }
        }
    }

    /// Writes the tour's card (its second and last steps, one pointed at)
    /// over a dark background to the BMP named by `CINDER_CARD_PREVIEW`.
    #[test]
    #[ignore = "writes a picture; set CINDER_CARD_PREVIEW"]
    fn card_preview() {
        let Some(out) = std::env::var_os("CINDER_CARD_PREVIEW") else {
            return;
        };
        let cards: Vec<Canvas> = [(1usize, 0u8), (5, Part::Next as u8)]
            .iter()
            .map(|&(step, hover)| {
                let l = card_layout(step, 1.0);
                draw_card(&Look {
                    w: l.w,
                    h: l.h,
                    scale_bits: 1.0f32.to_bits(),
                    hover: false,
                    pressed: false,
                    state: step as u8 | hover << 4,
                    text: String::new(),
                })
            })
            .collect();
        let (w, h) = (
            cards.iter().map(|c| c.w as usize).sum::<usize>(),
            cards.iter().map(|c| c.h as usize).max().unwrap(),
        );
        let bg = [0x31u8, 0x33, 0x38];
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
            for c in &cards {
                for x in 0..c.w as usize {
                    let p = if (y as i32) < c.h { c.px[y * c.w as usize + x] } else { [0; 4] };
                    let a = p[3] as f32 / 255.0;
                    // Premultiplied BGRA over the background (RGB).
                    line.extend([
                        (p[0] as f32 + bg[2] as f32 * (1.0 - a)) as u8,
                        (p[1] as f32 + bg[1] as f32 * (1.0 - a)) as u8,
                        (p[2] as f32 + bg[0] as f32 * (1.0 - a)) as u8,
                    ]);
                }
            }
            line.resize(stride, 0);
            bmp.extend(line);
        }
        std::fs::write(out, bmp).unwrap();
    }
}
