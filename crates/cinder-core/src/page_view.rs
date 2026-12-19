//! cinder's pages inside discord's settings: the thread drawing them + the mouse input
//! - discord's render thread says where the page area is and which row is selected (set_view)
//! - the "cinder-page" thread runs the settings app's pages with egui and draws them into
//!   a composition swap chain on cinder's own d3d device. it starts drawing once settings
//!   open so the page is ready before the row gets clicked
//! - overlay puts the swap chain over the page area as part of discord's own frame
//! - discord's window is subclassed: mouse over the panel goes to egui, everything
//!   else goes to discord like before. keys go to egui only while one of my text boxes
//!   has the keyboard

use crate::breaker;
use crate::com::Com;
use crate::egui_d3d::{Gpu, Painter, SwapTarget};
use crate::sidebar_click;
use crate::ui::{self, Page, SettingsApp};
use eframe::egui;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU16, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F24, VK_HOME,
    VK_INSERT, VK_LEFT, VK_LSHIFT, VK_LWIN, VK_MEDIA_PLAY_PAUSE, VK_MENU, VK_NEXT, VK_NUMLOCK,
    VK_PRIOR, VK_PROCESSKEY, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SCROLL, VK_SHIFT, VK_SPACE, VK_TAB,
    VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// from WinUser.h, not in the windows-sys modules used here
const WM_MOUSELEAVE: u32 = 0x02a3;
const MK_LBUTTON: usize = 0x01;
const MK_RBUTTON: usize = 0x02;
const MK_MBUTTON: usize = 0x10;
const MK_XBUTTON1: usize = 0x20;
const MK_XBUTTON2: usize = 0x40;

/// idle wakeup (to subclass a new window)
const IDLE: Duration = Duration::from_millis(250);
/// failed draws in a row before giving up for the session
const MAX_FAILURES: u32 = 5;

/// page area in client pixels + selected cinder row (or NO_ROW)
#[derive(Clone, Copy)]
pub(crate) struct View {
    pub area: RECT,
    pub scale: f32,
    pub row: u8,
}

impl PartialEq for View {
    fn eq(&self, o: &View) -> bool {
        let r = |r: &RECT| (r.left, r.top, r.right, r.bottom);
        r(&self.area) == r(&o.area) && self.scale == o.scale && self.row == o.row
    }
}

impl View {
    fn size(&self) -> (u32, u32) {
        (
            (self.area.right - self.area.left).max(1) as u32,
            (self.area.bottom - self.area.top).max(1) as u32,
        )
    }

    fn page(&self) -> Option<Page> {
        sidebar_click::target(self.row)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Input {
    Move(i32, i32),
    Button {
        x: i32,
        y: i32,
        button: egui::PointerButton,
        pressed: bool,
        modifiers: egui::Modifiers,
    },
    Wheel {
        dx: f32,
        dy: f32,
        modifiers: egui::Modifiers,
    },
    Leave,
}

enum Msg {
    View,
    Input(Input),
    /// keys, text, clipboard
    Event(egui::Event),
    /// the text box lets go of the keyboard
    Blur,
    Repaint,
}

static VIEW: Mutex<Option<View>> = Mutex::new(None);
static TX: OnceLock<Sender<Msg>> = OnceLock::new();
static CHAIN: Mutex<Option<Com>> = Mutex::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);

fn send(m: Msg) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(m);
    }
}

pub(crate) fn start() {
    let (tx, rx) = std::sync::mpsc::channel();
    if TX.set(tx).is_err() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    let spawned = std::thread::Builder::new()
        .name("cinder-page".into())
        .spawn(move || {
            let _ = breaker::guard("page.thread", || run(rx));
            RUNNING.store(false, Ordering::SeqCst);
            *CHAIN.lock().unwrap_or_else(|e| e.into_inner()) = None;
            log::warn!("page: stopped drawing Cinder's pages; the panel stays empty");
        });
    if let Err(e) = spawned {
        RUNNING.store(false, Ordering::SeqCst);
        log::warn!("page: couldn't start the page thread: {e}");
    }
}

/// discord's render thread, every frame (cheap when nothing changed)
pub(crate) fn set_view(v: Option<View>) {
    if !RUNNING.load(Ordering::Relaxed) {
        return;
    }
    let changed = match VIEW.lock() {
        Ok(mut cur) if *cur != v => {
            *cur = v;
            true
        }
        _ => false,
    };
    if changed {
        send(Msg::View);
    }
}

fn view() -> Option<View> {
    VIEW.lock().ok().and_then(|v| *v)
}

/// cinder's swap chain at the page area while a cinder row is selected and a page got drawn
pub(crate) fn layer() -> Option<(RECT, Com)> {
    if !RUNNING.load(Ordering::Relaxed) {
        return None;
    }
    let v = view()?;
    v.page()?;
    let chain = CHAIN
        .lock()
        .ok()?
        .as_ref()
        .map(|c| unsafe { Com::add(c.0) })?;
    Some((v.area, chain))
}

