//! Read All: mark every server read, with Discord's own code.
//!
//! Right-click a server folder → "Mark As Read" runs
//! `discord_desktop_guild_rail_view::ops::mark_guilds_read(client, …, ids)`,
//! which acks the servers' channels the way Discord always does. Read All
//! calls the same function with every server's id.
//!
//! What it needs, and where it comes from (no offsets):
//! - the function: the one that starts the task named
//!   `…::ops::mark_guilds_read::{{closure}}` (name → the one function loading
//!   it → its one caller → that one's one caller);
//! - its arguments: its one caller (the folder menu's dispatcher) is called by
//!   the menu's action handler, which gets them from Discord's UI context
//!   (`cx`) with three helpers: `cx → workspace`, `workspace → &client`, and
//!   `cx → (a, b)`. Those are its first three calls. `cx` is `{app, workspace
//!   id}`. The first helper's lookup (`(id, app) → workspace`, asked by
//!   hundreds of places while Discord's UI is up) is hooked to learn them;
//! - the servers: every server that has a channel in Discord's channel store
//!   (the one the message log reads names from), read on Discord's thread at
//!   its next gateway event;
//! - when: Discord's UI thread, outside any of its own work: a message posted
//!   to its window, seen first by Cinder's window procedure.
//!
//! The workspace id is checked against Discord's own lookup before anything
//! is called. Nothing about the servers is logged but how many there were.

use crate::message_log::channels::{self, decode, loaders, ChannelLookup, Entries};
use crate::switch::{self, Switch};
use cinder_locator::{unwind::FunctionTable, Pe};
use iced_x86::{Code, Mnemonic, OpKind, Register};
use retour::RawDetour;
use std::collections::BTreeSet;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU64, AtomicU8, AtomicUsize, Ordering,
};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GetWindowLongPtrW, PostMessageW, SetWindowLongPtrW,
    GWLP_WNDPROC, WM_APP,
};

/// The name of the task `mark_guilds_read` starts.
const TASK: &[u8] = b"discord_desktop_guild_rail_view::ops::mark_guilds_read::{{closure}}";
/// Posted to Discord's window to run Read All on its UI thread.
const MESSAGE: u32 = WM_APP + 0x3c1;
/// How often the server list is read again (at Discord's next event).
const RESCAN_MS: i64 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Located {
    /// `mark_guilds_read(&client, a, b, ids, count, app)`.
    pub mark: u32,
    /// `cx → workspace` (hooked).
    pub workspace: u32,
    /// Inside it: `(id index, id version, app) → workspace or null`.
    pub lookup: u32,
    /// `workspace → &client`.
    pub client: u32,
    /// `cx → (a, b)`, returned in `rax`, `rdx`.
    pub pair: u32,
    /// Where `cx` keeps the app and the workspace id's two halves.
    pub app: u32,
    pub index: u32,
    pub version: u32,
    /// The channel store, and where a channel keeps its server.
    pub map: u32,
    pub channel_lookup: u32,
    pub entries: Entries,
    pub guild: u32,
}

// ------------------------------------------------------------- locating ---

/// Functions that call `f` directly.
fn callers(pe: &Pe, ft: &FunctionTable, f: u32) -> Result<BTreeSet<u32>, String> {
    let (tva, code) = switch::text(pe)?;
    let mut out = BTreeSet::new();
    for i in memchr::memchr_iter(0xe8, code) {
        if i + 5 > code.len() {
            continue;
        }
        let rel = i32::from_le_bytes(code[i + 1..i + 5].try_into().unwrap());
        if tva as i64 + i as i64 + 5 + rel as i64 == f as i64 {
            if let Some(c) = ft.function_start(tva + i as u32) {
                out.insert(c);
            }
        }
    }
    Ok(out)
}

fn only(set: BTreeSet<u32>, what: &str) -> Result<u32, String> {
    match set.into_iter().collect::<Vec<_>>().as_slice() {
        [one] => Ok(*one),
        [] => Err(format!("{what} wasn't found")),
        many => Err(format!(
            "{} functions look like {what}; refusing to guess",
            many.len()
        )),
    }
}

