//! every gateway event, the startup ones too, and which channel is open
//!
//! the per event handlers (message_log) never get READY: it's parsed ahead of time and
//! takes another way. all of them still go through one fn first:
//!   dispatch(result, state, name, name len, json, json len, ..)
//! - it's the only one comparing against all of MESSAGE_CREATE/UPDATE, CHANNEL_UPDATE and
//!   USER_UPDATE in its own code
//! - discord's READY code calls it with r8 = "READY", r9d = 5. that call is required, it
//!   proves which argument is what
//!
//! the open channel comes from the window title. its code (the fn using the locations in
//! window_title.rs) hands the open page to a small fn giving its channel id. that one only
//! reads (checked instruction by instruction), so it can be called here as well. the same
//! code has discord's server id -> name fn
//!
//! these hooks only look, discord's code always runs. event data and ids never get logged

use crate::message_log::channels::{decode, serialized_fields, Entries};
use crate::message_log::readable;
use crate::switch::{self, lea_refs};
use cinder_locator::{scan::find_bytes, unwind::FunctionTable, Pe};
use iced_x86::{Code, Mnemonic, OpKind, Register};
use retour::RawDetour;
use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

const SPAN: usize = 0x6000;
const READY: &[u8] = b"READY";
/// has to fit READY
const MAX_JSON: usize = 64 << 20;
/// ArcInner<str>: two counts, then the text
const ARC_HEADER: usize = 16;
const MAX_NAME: usize = 400;