// thread

struct Gfx {
    painter: Painter,
    target: SwapTarget,
}

fn run(rx: Receiver<Msg>) {
    let ctx = egui::Context::default();
    ui::apply_style(&ctx);
    ctx.set_request_repaint_callback(|info| {
        if info.delay.is_zero() {
            send(Msg::Repaint);
        }
    });
    let start = Instant::now();
    let mut app = SettingsApp::new();
    let mut gfx: Option<Gfx> = None;
    let mut events: Vec<egui::Event> = Vec::new();
    let mut due: Option<Instant> = None;
    let mut drawn: Option<View> = None;
    let mut failures = 0;
    loop {
        let wait = due.map_or(IDLE, |t| {
            t.saturating_duration_since(Instant::now()).min(IDLE)
        });
        let mut msgs = Vec::new();
        match rx.recv_timeout(wait) {
            Ok(m) => msgs.push(m),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        msgs.extend(rx.try_iter());
        let _ = breaker::guard("page.subclass", subclass_main_window);

        let v = view();
        let mut repaint = due.is_some_and(|t| t <= Instant::now());
        for m in msgs {
            match m {
                Msg::View => {}
                Msg::Repaint => repaint = true,
                Msg::Input(i) => {
                    if let Some(v) = v {
                        events.push(to_egui(i, v.scale));
                        repaint = true;
                    }
                }
                Msg::Event(e) => {
                    if v.is_some() {
                        events.push(e);
                        repaint = true;
                    }
                }
                Msg::Blur => {
                    ctx.memory_mut(|m| m.stop_text_input());
                    TYPING.store(false, Ordering::Relaxed);
                    repaint = true;
                }
            }
        }
        let Some(v) = v else {
            due = None;
            events.clear();
            continue;
        };
        if drawn != Some(v) {
            repaint = true;
        }
        if !repaint {
            continue;
        }
        match draw(
            &ctx,
            &mut app,
            &mut gfx,
            v,
            std::mem::take(&mut events),
            start,
        ) {
            Ok(delay) => {
                failures = 0;
                drawn = Some(v);
                // no repaint request here, a repaint without layout looks like settings closing.
                // while no cinder page shows the one drawn ahead is enough
                due = delay
                    .filter(|_| v.page().is_some())
                    .map(|d| Instant::now() + d);
            }
            Err(e) => {
                failures += 1;
                log::warn!("page: drawing Cinder's page failed: {e}");
                gfx = None;
                drawn = None;
                if failures >= MAX_FAILURES {
                    return;
                }
                due = Some(Instant::now() + Duration::from_secs(1));
            }
        }
    }
}

fn draw(
    ctx: &egui::Context,
    app: &mut SettingsApp,
    gfx: &mut Option<Gfx>,
    v: View,
    events: Vec<egui::Event>,
    start: Instant,
) -> Result<Option<Duration>, String> {
    let (w, h) = v.size();
    if gfx.is_none() {
        let t0 = Instant::now();
        let gpu = Gpu::new()?;
        let target = SwapTarget::new(&gpu, w, h)?;
        let painter = Painter::new(gpu)?;
        *gfx = Some(Gfx { painter, target });
        log::info!(
            "page: ready to draw Cinder's pages ({} ms)",
            t0.elapsed().as_millis()
        );
    }
    let Some(g) = gfx.as_mut() else {
        return Err("no renderer".into());
    };
    g.target.ensure(w, h)?;
    let ppp = v.scale;
    let page = v.page().unwrap_or(Page::Plugins);
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(w as f32 / ppp, h as f32 / ppp),
        )),
        time: Some(start.elapsed().as_secs_f64()),
        focused: true,
        events,
        ..Default::default()
    };
    input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(ppp);
    let out = ctx.run(input, |ctx| app.embedded(ctx, page));
    // egui only asks for ime while a text box is being edited
    TYPING.store(out.platform_output.ime.is_some(), Ordering::Relaxed);
    for c in &out.platform_output.commands {
        if let egui::OutputCommand::CopyText(t) = c {
            crate::clipboard::set(t);
        }
    }
    g.painter.set_textures(&out.textures_delta)?;
    let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
    let rtv = g.target.back_buffer(&g.painter.gpu)?;
    // gamma space like everything egui draws
    let clear = {
        let c = ui::content();
        [c.r(), c.g(), c.b(), 255]
    }
    .map(|c| c as f32 / 255.0);
    g.painter
        .paint(rtv.0, (w, h), out.pixels_per_point, clear, &prims)?;
    drop(rtv);
    g.target.present()?;
    g.painter.free_textures(&out.textures_delta);
    if let Ok(mut c) = CHAIN.lock() {
        if c.as_ref().is_none_or(|c| c.0 != g.target.chain.0) {
            *c = Some(unsafe { Com::add(g.target.chain.0) });
        }
    }
    CURSOR.store(
        cursor_code(out.platform_output.cursor_icon),
        Ordering::Relaxed,
    );
    let delay = out
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map(|o| o.repaint_delay);
    Ok(delay.filter(|d| *d < Duration::from_secs(3600)))
}