/// Direct calls in `f`, in order (first `span` bytes, only `f`'s own code).
fn calls_in_order(pe: &Pe, ft: &FunctionTable, f: u32, span: usize) -> Vec<u32> {
    decode(pe, f, span)
        .iter()
        .filter(|i| i.is_call_near())
        .filter(|i| {
            u32::try_from(i.ip())
                .ok()
                .and_then(|ip| ft.function_start(ip))
                == Some(f)
        })
        .filter_map(|i| u32::try_from(i.near_branch_target()).ok())
        .collect()
}

/// `lea rax, [rcx+d]; ret`: a field's address.
fn is_field_getter(pe: &Pe, f: u32) -> bool {
    let code = decode(pe, f, 16);
    matches!(code.as_slice(), [lea, ret, ..]
        if lea.code() == Code::Lea_r64_m
            && lea.op0_register() == Register::RAX
            && lea.memory_base() == Register::RCX
            && lea.memory_index() == Register::None
            && ret.mnemonic() == Mnemonic::Ret)
}

/// In `cx → workspace`: the loads from `cx` that become the lookup's
/// arguments (`ecx` = id index, `edx` = id version, `r8` = app) and the lookup.
/// Returns (lookup, app, index, version).
fn workspace_lookup(pe: &Pe, f: u32) -> Result<(u32, u32, u32, u32), String> {
    let code = decode(pe, f, 0x80);
    let mut loaded: Vec<(Register, u32)> = Vec::new();
    let mut args: [Option<u32>; 3] = [None; 3];
    for i in code.iter().take(24) {
        if i.is_call_near() {
            let t = u32::try_from(i.near_branch_target()).map_err(|_| "bad call")?;
            return match args {
                [Some(index), Some(version), Some(app)] => Ok((t, app, index, version)),
                _ => Err("Discord's workspace lookup takes unexpected arguments".into()),
            };
        }
        if i.mnemonic() != Mnemonic::Mov || i.op0_kind() != OpKind::Register {
            continue;
        }
        let dst = i.op0_register().full_register();
        if i.op1_kind() == OpKind::Memory
            && i.memory_base() == Register::RCX
            && i.memory_index() == Register::None
        {
            let d = u32::try_from(i.memory_displacement64()).map_err(|_| "bad offset")?;
            loaded.retain(|(r, _)| *r != dst);
            loaded.push((dst, d));
        } else if i.op1_kind() == OpKind::Register {
            let src = i.op1_register().full_register();
            if let Some(&(_, d)) = loaded.iter().find(|(r, _)| *r == src) {
                match dst {
                    Register::RCX => args[0] = Some(d),
                    Register::RDX => args[1] = Some(d),
                    Register::R8 => args[2] = Some(d),
                    _ => {}
                }
            }
        }
    }
    Err("Discord's workspace lookup wasn't found".into())
}

/// The helpers, from the menu action handler `h` (its first three calls).
fn helpers(pe: &Pe, ft: &FunctionTable, h: u32) -> Result<(u32, u32, u32), String> {
    let calls = calls_in_order(pe, ft, h, 0x400);
    let [workspace, client, pair, ..] = calls[..] else {
        return Err("the menu handler is shorter than expected".into());
    };
    if !is_field_getter(pe, client) {
        return Err("the menu handler doesn't get the client as expected".into());
    }
    if calls_in_order(pe, ft, pair, 0x40).first() != Some(&workspace) {
        return Err("the menu handler doesn't get its context as expected".into());
    }
    Ok((workspace, client, pair))
}

/// The return address of the call to `lookup` inside `cx → workspace`.
pub(crate) fn lookup_call(pe: &Pe, workspace: u32, lookup: u32) -> Option<u32> {
    decode(pe, workspace, 0x80)
        .iter()
        .take(24)
        .find(|i| i.is_call_near() && i.near_branch_target() == lookup as u64)
        .map(|i| i.next_ip() as u32)
}