// locating

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Title {
    /// builds the title, r8 = the open page
    pub build: u32,
    /// page -> (1, channel id), or (0, _)
    pub channel_of: u32,
    /// (state, server id) -> its name, an Arc<str>
    pub guild_name: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Located {
    pub dispatch: u32,
    /// the call in discord's READY code
    pub site: u32,
    pub title: Option<Title>,
}

fn fns_with(code: &[u8], tva: u32, ft: &FunctionTable, needle: &[u8]) -> BTreeSet<u32> {
    memchr::memmem::find_iter(code, needle)
        .filter_map(|i| ft.function_start(tva + i as u32))
        .collect()
}

fn call_target(code: &[u8], tva: u32, i: usize) -> Option<u32> {
    if *code.get(i)? != 0xe8 {
        return None;
    }
    let rel = i32::from_le_bytes(code.get(i + 1..i + 5)?.try_into().ok()?);
    u32::try_from(tva as i64 + i as i64 + 5 + rel as i64).ok()
}

/// lea r8,["READY"] and mov r9d,5 right before the call at `site`
fn passes_ready(pe: &Pe, code: &[u8], tva: u32, site: u32) -> bool {
    const LOOK: usize = 32;
    let Some(i) = site.checked_sub(tva).map(|i| i as usize) else {
        return false;
    };
    let Some(before) = i.checked_sub(LOOK).and_then(|s| code.get(s..i)) else {
        return false;
    };
    let len = memchr::memmem::find(before, &[0x41, 0xb9, 5, 0, 0, 0]).is_some();
    let name = memchr::memmem::find_iter(before, &[0x4c, 0x8d, 0x05]).any(|k| {
        before.get(k + 3..k + 7).is_some_and(|b| {
            let rel = i32::from_le_bytes(b.try_into().unwrap());
            let at = site as i64 - LOOK as i64 + k as i64 + 7 + rel as i64;
            u32::try_from(at)
                .ok()
                .and_then(|r| pe.read_rva(r, READY.len()))
                == Some(READY)
        })
    });
    len && name
}

/// what dispatch compares names against, 8 bytes at a time
const COMPARED: [&[u8]; 6] = [
    b"E_CREATE",
    b"E_UPDATE",
    b"L_UPDATE",
    b"USER_UPD",
    b"R_UPDATE",
    b"MESSAGE_",
];

fn dispatcher(pe: &Pe, ft: &FunctionTable) -> Result<(u32, u32), String> {
    let (tva, code) = switch::text(pe)?;
    let mut left: Option<BTreeSet<u32>> = None;
    for w in COMPARED {
        let fns = fns_with(code, tva, ft, w);
        left = Some(match left {
            None => fns,
            Some(l) => l.intersection(&fns).copied().collect(),
        });
    }
    let candidates = left.unwrap_or_default();
    // mov r9d,5 comes right before the READY call
    let mut found = BTreeSet::new();
    for m in memchr::memmem::find_iter(code, &[0x41, 0xb9, 5, 0, 0, 0]) {
        for i in m + 6..m + 24 {
            let Some(t) = call_target(code, tva, i).filter(|t| candidates.contains(t)) else {
                continue;
            };
            if passes_ready(pe, code, tva, tva + i as u32) {
                found.insert((t, tva + i as u32));
            }
        }
    }
    match found.into_iter().collect::<Vec<_>>().as_slice() {
        [one] => Ok(*one),
        [] => Err("Discord's event dispatcher wasn't found".into()),
        many => Err(format!(
            "{} calls look like Discord's READY; refusing to guess",
            many.len()
        )),
    }
}

/// source locations in the file called `file` ({text ptr, len, line, column} records)
fn locations(pe: &Pe, ptr_base: u64, file: &[u8]) -> HashSet<u32> {
    let mut out = HashSet::new();
    let Some(rdata) = pe.section_by_name(".rdata") else {
        return out;
    };
    let Some(blob) = pe.section_bytes(rdata) else {
        return out;
    };
    let ends: Vec<u64> = find_bytes(pe, file, &[".rdata"])
        .into_iter()
        .map(|f| ptr_base + f.rva as u64 + file.len() as u64)
        .collect();
    let word = |i: usize| u64::from_le_bytes(blob[i..i + 8].try_into().unwrap());
    for i in (0..blob.len().saturating_sub(16)).step_by(8) {
        let p = word(i);
        if ends
            .iter()
            .any(|&e| p < e && e - p < 400 && word(i + 8) == e - p)
        {
            out.insert(rdata.virtual_address + i as u32);
        }
    }
    out
}

/// only reads through rcx, no calls and no writes to memory
fn only_reads_its_argument(pe: &Pe, f: u32) -> bool {
    const PAGE: u64 = 0x118;
    let mut last = f as u64;
    for i in decode(pe, f, 0x100) {
        let memory = (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory);
        let fine = match i.mnemonic() {
            Mnemonic::Ret => {
                if i.ip() >= last {
                    return true;
                }
                true
            }
            Mnemonic::Mov | Mnemonic::Cmp | Mnemonic::Sub | Mnemonic::Xor | Mnemonic::Movzx => {
                i.mnemonic() == Mnemonic::Cmp || i.op0_kind() == OpKind::Register
            }
            Mnemonic::Lea => {
                if i.op0_register().full_register() == Register::RCX {
                    return false;
                }
                continue;
            }
            _ if i.is_jcc_short_or_near() || i.is_jmp_short_or_near() => {
                let to = i.near_branch_target();
                if to <= i.ip() || to > f as u64 + 0x100 {
                    return false;
                }
                last = last.max(to);
                true
            }
            _ => {
                matches!(i.flow_control(), iced_x86::FlowControl::Next)
                    && i.op0_kind() == OpKind::Register
                    && format!("{:?}", i.mnemonic()).starts_with("Cmov")
            }
        };
        let rcx_kept = i.op_count() == 0
            || i.op0_kind() != OpKind::Register
            || i.mnemonic() == Mnemonic::Cmp
            || i.op0_register().full_register() != Register::RCX;
        let read_ok =
            !memory || (i.memory_base() == Register::RCX && i.memory_displacement64() < PAGE);
        if !fine || !rcx_kept || !read_ok {
            return false;
        }
    }
    false
}

fn calls(pe: &Pe, ft: &FunctionTable, f: u32, span: usize) -> BTreeSet<u32> {
    decode(pe, f, span)
        .iter()
        .take_while(|i| {
            u32::try_from(i.ip())
                .ok()
                .and_then(|ip| ft.function_start(ip))
                == Some(f)
        })
        .filter(|i| i.is_call_near())
        .filter_map(|i| u32::try_from(i.near_branch_target()).ok())
        .collect()
}

/// a map lookup handing out one more Arc: hash probing and a lock inc
fn looks_up_an_arc(pe: &Pe, f: u32) -> bool {
    let code = decode(pe, f, 0x150);
    let probes = code.iter().any(|i| i.mnemonic() == Mnemonic::Pcmpeqb);
    let counts = code
        .iter()
        .any(|i| i.mnemonic() == Mnemonic::Inc && i.has_lock_prefix());
    probes && counts
}

fn title(pe: &Pe, ptr_base: u64, ft: &FunctionTable) -> Result<Title, String> {
    let (tva, code) = switch::text(pe)?;
    let places = locations(pe, ptr_base, b"\\ui\\window_title.rs");
    let fns: BTreeSet<u32> = lea_refs(code, tva, &places)
        .into_iter()
        .filter_map(|(site, _)| ft.function_start(site))
        .collect();
    let [outer] = fns.into_iter().collect::<Vec<_>>()[..] else {
        return Err("the window title's code wasn't found".into());
    };
    // lea r9,[location] then the call
    let body = decode(pe, outer, 0x1000);
    let mut build = BTreeSet::new();
    for (n, i) in body.iter().enumerate() {
        let to_r9 = i.code() == Code::Lea_r64_m
            && i.op0_register() == Register::R9
            && i.memory_base() == Register::RIP
            && u32::try_from(i.memory_displacement64()).is_ok_and(|t| places.contains(&t));
        if to_r9 {
            build.extend(
                body[n + 1..]
                    .iter()
                    .take(8)
                    .find(|x| x.is_call_near())
                    .and_then(|x| u32::try_from(x.near_branch_target()).ok()),
            );
        }
    }
    let [build] = build.into_iter().collect::<Vec<_>>()[..] else {
        return Err("the window title's text code wasn't found".into());
    };
    if ft.function_start(build) != Some(build) {
        return Err("the window title's text code doesn't start a function".into());
    }
    // (tag, id) = channel_of(page); parts = text(.., r8 = tag, r9 = id)
    let body = decode(pe, build, 0x1000);
    let mut pairs = BTreeSet::new();
    for (n, i) in body.iter().enumerate() {
        if !i.is_call_near() {
            continue;
        }
        let after = &body[n + 1..(n + 12).min(body.len())];
        let Some(next) = after.iter().position(|x| x.is_call_near()) else {
            continue;
        };
        let moves = |to: Register, from: Register| {
            after[..next].iter().any(|x| {
                x.mnemonic() == Mnemonic::Mov
                    && x.op0_kind() == OpKind::Register
                    && x.op1_kind() == OpKind::Register
                    && x.op0_register() == to
                    && x.op1_register() == from
            })
        };
        if moves(Register::R9, Register::RDX) && moves(Register::R8, Register::RAX) {
            let (Ok(a), Ok(b)) = (
                u32::try_from(i.near_branch_target()),
                u32::try_from(after[next].near_branch_target()),
            ) else {
                continue;
            };
            if only_reads_its_argument(pe, a) {
                pairs.insert((a, b));
            }
        }
    }
    let [(channel_of, parts)] = pairs.into_iter().collect::<Vec<_>>()[..] else {
        return Err("the open page's channel code wasn't found".into());
    };
    let both: Vec<u32> = calls(pe, ft, build, 0x1000)
        .intersection(&calls(pe, ft, parts, 0x1000))
        .copied()
        .filter(|&f| ft.function_start(f) == Some(f) && looks_up_an_arc(pe, f))
        .collect();
    let [guild_name] = both[..] else {
        return Err(format!(
            "{} functions look like Discord's server names",
            both.len()
        ));
    };
    Ok(Title {
        build,
        channel_of,
        guild_name,
    })
}

pub(crate) fn locate(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let (dispatch, site) = dispatcher(pe, &ft)?;
    let title = match title(pe, ptr_base, &ft) {
        Ok(t) => Some(t),
        Err(e) => {
            log::warn!("gateway: can't tell which channel is open: {e}");
            None
        }
    };
    Ok(Located {
        dispatch,
        site,
        title,
    })
}

fn verify(pe: &Pe, l: &Located) -> bool {
    let (Ok((tva, code)), Some(ft)) = (switch::text(pe), FunctionTable::new(pe)) else {
        return false;
    };
    let dispatch_ok = l
        .site
        .checked_sub(tva)
        .and_then(|i| call_target(code, tva, i as usize))
        == Some(l.dispatch)
        && ft.function_start(l.dispatch) == Some(l.dispatch)
        && passes_ready(pe, code, tva, l.site)
        && pe.read_rva(l.dispatch, SPAN).is_some_and(|b| {
            COMPARED
                .iter()
                .all(|w| memchr::memmem::find(b, w).is_some())
        });
    let title_ok = l.title.is_none_or(|t| {
        ft.function_start(t.build) == Some(t.build)
            && ft.function_start(t.guild_name) == Some(t.guild_name)
            && only_reads_its_argument(pe, t.channel_of)
            && looks_up_an_arc(pe, t.guild_name)
            && {
                let c = calls(pe, &ft, t.build, 0x1000);
                c.contains(&t.channel_of) && c.contains(&t.guild_name)
            }
    });
    dispatch_ok && title_ok
}

const CACHE_VERSION: &str = "v1";

fn format(l: &Located) -> String {
    let mut s = format!("{CACHE_VERSION} {:x} {:x}", l.dispatch, l.site);
    if let Some(t) = l.title {
        s += &format!(" {:x} {:x} {:x}", t.build, t.channel_of, t.guild_name);
    }
    s
}

fn parse(s: &str) -> Option<Located> {
    let mut w = s.split_whitespace();
    if w.next()? != CACHE_VERSION {
        return None;
    }
    let n: Vec<u32> = w
        .map(|x| u32::from_str_radix(x, 16).ok())
        .collect::<Option<_>>()?;
    let (dispatch, site, title) = match n[..] {
        [d, s] => (d, s, None),
        [d, s, build, channel_of, guild_name] => (
            d,
            s,
            Some(Title {
                build,
                channel_of,
                guild_name,
            }),
        ),
        _ => return None,
    };
    Some(Located {
        dispatch,
        site,
        title,
    })
}

fn locate_cached(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    switch::cached(
        pe,
        "gateway",
        || locate(pe, ptr_base),
        |l| verify(pe, l),
        parse,
        format,
    )
}

pub(crate) fn warm_up() {
    let Some(module) = crate::image::MainModule::current() else {
        return;
    };
    let Ok(pe) = module.parse() else { return };
    if let Err(e) = locate_cached(&pe, module.base as u64) {
        log::warn!("gateway: {e}");
    }
}

// hooks

static ORIGINAL: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
/// module base + what the title code gives
static TITLE: OnceLock<(usize, Title)> = OnceLock::new();
/// 0 = no channel open (friends, a server without one)
static OPEN: AtomicU64 = AtomicU64::new(0);

/// discord ids from the last ~10 years
pub(crate) fn snowflake(v: u64) -> bool {
    (1 << 50..1 << 63).contains(&v)
}

/// # Safety
/// dispatch's own arguments, on the thread calling it
unsafe extern "win64" fn on_dispatch(
    state: *const u8,
    name: *const u8,
    name_len: usize,
    json: *const u8,
    json_len: usize,
) {
    let _ = std::panic::catch_unwind(|| {
        crate::discord_data::on_discords_thread(state);
        if !(3..=40).contains(&name_len) || !readable(name, name_len) {
            return;
        }
        let name = std::slice::from_raw_parts(name, name_len);
        let Some(name) = std::str::from_utf8(name)
            .ok()
            .and_then(crate::discord_data::watched)
        else {
            return;
        };
        if !(2..=MAX_JSON).contains(&json_len) || !readable(json, json_len) {
            crate::discord_data::unreadable(name);
            return;
        }
        let json: Arc<[u8]> = std::slice::from_raw_parts(json, json_len).into();
        if name == "READY" {
            crate::message_log::on_ready(&json);
            crate::relations::on_ready(&json);
        }
        crate::discord_data::on_event(name, json);
    });
}

/// # Safety
/// `page` is what discord's title code is about to read
unsafe extern "win64" fn on_title(page: *const u8) {
    let _ = std::panic::catch_unwind(|| {
        let Some(&(base, t)) = TITLE.get() else {
            return;
        };
        if !readable(page, 0x118) {
            return;
        }
        let mut out = [0u64; 2];
        cinder_gateway_call_pair(base + t.channel_of as usize, page, 0, &mut out);
        let id = match out {
            [1, id] if snowflake(id) => id,
            _ => 0,
        };
        if OPEN.swap(id, Ordering::SeqCst) != id {
            crate::discord_data::opened(id);
        }
    });
}

// both hooks: save the argument registers, look, restore, on into discord's fn
// frame 0x98: [0,0x20) shadow, 0x20 5th arg, 0x30..0x50 rcx/rdx/r8/r9, 0x50..0x90 xmm0-3
macro_rules! hook {
    ($name:literal, $off:literal, $look:ident, [$($args:literal),*]) => {
        std::arch::global_asm!(
            ".text",
            concat!(".globl ", $name),
            ".p2align 4",
            concat!($name, ":"),
            concat!(".seh_proc ", $name),
            "sub rsp, 0x98",
            ".seh_stackalloc 0x98",
            ".seh_endprologue",
            "mov [rsp + 0x30], rcx",
            "mov [rsp + 0x38], rdx",
            "mov [rsp + 0x40], r8",
            "mov [rsp + 0x48], r9",
            "movaps [rsp + 0x50], xmm0",
            "movaps [rsp + 0x60], xmm1",
            "movaps [rsp + 0x70], xmm2",
            "movaps [rsp + 0x80], xmm3",
            $($args,)*
            "call {look}",
            "mov rcx, [rsp + 0x30]",
            "mov rdx, [rsp + 0x38]",
            "mov r8, [rsp + 0x40]",
            "mov r9, [rsp + 0x48]",
            "movaps xmm0, [rsp + 0x50]",
            "movaps xmm1, [rsp + 0x60]",
            "movaps xmm2, [rsp + 0x70]",
            "movaps xmm3, [rsp + 0x80]",
            "add rsp, 0x98",
            concat!("jmp qword ptr [rip + {orig} + ", $off, "]"),
            ".seh_endproc",
            look = sym $look,
            orig = sym ORIGINAL,
        );
    };
}

hook!(
    "cinder_gateway_dispatch_hook",
    "0",
    on_dispatch,
    [
        // the 6th argument, then the 5th
        "mov rax, [rsp + 0xc8]",
        "mov [rsp + 0x20], rax",
        "mov r9, [rsp + 0xc0]",
        "mov r8, [rsp + 0x48]",
        "mov rdx, [rsp + 0x40]",
        "mov rcx, [rsp + 0x38]"
    ]
);
hook!("cinder_gateway_title_hook", "8", on_title, ["mov rcx, r8"]);

// f(a, b), stores rax, rdx (how rust returns a pair)
std::arch::global_asm!(
    ".text",
    ".globl cinder_gateway_call_pair",
    ".p2align 4",
    "cinder_gateway_call_pair:",
    ".seh_proc cinder_gateway_call_pair",
    "push rbx",
    ".seh_pushreg rbx",
    "sub rsp, 0x20",
    ".seh_stackalloc 0x20",
    ".seh_endprologue",
    "mov rbx, r9",
    "mov rax, rcx",
    "mov rcx, rdx",
    "mov rdx, r8",
    "call rax",
    "mov [rbx], rax",
    "mov [rbx + 8], rdx",
    "add rsp, 0x20",
    "pop rbx",
    "ret",
    ".seh_endproc",
);

unsafe extern "win64" {
    fn cinder_gateway_dispatch_hook();
    fn cinder_gateway_title_hook();
    fn cinder_gateway_call_pair(f: usize, a: *const u8, b: u64, out: *mut [u64; 2]);
}

pub(crate) fn install() -> Result<(), String> {
    INSTALLED
        .get_or_init(|| {
            let module =
                crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
            let pe = module
                .parse()
                .map_err(|e| format!("can't read Discord's image: {e}"))?;
            let t0 = Instant::now();
            let base = module.base as usize;
            let l = locate_cached(&pe, base as u64)?;
            let mut hooks = vec![(l.dispatch, cinder_gateway_dispatch_hook as *const (), 0)];
            if let Some(t) = l.title {
                let _ = TITLE.set((base, t));
                hooks.push((t.build, cinder_gateway_title_hook as *const (), 1));
            }
            crate::discord_data::start()?;
            let mut detours: Vec<(&'static RawDetour, usize)> = Vec::new();
            for (at, to, slot) in hooks {
                let target = base + at as usize;
                let d = unsafe { RawDetour::new(target as *const (), to) }
                    .map_err(|e| format!("can't build the gateway hook: {e}"))?;
                let d: &'static RawDetour = Box::leak(Box::new(d));
                ORIGINAL[slot].store(d.trampoline() as *const () as usize, Ordering::SeqCst);
                detours.push((d, target));
            }
            crate::threads::enable_when_clear(&detours)
                .map_err(|e| format!("gateway hooks: {e}"))?;
            log::info!(
                "gateway: seeing every event{} ({} ms)",
                if l.title.is_some() {
                    " and the open channel"
                } else {
                    ""
                },
                t0.elapsed().as_millis()
            );
            Ok(())
        })
        .clone()
}

pub(crate) fn installed() -> bool {
    matches!(INSTALLED.get(), Some(Ok(())))
}

pub(crate) fn open_channel() -> u64 {
    OPEN.load(Ordering::SeqCst)
}

pub(crate) fn sees_the_open_channel() -> bool {
    TITLE.get().is_some()
}

/// a server's name from discord itself, none if it doesn't know it
///
/// # Safety
/// `state` = dispatch's, inside its call
pub(crate) unsafe fn guild_name(state: *const u8, id: u64) -> Option<String> {
    let &(base, t) = TITLE.get()?;
    if !snowflake(id) || state.is_null() {
        return None;
    }
    let mut out = [0u64; 2];
    cinder_gateway_call_pair(base + t.guild_name as usize, state, id, &mut out);
    let (arc, len) = (out[0] as *const u8, out[1] as usize);
    if arc.is_null()
        || !(arc as usize).is_multiple_of(8)
        || len > MAX_NAME
        || !readable(arc, ARC_HEADER + len)
    {
        return None;
    }
    let text = std::slice::from_raw_parts(arc.add(ARC_HEADER), len);
    let name = std::str::from_utf8(text)
        .ok()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    // hand the count back. discord's map still has its own, if that one just went away
    // the text stays around (16 bytes and a name) instead of being freed twice
    let count = &*(arc as *const AtomicU64);
    let mut n = count.load(Ordering::SeqCst);
    while n > 1 {
        match count.compare_exchange_weak(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(now) => n = now,
        }
    }
    name
}

/// where a stored channel has what
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChannelFields {
    pub map: u32,
    pub entries: Entries,
    pub id: u32,
    pub guild: u32,
    pub name: u32,
    pub kind: u32,
    pub parent: Option<u32>,
    pub position: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredChannel {
    pub id: u64,
    pub guild: u64,
    pub name: String,
    pub kind: u16,
    pub parent: Option<u64>,
    pub position: Option<i32>,
}

/// from the same serializer the channel names come from
pub(crate) fn channel_fields(pe: &Pe, map: u32, entries: Entries) -> Result<ChannelFields, String> {
    let f = crate::message_log::channels::serializer(pe)?;
    let fields = serialized_fields(pe, f, 0x2000);
    // the type is the very end of an entry, so only as many bytes as get read
    let at = |k: &str, size: u32| {
        fields
            .get(k)
            .copied()
            .filter(|o| o + size <= entries.stride)
            .ok_or_else(|| format!("a channel's {k} wasn't found"))
    };
    Ok(ChannelFields {
        map,
        entries,
        id: at("id", 8)?,
        guild: at("guild_id", 16)?,
        name: at("name", 16)?,
        kind: at("type", 2)?,
        parent: at("parent_id", 16).ok(),
        position: crate::message_log::channels::position(pe, &fields)
            .filter(|o| o + 4 <= entries.stride),
    })
}

/// stored bare (Option<NonZero>) or after a tag
fn optional_id(a: u64, b: u64) -> Option<u64> {
    if snowflake(a) {
        Some(a)
    } else {
        (a == 1 && snowflake(b)).then_some(b)
    }
}

/// some of discord's channels, from `from` on. none in the second = that was the last
///
/// # Safety
/// `state` = dispatch's, inside its call
pub(crate) unsafe fn stored_channels(
    f: &ChannelFields,
    state: *const u8,
    from: usize,
    max: usize,
) -> (Vec<StoredChannel>, Option<usize>) {
    let mut out = Vec::new();
    let e = f.entries;
    let reach = (e.ptr.max(e.len) + 8) as usize;
    if state.is_null() || !readable(state, f.map as usize + reach) {
        return (out, None);
    }
    let map = state.add(f.map as usize);
    let array = std::ptr::read_unaligned(map.add(e.ptr as usize) as *const *const u8);
    let count = std::ptr::read_unaligned(map.add(e.len as usize) as *const usize);
    let to = count.min(from.saturating_add(max));
    let stride = e.stride as usize;
    if count > 300_000 || from >= to || !readable(array.add(from * stride), (to - from) * stride) {
        return (out, None);
    }
    for i in from..to {
        let c = array.add(i * stride);
        let word = |o: u32| std::ptr::read_unaligned(c.add(o as usize) as *const u64);
        let id = word(f.id);
        let Some(guild) = optional_id(word(f.guild), word(f.guild + 8)) else {
            continue;
        };
        let (p, len) = (word(f.name) as *const u8, word(f.name + 8) as usize);
        if !snowflake(id) || p.is_null() || len == 0 || len > MAX_NAME {
            continue;
        }
        if !readable(p, ARC_HEADER + len) {
            continue;
        }
        let text = std::slice::from_raw_parts(p.add(ARC_HEADER), len);
        let Ok(name) = std::str::from_utf8(text) else {
            continue;
        };
        out.push(StoredChannel {
            id,
            guild,
            name: name.to_string(),
            kind: std::ptr::read_unaligned(c.add(f.kind as usize) as *const u16),
            parent: f.parent.and_then(|o| optional_id(word(o), word(o + 8))),
            position: f
                .position
                .map(|o| std::ptr::read_unaligned(c.add(o as usize) as *const i32)),
        });
    }
    (out, (to < count).then_some(to))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_round_trip() {
        let mut l = Located {
            dispatch: 0xcd153d0,
            site: 0xcc815a3,
            title: Some(Title {
                build: 1,
                channel_of: 2,
                guild_name: 3,
            }),
        };
        assert_eq!(parse(&format(&l)), Some(l));
        l.title = None;
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(parse("v0 1 2"), None);
        assert_eq!(parse("v1 1 2 3"), None);
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_gateway() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let t0 = Instant::now();
        let l = locate(&pe, pe.image_base).unwrap();
        println!("{l:x?} ({} ms)", t0.elapsed().as_millis());
        let t0 = Instant::now();
        assert!(verify(&pe, &l));
        println!("verify {} ms", t0.elapsed().as_millis());
        assert!(l.title.is_some());
        assert!(!verify(
            &pe,
            &Located {
                dispatch: l.dispatch + 1,
                ..l
            }
        ));
        let entries = Entries {
            ptr: 8,
            len: 16,
            stride: 0xc0,
        };
        let f = channel_fields(&pe, 0, entries).unwrap();
        println!("{f:x?}");
        assert!(f.parent.is_some() && f.position.is_some());
        let all = [
            f.id,
            f.guild,
            f.name,
            f.kind,
            f.parent.unwrap(),
            f.position.unwrap(),
        ];
        assert_eq!(all.iter().collect::<BTreeSet<_>>().len(), all.len());
    }

    /// the helper is run for real on a made up page. its layout isn't known here, so every
    /// slot gets an id and only the result is checked
    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_channel_of() {
        use windows_sys::Win32::System::Memory::{
            VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
        };
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let t = locate(&pe, pe.image_base).unwrap().title.unwrap();
        let code = pe.read_rva(t.channel_of, 0x100).unwrap();
        let mut seen = BTreeSet::new();
        unsafe {
            let m = VirtualAlloc(
                std::ptr::null(),
                0x1000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as *mut u8;
            std::ptr::copy_nonoverlapping(code.as_ptr(), m, code.len());
            for tag in 0..9u64 {
                let mut page = [0u64; 0x118 / 8];
                for (i, w) in page.iter_mut().enumerate() {
                    *w = (1 << 60) + i as u64;
                }
                page[0] = tag;
                let mut out = [0u64; 2];
                cinder_gateway_call_pair(m as usize, page.as_ptr() as *const u8, 0, &mut out);
                println!("page kind {tag}: {:x} {:x}", out[0], out[1]);
                if out[0] == 1 && snowflake(out[1]) {
                    seen.insert(out[1]);
                }
            }
        }
        assert!(!seen.is_empty());
    }

    #[test]
    fn channels_are_read_in_parts() {
        fn arc(s: &str) -> Vec<u8> {
            let mut v = vec![0u8; 16];
            v.extend(s.as_bytes());
            v
        }
        let names = [arc("general"), arc("voice"), arc("dm")];
        let mut entries = vec![0u64; 3 * 16];
        for (i, n) in names.iter().enumerate() {
            let c = &mut entries[i * 16..];
            c[0] = (1 << 60) + i as u64;
            c[1] = if i == 2 { 0 } else { 1 };
            c[2] = 1 << 59;
            c[3] = n.as_ptr() as u64;
            c[4] = n.len() as u64 - 16;
            c[5] = i as u64;
            c[6] = 1;
            c[7] = (1 << 60) + 99;
            c[8] = 7;
        }
        let state = [0u64, 0, entries.as_ptr() as u64, 3, 0];
        let f = ChannelFields {
            map: 8,
            entries: Entries {
                ptr: 8,
                len: 16,
                stride: 128,
            },
            id: 0,
            guild: 8,
            name: 24,
            kind: 40,
            parent: Some(48),
            position: Some(64),
        };
        let state = state.as_ptr() as *const u8;
        let (a, next) = unsafe { stored_channels(&f, state, 0, 1) };
        assert_eq!(a[0].name, "general");
        assert_eq!(a[0].guild, 1 << 59);
        assert_eq!(a[0].parent, Some((1 << 60) + 99));
        assert_eq!(a[0].position, Some(7));
        assert_eq!(next, Some(1));
        let (b, next) = unsafe { stored_channels(&f, state, 1, 10) };
        assert_eq!(b.len(), 1, "the one without a server isn't in there");
        assert_eq!(b[0].kind, 1);
        assert_eq!(next, None);
    }
}