fn to_egui(i: Input, scale: f32) -> egui::Event {
    let pos = |x: i32, y: i32| egui::pos2(x as f32 / scale, y as f32 / scale);
    match i {
        Input::Move(x, y) => egui::Event::PointerMoved(pos(x, y)),
        Input::Button {
            x,
            y,
            button,
            pressed,
            modifiers,
        } => egui::Event::PointerButton {
            pos: pos(x, y),
            button,
            pressed,
            modifiers,
        },
        Input::Wheel { dx, dy, modifiers } => egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(dx, dy),
            modifiers,
        },
        Input::Leave => egui::Event::PointerGone,
    }
}

// input

static PANEL_ON: AtomicBool = AtomicBool::new(false);
static PANEL: [AtomicI32; 4] = [
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];
/// last key press or click outside cinder's page in discord's window (GetTickCount64, 0 = never)
static LAST_DISMISSAL: AtomicU64 = AtomicU64::new(0);
/// how long after that a redraw can mean settings closed
const DISMISSAL_WINDOW_MS: u64 = 1500;

/// key presses, discord has shortcuts that close settings (clicks get handled in route)
fn note_dismissal(msg: u32) {
    if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN) {
        LAST_DISMISSAL.store(unsafe { GetTickCount64() }.max(1), Ordering::Relaxed);
    }
}

static KEY_HOOKS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// discord pulls key messages straight off the queue, they never hit the wndproc.
/// a message hook on its ui thread (this process only) sees each one first
fn hook_keyboard(hwnd: HWND) {
    let tid = unsafe { GetWindowThreadProcessId(hwnd, std::ptr::null_mut()) };
    if tid == 0 {
        return;
    }
    let mut list = KEY_HOOKS.lock().unwrap_or_else(|e| e.into_inner());
    if list.contains(&tid) {
        return;
    }
    list.push(tid); // once per thread, even if it fails
    let hook =
        unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(message_hook), std::ptr::null_mut(), tid) };
    if hook.is_null() {
        log::warn!(
            "page: can't watch Discord's keys (error {}); Esc won't hide Cinder's page",
            unsafe { windows_sys::Win32::Foundation::GetLastError() }
        );
    } else {
        log::info!("page: watching Discord's keys (Esc, typing into Cinder's boxes)");
    }
}

unsafe extern "system" fn message_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // HC_ACTION + PM_REMOVE: discord is taking it off the queue
    if code == HC_ACTION as i32 && wp == PM_REMOVE as usize && lp != 0 {
        let m = &mut *(lp as *mut MSG);
        if matches!(
            m.message,
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_CHAR | WM_DEADCHAR
        ) {
            let msg = *m;
            let mine = std::panic::catch_unwind(|| on_key(&msg)).unwrap_or(false);
            // the hook may change the message, discord then gets nothing
            if mine {
                m.message = WM_NULL;
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wp, lp)
}

/// a text box on cinder's page has the keyboard (from the last frame)
static TYPING: AtomicBool = AtomicBool::new(false);
/// first half of a utf-16 pair from WM_CHAR
static HIGH_SURROGATE: AtomicU16 = AtomicU16::new(0);

fn typing() -> bool {
    TYPING.load(Ordering::Relaxed) && panel().is_some()
}

/// the keyboard goes back to discord right away, egui catches up on its thread
fn blur() {
    if TYPING.swap(false, Ordering::Relaxed) {
        send(Msg::Blur);
    }
}

/// true = cinder's, discord doesn't see it
fn on_key(m: &MSG) -> bool {
    let down = matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN);
    if !typing() {
        // lp bit 31 clear = pressed
        if down && (m.lParam as usize >> 31) & 1 == 0 {
            note_dismissal(WM_KEYDOWN);
            if m.wParam == VK_ESCAPE as usize && panel().is_some() {
                settings_closing_by("Esc");
            }
        }
        return false;
    }
    match m.message {
        WM_KEYDOWN => type_key(m),
        // ups always reach discord too, nothing stays held down there
        WM_KEYUP => {
            if let Some(key) = key_of(m.wParam as u16) {
                send(Msg::Event(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: modifiers(),
                }));
            }
            false
        }
        WM_CHAR => {
            let mut high = HIGH_SURROGATE.load(Ordering::Relaxed);
            if let Some(t) = utf16_text(&mut high, m.wParam as u16) {
                send(Msg::Event(egui::Event::Text(t)));
            }
            HIGH_SURROGATE.store(high, Ordering::Relaxed);
            true
        }
        WM_DEADCHAR => true,
        // alt shortcuts (alt+f4...) stay discord's
        _ => {
            note_dismissal(m.message);
            false
        }
    }
}