pub(crate) fn locate(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let at = cinder_locator::scan::find_bytes(pe, TASK, &[".rdata"])
        .into_iter()
        .map(|f| f.rva)
        .collect();
    let boxer = only(loaders(pe, &ft, &at)?, "the mark-as-read task")?;
    let spawner = only(callers(pe, &ft, boxer)?, "the mark-as-read task's start")?;
    let mark = only(callers(pe, &ft, spawner)?, "Discord's mark-as-read")?;
    let dispatcher = only(callers(pe, &ft, mark)?, "the folder menu")?;
    let handler = only(callers(pe, &ft, dispatcher)?, "the folder menu's handler")?;
    let (workspace, client, pair) = helpers(pe, &ft, handler)?;
    let (lookup, app, index, version) = workspace_lookup(pe, workspace)?;
    let events = crate::message_log::locate_cached(pe, ptr_base)?;
    let c: ChannelLookup = events
        .channels
        .ok_or("Discord's channel store wasn't found")?;
    let entries = channels::entries_layout(pe, c.lookup)?;
    let guild = channels::guild_field(pe)?;
    Ok(Located {
        mark,
        workspace,
        lookup,
        client,
        pair,
        app,
        index,
        version,
        map: c.map,
        channel_lookup: c.lookup,
        entries,
        guild,
    })
}

/// The cached answer still holds (cheap checks of the found code).
fn verify(pe: &Pe, l: &Located) -> bool {
    let Some(ft) = FunctionTable::new(pe) else {
        return false;
    };
    // (The client getter is a leaf: no unwind entry to check.)
    let starts = [l.mark, l.workspace, l.lookup, l.pair]
        .iter()
        .all(|&f| ft.function_start(f) == Some(f));
    starts
        && is_field_getter(pe, l.client)
        && calls_in_order(pe, &ft, l.pair, 0x40).first() == Some(&l.workspace)
        && workspace_lookup(pe, l.workspace) == Ok((l.lookup, l.app, l.index, l.version))
        && channels::entries_layout(pe, l.channel_lookup) == Ok(l.entries)
}

fn format(l: &Located) -> String {
    format!(
        "{:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x}\n",
        l.mark,
        l.workspace,
        l.lookup,
        l.client,
        l.pair,
        l.app,
        l.index,
        l.version,
        l.map,
        l.channel_lookup,
        l.entries.ptr,
        l.entries.len,
        l.entries.stride,
        l.guild
    )
}

fn parse(s: &str) -> Option<Located> {
    let mut w = s.split_whitespace();
    let mut hex = || u32::from_str_radix(w.next()?, 16).ok();
    Some(Located {
        mark: hex()?,
        workspace: hex()?,
        lookup: hex()?,
        client: hex()?,
        pair: hex()?,
        app: hex()?,
        index: hex()?,
        version: hex()?,
        map: hex()?,
        channel_lookup: hex()?,
        entries: Entries {
            ptr: hex()?,
            len: hex()?,
            stride: hex()?,
        },
        guild: hex()?,
    })
}

pub(crate) fn locate_cached(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    switch::cached(
        pe,
        "read-all",
        || locate(pe, ptr_base),
        |l| verify(pe, l),
        parse,
        format,
    )
}

// ----------------------------------------------------------------- state ---

/// `cx → workspace`, past the hook.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);
static HOLDERS: Switch = Switch::new(&ON);
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
static FOUND: OnceLock<(usize, Located)> = OnceLock::new();

/// Discord's app, as its workspace lookup last saw it.
static APP: AtomicU64 = AtomicU64::new(0);
/// The workspace id `cx → workspace` itself last asked for (0 = none yet).
static CONFIRMED: AtomicU64 = AtomicU64::new(0);
/// The last few distinct workspace ids anything asked the lookup for.
const RECENT_N: usize = 8;
static RECENT: [AtomicU64; RECENT_N] = [const { AtomicU64::new(0) }; RECENT_N];
static RECENT_AT: AtomicUsize = AtomicUsize::new(0);
/// `cx → workspace`'s own call to the lookup (absolute return address).
static HELPER_RET: AtomicU64 = AtomicU64::new(0);