/// keys that never get typed: modifiers, f keys, media keys, the ime's
fn passes_through(vk: u16) -> bool {
    matches!(
        vk,
        VK_SHIFT
            | VK_CONTROL
            | VK_MENU
            | VK_LWIN
            | VK_RWIN
            | VK_CAPITAL
            | VK_NUMLOCK
            | VK_SCROLL
            | VK_PROCESSKEY
    ) || (VK_F1..=VK_F24).contains(&vk)
        || (VK_LSHIFT..=VK_MEDIA_PLAY_PAUSE).contains(&vk)
}

fn type_key(m: &MSG) -> bool {
    let vk = m.wParam as u16;
    if passes_through(vk) {
        return false;
    }
    let mods = modifiers();
    // ctrl+alt is altgr, that types characters
    let shortcut = mods.ctrl && !mods.alt;
    let event = match (shortcut, vk) {
        (true, 0x56) => crate::clipboard::get().map(egui::Event::Paste),
        (true, 0x43) => Some(egui::Event::Copy),
        (true, 0x58) => Some(egui::Event::Cut),
        _ => key_of(vk).map(|key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: mods,
        }),
    };
    if let Some(e) = event {
        send(Msg::Event(e));
    }
    // posts the WM_CHAR, with the keyboard layout, dead keys and altgr done by windows
    unsafe { TranslateMessage(m) };
    true
}

fn key_of(vk: u16) -> Option<egui::Key> {
    use egui::Key::*;
    Some(match vk {
        VK_BACK => Backspace,
        VK_TAB => Tab,
        VK_RETURN => Enter,
        VK_ESCAPE => Escape,
        VK_SPACE => Space,
        VK_PRIOR => PageUp,
        VK_NEXT => PageDown,
        VK_END => End,
        VK_HOME => Home,
        VK_LEFT => ArrowLeft,
        VK_UP => ArrowUp,
        VK_RIGHT => ArrowRight,
        VK_DOWN => ArrowDown,
        VK_INSERT => Insert,
        VK_DELETE => Delete,
        // for ctrl+a, ctrl+z...
        0x30..=0x39 | 0x41..=0x5a => {
            return egui::Key::from_name(&char::from(vk as u8).to_string())
        }
        _ => return None,
    })
}

/// one WM_CHAR unit to text, holding the first half of a pair. control chars are dropped
fn utf16_text(high: &mut u16, u: u16) -> Option<String> {
    let first = std::mem::take(high);
    let text = match u {
        0xD800..=0xDBFF => {
            *high = u;
            return None;
        }
        0xDC00..=0xDFFF => String::from_utf16(&[first, u]).ok()?,
        _ => char::from_u32(u as u32)?.to_string(),
    };
    (!text.chars().any(char::is_control)).then_some(text)
}

/// without the subclass there's no way to tell, so yes
pub(crate) fn dismissed_recently() -> bool {
    let subclassed = ORIGINALS.lock().map(|l| !l.is_empty()).unwrap_or(false);
    if !subclassed {
        return true;
    }
    within_window(LAST_DISMISSAL.load(Ordering::Relaxed), unsafe {
        GetTickCount64()
    })
}

/// settings sidebar in client pixels (l, t, r, b; i32::MIN = unknown). with the page
/// area it gives the settings box
static SIDEBAR: [AtomicI32; 4] = [
    AtomicI32::new(i32::MIN),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];
/// close button area: this far in from the page area's right edge
const CLOSE_BUTTON_WIDTH: i32 = 64;

pub(crate) fn set_settings_sidebar(r: RECT) {
    for (a, v) in SIDEBAR.iter().zip([r.left, r.top, r.right, r.bottom]) {
        a.store(v, Ordering::Relaxed);
    }
}

fn settings_sidebar() -> Option<RECT> {
    let [l, t, r, b] = [0, 1, 2, 3].map(|i| SIDEBAR[i].load(Ordering::Relaxed));
    (l != i32::MIN).then_some(RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    })
}

/// esc, a click on the header close button, or a click outside settings
fn closes_settings(msg: u32, wp: WPARAM, lp: LPARAM, p: &RECT, sidebar: Option<RECT>) -> bool {
    match msg {
        WM_KEYDOWN => wp == VK_ESCAPE as usize,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let Some(sb) = sidebar else { return false };
            let (x, y) = xy(lp);
            let settings = RECT {
                left: sb.left,
                top: sb.top,
                right: p.right,
                bottom: p.bottom.max(sb.bottom),
            };
            let close_button =
                y >= sb.top && y < p.top && x >= p.right - CLOSE_BUTTON_WIDTH && x < p.right;
            !inside(&settings, (x, y)) || (close_button && msg == WM_LBUTTONDOWN)
        }
        _ => false,
    }
}

static CLOSE_PENDING: AtomicBool = AtomicBool::new(false);

fn settings_closing_by(what: &str) {
    if !CLOSE_PENDING.swap(true, Ordering::SeqCst) {
        log::info!(
            "page: {what} closes the settings; Cinder's page hides with Discord's next frame"
        );
    }
}

/// render thread, before each frame: if input closed settings the page goes now
pub(crate) fn take_close() -> bool {
    if !CLOSE_PENDING.swap(false, Ordering::SeqCst) {
        return false;
    }
    set_panel(None);
    true
}

fn within_window(at: u64, now: u64) -> bool {
    at != 0 && now.saturating_sub(at) <= DISMISSAL_WINDOW_MS
}

/// 0 arrow, 1 hand, 2 text
static CURSOR: AtomicU8 = AtomicU8::new(0);
static ORIGINALS: Mutex<Vec<(isize, isize)>> = Mutex::new(Vec::new());

/// None = hidden. called as discord commits the frame showing/hiding it
pub(crate) fn set_panel(r: Option<RECT>) {
    if let Some(r) = r {
        for (a, v) in PANEL.iter().zip([r.left, r.top, r.right, r.bottom]) {
            a.store(v, Ordering::Relaxed);
        }
    }
    PANEL_ON.store(r.is_some(), Ordering::Release);
}

pub(crate) fn panel() -> Option<RECT> {
    PANEL_ON.load(Ordering::Acquire).then(|| {
        let [l, t, r, b] = [0, 1, 2, 3].map(|i| PANEL[i].load(Ordering::Relaxed));
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    })
}

fn cursor_code(c: egui::CursorIcon) -> u8 {
    match c {
        egui::CursorIcon::PointingHand => 1,
        egui::CursorIcon::Text | egui::CursorIcon::VerticalText => 2,
        _ => 0,
    }
}

fn subclass_main_window() {
    let hwnd = crate::overlay::main_hwnd();
    if hwnd.is_null() {
        return;
    }
    hook_keyboard(hwnd);
    let mut list = ORIGINALS.lock().unwrap_or_else(|e| e.into_inner());
    if list.iter().any(|e| e.0 == hwnd as isize) {
        return;
    }
    let ours = wndproc as *const () as isize;
    let current = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
    if current == 0 || current == ours {
        return;
    }
    // listed before the switch, messages can come in right away
    list.push((hwnd as isize, current));
    drop(list);
    let previous = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours) };
    let mut list = ORIGINALS.lock().unwrap_or_else(|e| e.into_inner());
    if previous == 0 {
        list.retain(|e| e.0 != hwnd as isize);
        log::warn!(
            "page: can't route the mouse to Cinder's page (error {})",
            unsafe { windows_sys::Win32::Foundation::GetLastError() }
        );
        return;
    }
    if previous != current {
        if let Some(e) = list.iter_mut().find(|e| e.0 == hwnd as isize) {
            e.1 = previous;
        }
    }
    log::info!("page: the mouse over Cinder's page goes to Cinder");
}

fn original(hwnd: HWND) -> isize {
    ORIGINALS
        .lock()
        .map(|l| l.iter().find(|e| e.0 == hwnd as isize).map_or(0, |e| e.1))
        .unwrap_or(0)
}

thread_local! {
    /// ui thread only
    static HOVER: Cell<bool> = const { Cell::new(false) };
    static CAPTURE: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let orig = original(hwnd);
    let handled = std::panic::catch_unwind(|| route(hwnd, msg, wp, lp, orig)).unwrap_or(None);
    match handled {
        Some(r) => r,
        None => call_original(orig, hwnd, msg, wp, lp),
    }
}

type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