/// Every server's id, from the last read of the channel store.
static GUILDS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static LAST_SCAN_MS: AtomicI64 = AtomicI64::new(i64::MIN);
static SCAN_NOW: AtomicBool = AtomicBool::new(false);
/// Read All was asked for before the servers were known.
static WAITING: AtomicBool = AtomicBool::new(false);

/// Where the last Read All is at, for the button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Progress {
    Idle,
    Working,
    Done,
    Failed,
}
static PROGRESS: AtomicU8 = AtomicU8::new(0);
static PROGRESS_AT: AtomicI64 = AtomicI64::new(0);

fn set_progress(p: Progress) {
    PROGRESS.store(p as u8, Ordering::SeqCst);
    PROGRESS_AT.store(now_ms(), Ordering::SeqCst);
}

/// The last Read All's progress, and how long ago it changed (ms).
pub(crate) fn progress() -> (Progress, i64) {
    let p = match PROGRESS.load(Ordering::SeqCst) {
        1 => Progress::Working,
        2 => Progress::Done,
        3 => Progress::Failed,
        _ => Progress::Idle,
    };
    (p, now_ms() - PROGRESS_AT.load(Ordering::SeqCst))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Called on every workspace lookup (Discord's UI thread): `index`/`version`
/// = the id asked for, `app` = Discord's app, `ret` = where it was called
/// from. Every caller asks Discord's one workspace registry, so any id that
/// still resolves later will do; the helper's own is preferred.
extern "win64" fn seen_lookup(index: u32, version: u32, app: u64, ret: u64) {
    if app == 0 || index == 0 {
        return;
    }
    if APP.load(Ordering::Relaxed) != app {
        APP.store(app, Ordering::Relaxed);
        SEEN_ONCE.call_once(|| log::info!("read all: Discord's workspace seen"));
    }
    let id = index as u64 | (version as u64) << 32;
    if ret == HELPER_RET.load(Ordering::Relaxed) {
        CONFIRMED.store(id, Ordering::Relaxed);
    }
    if RECENT.iter().any(|r| r.load(Ordering::Relaxed) == id) {
        return;
    }
    let at = RECENT_AT.fetch_add(1, Ordering::Relaxed);
    RECENT[at % RECENT_N].store(id, Ordering::Relaxed);
}

/// The workspace ids to try, best first.
fn candidates() -> Vec<u64> {
    let at = RECENT_AT.load(Ordering::Relaxed);
    let mut out = vec![CONFIRMED.load(Ordering::Relaxed)];
    out.extend((1..=RECENT_N).map(|k| RECENT[(at + RECENT_N - k) % RECENT_N].load(Ordering::Relaxed)));
    let mut seen = BTreeSet::new();
    out.retain(|&id| id != 0 && seen.insert(id));
    out
}

static SEEN_ONCE: std::sync::Once = std::sync::Once::new();

// Save the argument registers, let `seen_lookup` see them and the return
// address (as its fourth argument), restore them, and go on into Discord's
// function as if called directly.
std::arch::global_asm!(
    ".text",
    ".globl cinder_read_all_cx_hook",
    ".p2align 4",
    "cinder_read_all_cx_hook:",
    ".seh_proc cinder_read_all_cx_hook",
    "sub rsp, 0x88",
    ".seh_stackalloc 0x88",
    ".seh_endprologue",
    "mov [rsp + 0x20], rcx",
    "mov [rsp + 0x28], rdx",
    "mov [rsp + 0x30], r8",
    "mov [rsp + 0x38], r9",
    "movaps [rsp + 0x40], xmm0",
    "movaps [rsp + 0x50], xmm1",
    "movaps [rsp + 0x60], xmm2",
    "movaps [rsp + 0x70], xmm3",
    "mov r9, [rsp + 0x88]",
    "call {seen}",
    "mov rcx, [rsp + 0x20]",
    "mov rdx, [rsp + 0x28]",
    "mov r8, [rsp + 0x30]",
    "mov r9, [rsp + 0x38]",
    "movaps xmm0, [rsp + 0x40]",
    "movaps xmm1, [rsp + 0x50]",
    "movaps xmm2, [rsp + 0x60]",
    "movaps xmm3, [rsp + 0x70]",
    "add rsp, 0x88",
    "jmp qword ptr [rip + {orig}]",
    ".seh_endproc",
    seen = sym seen_lookup,
    orig = sym ORIGINAL,
);

// `call_pair(f, arg, out)`: out = f(arg), for a function that returns two
// values in rax and rdx (Rust's own convention for a pair).
std::arch::global_asm!(
    ".text",
    ".globl cinder_read_all_call_pair",
    ".p2align 4",
    "cinder_read_all_call_pair:",
    ".seh_proc cinder_read_all_call_pair",
    "push rbx",
    ".seh_pushreg rbx",
    "sub rsp, 0x20",
    ".seh_stackalloc 0x20",
    ".seh_endprologue",
    "mov rbx, r8",
    "mov rax, rcx",
    "mov rcx, rdx",
    "call rax",
    "mov [rbx], rax",
    "mov [rbx + 8], rdx",
    "add rsp, 0x20",
    "pop rbx",
    "ret",
    ".seh_endproc",
);

unsafe extern "win64" {
    fn cinder_read_all_cx_hook();
    fn cinder_read_all_call_pair(f: usize, arg: *const u8, out: *mut [u64; 2]);
}

// ---------------------------------------------------------- the servers ---

/// At a gateway event, on Discord's thread, before its handler: read the
/// server list if it's due.
///
/// # Safety
/// `state` is the handler's second argument (Discord's state).
pub(crate) unsafe fn on_gateway_event(state: *const u8) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let now = now_ms();
    let due = now.saturating_sub(LAST_SCAN_MS.load(Ordering::Relaxed)) >= RESCAN_MS;
    if !SCAN_NOW.swap(false, Ordering::Relaxed) && !due {
        return;
    }
    LAST_SCAN_MS.store(now, Ordering::Relaxed);
    let Some((_, l)) = FOUND.get() else { return };
    let lookup = ChannelLookup {
        map: l.map,
        lookup: l.channel_lookup,
        name: 0,
        kind: 0,
    };
    let Some(ids) = channels::guild_ids(&lookup, &l.entries, l.guild, state) else {
        return;
    };
    let n = ids.len();
    let first = {
        let mut g = GUILDS.lock().unwrap_or_else(|e| e.into_inner());
        let first = g.is_empty();
        *g = ids;
        first
    };
    if first {
        log::info!("read all: {n} servers known");
    }
    if WAITING.swap(false, Ordering::SeqCst) {
        post();
    }
}

// ------------------------------------------------------ on the UI thread ---

/// Discord's window, subclassed: (window, Discord's own procedure).
static SUBCLASSED: Mutex<Option<(isize, isize)>> = Mutex::new(None);

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let previous = SUBCLASSED
        .lock()
        .ok()
        .and_then(|s| *s)
        .filter(|s| s.0 == hwnd as isize)
        .map_or(0, |s| s.1);
    if msg == MESSAGE {
        let _ = std::panic::catch_unwind(run_now);
        return 0;
    }
    if previous == 0 {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
    CallWindowProcW(
        Some(std::mem::transmute::<isize, Proc>(previous)),
        hwnd,
        msg,
        wp,
        lp,
    )
}

/// Make sure Cinder sees the message on Discord's window `hwnd`.
fn subclass(hwnd: HWND) -> bool {
    let mut s = SUBCLASSED.lock().unwrap_or_else(|e| e.into_inner());
    if s.is_some_and(|s| s.0 == hwnd as isize) {
        return true;
    }
    let ours = wndproc as *const () as isize;
    let current = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
    if current == 0 {
        return false;
    }
    // Listed first: messages can arrive as soon as it's switched.
    *s = Some((hwnd as isize, current));
    drop(s);
    let previous = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours) };
    let mut s = SUBCLASSED.lock().unwrap_or_else(|e| e.into_inner());
    if previous == 0 {
        *s = None;
        return false;
    }
    *s = Some((hwnd as isize, previous));
    true
}

fn post() {
    let hwnd = crate::overlay::main_hwnd();
    if hwnd.is_null() || !subclass(hwnd) || unsafe { PostMessageW(hwnd, MESSAGE, 0, 0) } == 0 {
        log::warn!("read all: can't reach Discord's window");
        set_progress(Progress::Failed);
    }
}

/// Read All, from Cinder's button.
pub(crate) fn request() {
    if !ON.load(Ordering::SeqCst) || FOUND.get().is_none() {
        return;
    }
    set_progress(Progress::Working);
    SCAN_NOW.store(true, Ordering::SeqCst);
    let known = !GUILDS.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
    if known {
        post();
    } else {
        // At Discord's next event.
        WAITING.store(true, Ordering::SeqCst);
        log::info!("read all: waiting for Discord's server list");
    }
}

/// On Discord's UI thread, outside its own work.
fn run_now() {
    match unsafe { mark_all_read() } {
        Ok(n) => {
            log::info!("read all: asked Discord to mark {n} servers read");
            set_progress(Progress::Done);
        }
        Err(e) => {
            log::warn!("read all: {e}");
            set_progress(Progress::Failed);
        }
    }
}

/// # Safety
/// Discord's UI thread, from its window procedure.
unsafe fn mark_all_read() -> Result<usize, String> {
    let &(base, l) = FOUND.get().ok_or("not found in this version of Discord")?;
    let app = APP.load(Ordering::SeqCst);
    if app == 0 {
        return Err("Discord's workspace hasn't been seen yet".into());
    }
    let at = |rva: u32| base + rva as usize;
    let lookup: extern "win64" fn(u32, u32, u64) -> *const u8 = std::mem::transmute(at(l.lookup));
    let tried = candidates();
    let id = *tried
        .iter()
        .find(|&&id| !lookup(id as u32, (id >> 32) as u32, app).is_null())
        .ok_or_else(|| format!("none of {} workspace ids still resolves", tried.len()))?;
    let ids = GUILDS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if ids.is_empty() {
        return Err("no servers known".into());
    }
    // cx, as Discord's helpers read it.
    let mut cx = [0u8; 32];
    let put = |cx: &mut [u8; 32], at: u32, bytes: &[u8]| {
        let at = at as usize;
        cx.get_mut(at..at + bytes.len())
            .map(|d| d.copy_from_slice(bytes))
    };
    let (index, version) = (id as u32, (id >> 32) as u32);
    put(&mut cx, l.app, &app.to_le_bytes()).ok_or("bad layout")?;
    put(&mut cx, l.index, &index.to_le_bytes()).ok_or("bad layout")?;
    put(&mut cx, l.version, &version.to_le_bytes()).ok_or("bad layout")?;

    let workspace: extern "win64" fn(*const u8) -> *const u8 = std::mem::transmute(at(l.workspace));
    let ws = workspace(cx.as_ptr());
    if ws.is_null() {
        return Err("no workspace".into());
    }
    let client: extern "win64" fn(*const u8) -> *const *const u8 =
        std::mem::transmute(at(l.client));
    let client = client(ws);
    if client.is_null() || (*client).is_null() {
        return Err("no client".into());
    }
    let mut pair = [0u64; 2];
    cinder_read_all_call_pair(at(l.pair), cx.as_ptr(), &mut pair);
    type Mark = extern "win64" fn(*const *const u8, u64, u64, *const u64, usize, u64);
    let mark: Mark = std::mem::transmute(at(l.mark));
    mark(client, pair[0], pair[1], ids.as_ptr(), ids.len(), app);
    Ok(ids.len())
}