unsafe fn call_original(orig: isize, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if orig != 0 {
        CallWindowProcW(
            Some(std::mem::transmute::<isize, WndProc>(orig)),
            hwnd,
            msg,
            wp,
            lp,
        )
    } else {
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn xy(lp: LPARAM) -> (i32, i32) {
    (
        (lp & 0xffff) as u16 as i16 as i32,
        ((lp >> 16) & 0xffff) as u16 as i16 as i32,
    )
}

fn inside(r: &RECT, (x, y): (i32, i32)) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn modifiers() -> egui::Modifiers {
    let down = |vk: u16| unsafe { GetKeyState(vk as i32) } < 0;
    let ctrl = down(VK_CONTROL);
    egui::Modifiers {
        alt: down(VK_MENU),
        ctrl,
        shift: down(VK_SHIFT),
        mac_cmd: false,
        command: ctrl,
    }
}

/// None = pass it on to discord
fn route(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, orig: isize) -> Option<LRESULT> {
    note_dismissal(msg);
    let Some(p) = panel() else {
        // page went away, let go of anything held
        blur();
        if CAPTURE.with(|c| c.replace(false)) {
            unsafe { ReleaseCapture() };
        }
        if HOVER.with(|h| h.replace(false)) {
            send(Msg::Input(Input::Leave));
        }
        return None;
    };
    if closes_settings(msg, wp, lp, &p, settings_sidebar()) {
        // discord has to handle this while the page is still cinder's: to discord it's an
        // Account sub-page where esc goes back instead of closing (page_nav makes it top level
        // only while a cinder row shows), and discord acts on keys a bit later before its next
        // frame, so the page hides with that frame (take_close)
        let what = match msg {
            WM_KEYDOWN => "Esc".to_string(),
            _ => {
                let (x, y) = xy(lp);
                format!("a click at {x},{y}")
            }
        };
        settings_closing_by(&what);
        if HOVER.with(|h| h.replace(false)) {
            send(Msg::Input(Input::Leave));
        }
        return None;
    }
    let captured = CAPTURE.with(|c| c.get());
    // a click anywhere else in discord (its search box...) takes the keyboard back
    if matches!(
        msg,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
    ) && !captured
        && !inside(&p, xy(lp))
    {
        blur();
    }
    let rel = |(x, y): (i32, i32)| (x - p.left, y - p.top);
    match msg {
        WM_MOUSEMOVE => {
            let at = xy(lp);
            if inside(&p, at) || captured {
                if !HOVER.with(|h| h.replace(true)) {
                    // discord's hover effects stop where the panel starts
                    if orig != 0 {
                        unsafe {
                            CallWindowProcW(
                                Some(std::mem::transmute::<isize, WndProc>(orig)),
                                hwnd,
                                WM_MOUSELEAVE,
                                0,
                                0,
                            )
                        };
                    }
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe { TrackMouseEvent(&mut t) };
                }
                let (x, y) = rel(at);
                send(Msg::Input(Input::Move(x, y)));
                Some(0)
            } else {
                if HOVER.with(|h| h.replace(false)) {
                    send(Msg::Input(Input::Leave));
                }
                None
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_MBUTTONDOWN
        | WM_MBUTTONDBLCLK | WM_XBUTTONDOWN | WM_XBUTTONDBLCLK | WM_LBUTTONUP | WM_RBUTTONUP
        | WM_MBUTTONUP | WM_XBUTTONUP => {
            let at = xy(lp);
            if !inside(&p, at) && !captured {
                return None;
            }
            let (button, pressed) = button_of(msg, wp)?;
            let (x, y) = rel(at);
            send(Msg::Input(Input::Button {
                x,
                y,
                button,
                pressed,
                modifiers: modifiers(),
            }));
            const ANY_BUTTON: usize =
                MK_LBUTTON | MK_RBUTTON | MK_MBUTTON | MK_XBUTTON1 | MK_XBUTTON2;
            if pressed && !captured {
                CAPTURE.with(|c| c.set(true));
                unsafe { SetCapture(hwnd) };
            } else if !pressed && wp & ANY_BUTTON == 0 && CAPTURE.with(|c| c.replace(false)) {
                unsafe { ReleaseCapture() };
            }
            // x buttons report handled with TRUE
            Some(matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONUP | WM_XBUTTONDBLCLK) as LRESULT)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let (sx, sy) = xy(lp);
            let mut pt = POINT { x: sx, y: sy };
            unsafe { windows_sys::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt) };
            if !inside(&p, (pt.x, pt.y)) {
                return None;
            }
            let notches = ((wp >> 16) & 0xffff) as u16 as i16 as f32 / WHEEL_DELTA as f32;
            let (dx, dy) = if msg == WM_MOUSEWHEEL {
                (0.0, notches)
            } else {
                (-notches, 0.0)
            };
            send(Msg::Input(Input::Wheel {
                dx,
                dy,
                modifiers: modifiers(),
            }));
            Some(0)
        }
        WM_SETCURSOR => {
            if (lp & 0xffff) as u32 != HTCLIENT {
                return None;
            }
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
                windows_sys::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            }
            if !inside(&p, (pt.x, pt.y)) && !captured {
                return None;
            }
            let id = match CURSOR.load(Ordering::Relaxed) {
                1 => IDC_HAND,
                2 => IDC_IBEAM,
                _ => IDC_ARROW,
            };
            unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), id)) };
            Some(1)
        }
        WM_MOUSELEAVE => {
            if HOVER.with(|h| h.replace(false)) {
                send(Msg::Input(Input::Leave));
            }
            None
        }
        WM_CAPTURECHANGED => {
            if captured && lp as HWND != hwnd {
                CAPTURE.with(|c| c.set(false));
            }
            None
        }
        _ => None,
    }
}

fn button_of(msg: u32, wp: WPARAM) -> Option<(egui::PointerButton, bool)> {
    use egui::PointerButton::*;
    let x = if (wp >> 16) & 0xffff == XBUTTON1 as usize {
        Extra1
    } else {
        Extra2
    };
    Some(match msg {
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => (Primary, true),
        WM_LBUTTONUP => (Primary, false),
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => (Secondary, true),
        WM_RBUTTONUP => (Secondary, false),
        WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => (Middle, true),
        WM_MBUTTONUP => (Middle, false),
        WM_XBUTTONDOWN | WM_XBUTTONDBLCLK => (x, true),
        WM_XBUTTONUP => (x, false),
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) fn set_for_test(view: Option<View>, chain: Option<Com>) {
    RUNNING.store(view.is_some(), Ordering::SeqCst);
    *VIEW.lock().unwrap_or_else(|e| e.into_inner()) = view;
    *CHAIN.lock().unwrap_or_else(|e| e.into_inner()) = chain;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_characters_come_through_and_control_ones_dont() {
        let mut high = 0;
        assert_eq!(utf16_text(&mut high, 'a' as u16).as_deref(), Some("a"));
        assert_eq!(
            utf16_text(&mut high, 0x0103).as_deref(),
            Some("\u{103}"),
            "a with breve"
        );
        assert_eq!(utf16_text(&mut high, 0x08), None, "backspace");
        assert_eq!(utf16_text(&mut high, 0x16), None, "ctrl+v");
        assert_eq!(utf16_text(&mut high, 0x7f), None, "ctrl+backspace");
        // an emoji comes in two halves
        assert_eq!(utf16_text(&mut high, 0xD83D), None);
        assert_eq!(utf16_text(&mut high, 0xDE00).as_deref(), Some("\u{1F600}"));
        assert_eq!(high, 0);
        assert_eq!(utf16_text(&mut high, 0xDE00), None, "half a pair");
    }

    #[test]
    fn a_focused_text_box_asks_for_the_keyboard_and_takes_typing() {
        let ctx = egui::Context::default();
        let mut name = String::new();
        let id = egui::Id::new("name");
        let frame = |events: Vec<egui::Event>, name: &mut String| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 300.0),
                )),
                focused: true,
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(egui::TextEdit::singleline(name).id(id));
                });
            })
        };
        assert!(
            frame(vec![], &mut name).platform_output.ime.is_none(),
            "not focused"
        );
        ctx.memory_mut(|m| m.request_focus(id));
        frame(vec![], &mut name);
        let out = frame(
            vec![
                egui::Event::Text("Sunset".into()),
                egui::Event::Paste(" Glow\n".into()),
            ],
            &mut name,
        );
        assert!(out.platform_output.ime.is_some(), "typing");
        assert_eq!(name, "Sunset Glow ");
        let key = |key, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            vec![
                key(egui::Key::Backspace, true),
                key(egui::Key::Backspace, false),
            ],
            &mut name,
        );
        assert_eq!(name, "Sunset Glow");
        ctx.memory_mut(|m| m.stop_text_input());
        assert!(
            frame(vec![], &mut name).platform_output.ime.is_none(),
            "blurred"
        );
    }

    #[test]
    fn keys_map_to_egui_and_shortcut_keys_stay_with_discord() {
        assert_eq!(key_of(VK_BACK), Some(egui::Key::Backspace));
        assert_eq!(key_of(0x41), Some(egui::Key::A));
        assert_eq!(key_of(0x5a), Some(egui::Key::Z));
        assert_eq!(key_of(0x30), Some(egui::Key::Num0));
        assert_eq!(key_of(VK_F1), None);
        for vk in [
            VK_SHIFT,
            VK_CONTROL,
            VK_MENU,
            VK_F1,
            0x74,
            VK_F24,
            0xAF,
            VK_PROCESSKEY,
        ] {
            assert!(passes_through(vk), "{vk:#x}");
        }
        for vk in [0x41, VK_BACK, VK_RETURN, VK_ESCAPE, VK_SPACE, 0xBC, 0xE7] {
            assert!(!passes_through(vk), "{vk:#x}");
        }
    }

    #[test]
    fn esc_the_close_button_and_clicks_outside_close_the_settings() {
        let p = RECT {
            left: 514,
            top: 122,
            right: 1659,
            bottom: 959,
        };
        let sb = Some(RECT {
            left: 261,
            top: 73,
            right: 514,
            bottom: 959,
        });
        let at = |x: i32, y: i32| ((y as isize) << 16) | x as isize;
        assert!(closes_settings(WM_KEYDOWN, VK_ESCAPE as usize, 0, &p, sb));
        assert!(!closes_settings(WM_KEYDOWN, 0x41, 0, &p, sb));
        assert!(
            closes_settings(WM_LBUTTONDOWN, 0, at(1630, 95), &p, sb),
            "the X"
        );
        assert!(
            !closes_settings(WM_LBUTTONDOWN, 0, at(700, 95), &p, sb),
            "the title"
        );
        assert!(
            !closes_settings(WM_LBUTTONDOWN, 0, at(1630, 300), &p, sb),
            "the page"
        );
        assert!(
            !closes_settings(WM_LBUTTONDOWN, 0, at(350, 600), &p, sb),
            "a sidebar row"
        );
        assert!(
            closes_settings(WM_LBUTTONDOWN, 0, at(100, 600), &p, sb),
            "outside, left"
        );
        assert!(
            closes_settings(WM_RBUTTONDOWN, 0, at(1800, 40), &p, sb),
            "outside, right"
        );
        assert!(
            closes_settings(WM_LBUTTONDOWN, 0, at(900, 1000), &p, sb),
            "outside, below"
        );
        assert!(
            !closes_settings(WM_LBUTTONDOWN, 0, at(100, 600), &p, None),
            "settings unknown"
        );
    }

    unsafe extern "system" fn test_wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    /// esc pulled off the queue reaches cinder through the message hook, not the wndproc
    #[test]
    fn esc_from_the_queue_closes_the_settings() {
        let _turn = crate::page_area::TEST_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let class: Vec<u16> = "CinderKeyTest\0".encode_utf16().collect();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(test_wndproc),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                10,
                10,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!hwnd.is_null());
            hook_keyboard(hwnd);
            let take = |key: usize| {
                PostMessageW(hwnd, WM_KEYDOWN, key, 1);
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, hwnd, 0, 0, PM_REMOVE) != 0 {}
                take_close()
            };
            set_panel(None);
            assert!(!take(VK_ESCAPE as usize), "no page shown");
            set_panel(Some(RECT {
                left: 0,
                top: 0,
                right: 5,
                bottom: 5,
            }));
            assert!(!take(0x41), "another key");
            set_panel(Some(RECT {
                left: 0,
                top: 0,
                right: 5,
                bottom: 5,
            }));
            assert!(take(VK_ESCAPE as usize), "Esc");
            assert!(panel().is_none(), "the mouse goes back to Discord");
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn closing_counts_only_shortly_after_input() {
        assert!(!within_window(0, 5_000));
        assert!(within_window(4_000, 5_000));
        assert!(within_window(4_000, 4_000 + DISMISSAL_WINDOW_MS));
        assert!(!within_window(4_000, 4_001 + DISMISSAL_WINDOW_MS));
    }

    #[test]
    fn mouse_input_becomes_egui_events_in_points() {
        let e = to_egui(Input::Move(30, 50), 2.0);
        assert_eq!(e, egui::Event::PointerMoved(egui::pos2(15.0, 25.0)));
        let m = egui::Modifiers::default();
        let e = to_egui(
            Input::Button {
                x: 4,
                y: 8,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: m,
            },
            2.0,
        );
        assert_eq!(
            e,
            egui::Event::PointerButton {
                pos: egui::pos2(2.0, 4.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: m
            }
        );
        assert_eq!(xy(((-3i16 as u16 as isize) << 16) | 7), (7, -3));
        assert_eq!(
            button_of(WM_XBUTTONUP, (XBUTTON1 as usize) << 16),
            Some((egui::PointerButton::Extra1, false))
        );
        assert_eq!(
            button_of(WM_RBUTTONDBLCLK, 0),
            Some((egui::PointerButton::Secondary, true))
        );
        let r = RECT {
            left: 10,
            top: 10,
            right: 20,
            bottom: 20,
        };
        assert!(inside(&r, (10, 19)) && !inside(&r, (20, 15)));
    }
}