// ----------------------------------------------------------- switching ---

fn install() -> Result<(), String> {
    INSTALLED
        .get_or_init(|| {
            let module =
                crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
            let pe = module
                .parse()
                .map_err(|e| format!("can't read Discord's image: {e}"))?;
            let t0 = std::time::Instant::now();
            let l = locate_cached(&pe, module.base as u64)?;
            crate::message_log::install_hooks()?;
            let ret = lookup_call(&pe, l.workspace, l.lookup)
                .ok_or("Discord's workspace helper changed")?;
            HELPER_RET.store(module.base as u64 + ret as u64, Ordering::SeqCst);
            let _ = FOUND.set((module.base as usize, l));
            let target = module.base as usize + l.lookup as usize;
            let detour = unsafe {
                RawDetour::new(target as *const (), cinder_read_all_cx_hook as *const ())
            }
            .map_err(|e| format!("can't build the Read All hook: {e}"))?;
            let detour: &'static RawDetour = Box::leak(Box::new(detour));
            ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
            crate::threads::enable_when_clear(&[(detour, target)])
                .map_err(|e| format!("Read All hook: {e}"))?;
            log::info!(
                "read all: found Discord's mark-as-read at +{:#x} ({} ms)",
                l.mark,
                t0.elapsed().as_millis()
            );
            Ok(())
        })
        .clone()
}