/// draws the embedded pages at page-area size, writes BGRA to $CINDER_PREVIEW_DIR/<page>-<w>x<h>.bgra
#[cfg(test)]
mod preview {
    use super::*;

    #[test]
    #[ignore = "writes preview images; set CINDER_PREVIEW_DIR"]
    fn embedded_pages_preview() {
        let Ok(dir) = std::env::var("CINDER_PREVIEW_DIR") else {
            return;
        };
        let (w, h) = (1145u32, 837u32);
        let input = || {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w as f32, h as f32),
                )),
                ..Default::default()
            };
            i.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            i
        };
        for (page, name) in [(Page::Plugins, "plugins"), (Page::Themes, "themes")] {
            let ctx = egui::Context::default();
            ui::apply_style(&ctx);
            let mut app = SettingsApp::new();
            let mut painter = Painter::new(Gpu::new().unwrap()).unwrap();
            // first frame lays out, second one draws settled
            let first = ctx.run(input(), |ctx| app.embedded(ctx, page));
            painter.set_textures(&first.textures_delta).unwrap();
            let out = ctx.run(input(), |ctx| app.embedded(ctx, page));
            painter.set_textures(&out.textures_delta).unwrap();
            let prims = ctx.tessellate(out.shapes, 1.0);
            let desc = crate::egui_d3d::Texture2dDesc {
                width: w,
                height: h,
                mip_levels: 1,
                array_size: 1,
                format: crate::egui_d3d::DXGI_FORMAT_B8G8R8A8_UNORM,
                sample_count: 1,
                sample_quality: 0,
                usage: 0,         // DEFAULT
                bind_flags: 0x20, // RENDER_TARGET
                cpu_access: 0,
                misc: 0,
            };
            let tex = painter.gpu.create_texture(&desc, None).unwrap();
            let rtv = painter.gpu.rtv(tex.0).unwrap();
            let clear = {
                let c = ui::content();
                [c.r(), c.g(), c.b(), 255]
            }
            .map(|c| c as f32 / 255.0);
            painter.paint(rtv.0, (w, h), 1.0, clear, &prims).unwrap();
            let px = unsafe { crate::egui_d3d::tests::read_back(&painter.gpu, tex.0, w, h) };
            let bytes: Vec<u8> = px.into_iter().flatten().collect();
            std::fs::write(format!("{dir}/{name}-{w}x{h}.bgra"), bytes).unwrap();
        }
    }
}