/// Find everything ahead of time (cached per Discord build).
pub(crate) fn warm_up() {
    let Some(module) = crate::image::MainModule::current() else {
        return;
    };
    let Ok(pe) = module.parse() else { return };
    if let Err(e) = locate_cached(&pe, module.base as u64) {
        log::warn!("read all: {e}");
    }
}

/// Plugin `by` wants the Read All button (or not any more).
pub(crate) fn set_on(by: &str, on: bool) -> Result<(), String> {
    if on {
        install()
            .map_err(|e| format!("can't mark servers read in this version of Discord: {e}"))?;
        crate::buttons::start()?;
    }
    if let Some(now) = HOLDERS.set(by, on) {
        if now {
            SCAN_NOW.store(true, Ordering::SeqCst);
        }
        log::info!("read all: button {}", if now { "on" } else { "off" });
    }
    Ok(())
}

/// Plugin `by` stopped.
pub(crate) fn release(by: &str) {
    let _ = set_on(by, false);
}

/// Whether the button is wanted.
pub(crate) fn showing() -> bool {
    ON.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_round_trip() {
        let l = Located {
            mark: 0xf1329a4,
            workspace: 0x8f55758,
            lookup: 0x900a378,
            client: 0x8fe12c0,
            pair: 0x8f58afd,
            app: 0,
            index: 8,
            version: 0xc,
            map: 0x3690,
            channel_lookup: 0xd87f950,
            entries: Entries {
                ptr: 8,
                len: 0x10,
                stride: 0xc0,
            },
            guild: 0,
        };
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(parse("1 2"), None);
    }

    // A pair-returning function: (arg, arg + 1).
    std::arch::global_asm!(
        ".text",
        ".globl cinder_test_pair",
        "cinder_test_pair:",
        "mov rax, rcx",
        "lea rdx, [rcx + 1]",
        "ret",
    );
    unsafe extern "win64" {
        fn cinder_test_pair();
    }

    #[test]
    fn the_pair_comes_back_from_rax_and_rdx() {
        let mut out = [0u64; 2];
        unsafe {
            cinder_read_all_call_pair(
                cinder_test_pair as *const () as usize,
                41 as *const u8,
                &mut out,
            )
        };
        assert_eq!(out, [41, 42]);
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_mark_as_read() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let t0 = std::time::Instant::now();
        let l = locate(&pe, pe.image_base).unwrap();
        println!("{l:x?} ({} ms)", t0.elapsed().as_millis());
        assert!(verify(&pe, &l));
        let ret = lookup_call(&pe, l.workspace, l.lookup).unwrap();
        assert!((l.workspace..l.workspace + 0x40).contains(&ret));
    }
}
