//! where discord's settings page sits on screen, every frame
//!
//! each gpui view type gets its own copy of the layout code, and that copy names the
//! type in a diagnostic string like
//! gpui::view::ViewElement<gpui::app::entity_map::Entity<...::host::frame::PageArea>>
//! from it: the diag fn -> request_layout (its caller) -> the method table -> the next
//! method, prepaint. prepaint asks for the view's bounds through one shared fn
//! (layout_bounds), which gets hooked, keeping the answer only for these views' calls
//!
//! frames: gpui lays out + prepaints before drawing, so the first layout_bounds call
//! after a draw starts a new frame. bounds only count in the frame they were seen in,
//! that's how it knows the page is on screen at all
//! bounds are logical pixels, the scale factor comes from the field layout_bounds reads

use crate::paths;
use crate::sidebar_rows::call_target;
use cinder_locator::{unwind::FunctionTable, Pe};
use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use retour::RawDetour;
use std::arch::naked_asm;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

pub(crate) const VIEWS: [&str; 4] = [
    "discord_desktop_user_settings::nav::settings::user::host::frame::PageArea",
    "discord_desktop_user_settings::nav::settings::user::host::page_view::PageContent",
    "discord_desktop_user_settings::nav::settings::user::host::page_view::PageScroller",
    "discord_desktop_user_settings::nav::settings::user::host::page_view::SidebarView",
];
/// settings right-hand side
pub(crate) const PAGE_AREA: usize = 0;
pub(crate) const SIDEBAR_VIEW: usize = 3;

pub(crate) const VIEW_NAMES: [&str; 4] = ["PageArea", "PageContent", "PageScroller", "SidebarView"];

fn type_name(view: &str) -> String {
    format!("gpui::view::ViewElement<gpui::app::entity_map::Entity<{view}>>")
}

const SPAN: usize = 0x800;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct View {
    pub diag: u32,
    pub request_layout: u32,
    /// maybe through a jump
    pub slot: u32,
    pub prepaint: u32,
    pub site: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    pub bounds_fn: u32,
    pub scale_offset: u32,
    pub views: Vec<View>,
}

// scanning

fn text<'a>(pe: &Pe<'a>) -> Result<(u32, &'a [u8]), String> {
    let s = pe.section_by_name(".text").ok_or("no .text section")?;
    Ok((
        s.virtual_address,
        pe.section_bytes(s).ok_or("can't read .text")?,
    ))
}

fn lea_refs(code: &[u8], tva: u32, want: &HashSet<u32>) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for i in memchr::memchr_iter(0x8d, code) {
        if i == 0
            || i + 6 > code.len()
            || !matches!(code[i - 1], 0x48 | 0x4c)
            || code[i + 1] & 0xc7 != 0x05
        {
            continue;
        }
        let disp = i32::from_le_bytes(code[i + 2..i + 6].try_into().unwrap());
        let Ok(t) = u32::try_from(tva as i64 + i as i64 + 6 + disp as i64) else {
            continue;
        };
        if want.contains(&t) {
            out.push((tva + i as u32 - 1, t));
        }
    }
    out
}

/// e8 call / e9 jmp landing in `want`: (site, target)
fn branches_to(code: &[u8], tva: u32, opcode: u8, want: &HashSet<u32>) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for i in memchr::memchr_iter(opcode, code) {
        if i + 5 > code.len() {
            continue;
        }
        let rel = i32::from_le_bytes(code[i + 1..i + 5].try_into().unwrap());
        let Ok(t) = u32::try_from(tva as i64 + i as i64 + 5 + rel as i64) else {
            continue;
        };
        if want.contains(&t) {
            out.push((tva + i as u32, t));
        }
    }
    out
}

fn through_jump(pe: &Pe, f: u32) -> u32 {
    match pe.read_rva(f, 5) {
        Some(b) if b[0] == 0xe9 => {
            let rel = i32::from_le_bytes(b[1..5].try_into().unwrap());
            u32::try_from(f as i64 + 5 + rel as i64).unwrap_or(f)
        }
        _ => f,
    }
}

fn read_u64(pe: &Pe, rva: u32) -> Option<u64> {
    Some(u64::from_le_bytes(pe.read_rva(rva, 8)?.try_into().ok()?))
}

/// small methods (no-op drop, getters) have no unwind entry so this is all a
/// neighbour in the table can be checked for
fn code_ptr(pe: &Pe, ptr_base: u64, rva: u32) -> Option<u32> {
    let v = read_u64(pe, rva)?;
    let r = u32::try_from(v.checked_sub(ptr_base)?).ok()?;
    let text = pe.section_by_name(".text")?;
    (text.virtual_address..text.virtual_address + text.virtual_size)
        .contains(&r)
        .then_some(r)
}

fn method_ptr(pe: &Pe, ft: &FunctionTable, ptr_base: u64, rva: u32) -> Option<u32> {
    let target = through_jump(pe, code_ptr(pe, ptr_base, rva)?);
    (ft.function_start(target) == Some(target)).then_some(target)
}

/// is `slot` inside a gpui element method table (drop, size, align, methods)?
/// returns the next slot's fn (prepaint), through a jump if it is one
fn prepaint_after(pe: &Pe, ft: &FunctionTable, ptr_base: u64, slot: u32) -> Option<u32> {
    let size = read_u64(pe, slot.checked_sub(0x18)?)?;
    let align = read_u64(pe, slot - 0x10)?;
    let shaped = (1..=0x10000).contains(&size) && align.is_power_of_two() && align <= 64;
    if !shaped {
        return None;
    }
    code_ptr(pe, ptr_base, slot - 0x20)?;
    code_ptr(pe, ptr_base, slot - 0x08)?;
    code_ptr(pe, ptr_base, slot + 0x10)?;
    method_ptr(pe, ft, ptr_base, slot + 0x08)
}

/// lea rcx,[rbp|rsp+d]; mov rdx,W; mov r8,r64; call T (any order), W = the window
/// (rdx on entry). returns (site, T)
fn bounds_call(pe: &Pe, ft: &FunctionTable, f: u32) -> Option<(u32, u32)> {
    let code = pe.read_rva(f, SPAN)?;
    let mut dec = Decoder::with_ip(64, code, f as u64, DecoderOptions::NONE);
    let mut window: Option<Register> = None;
    let mut last: Vec<Instruction> = Vec::with_capacity(4);
    let mut insn = Instruction::default();
    while dec.can_decode() {
        dec.decode_out(&mut insn);
        let ip = insn.ip() as u32;
        if insn.is_invalid() || ft.function_start(ip) != Some(f) {
            return None;
        }
        let reg = |i: u32| (insn.op_kind(i) == OpKind::Register).then(|| insn.op_register(i));
        if window.is_none() && insn.mnemonic() == Mnemonic::Mov && reg(1) == Some(Register::RDX) {
            window = reg(0).filter(|r| r.is_gpr64());
        }
        if insn.mnemonic() == Mnemonic::Call && insn.op0_kind() == OpKind::NearBranch64 {
            if let (Some(w), [a, b, c]) = (window, last.as_slice()) {
                let three = [a, b, c];
                let out_ptr = three.iter().any(|i| {
                    i.mnemonic() == Mnemonic::Lea
                        && i.op0_register() == Register::RCX
                        && matches!(i.memory_base(), Register::RBP | Register::RSP)
                        && i.memory_index() == Register::None
                });
                let win = three.iter().any(|i| {
                    i.mnemonic() == Mnemonic::Mov
                        && i.op0_register() == Register::RDX
                        && i.op1_kind() == OpKind::Register
                        && i.op1_register() == w
                });
                let id = three.iter().any(|i| {
                    i.mnemonic() == Mnemonic::Mov
                        && i.op0_register() == Register::R8
                        && i.op1_kind() == OpKind::Register
                        && i.op1_register().is_gpr64()
                });
                if out_ptr && win && id {
                    return Some((ip, insn.near_branch64() as u32));
                }
            }
            last.clear();
            continue;
        }
        if last.len() == 3 {
            last.remove(0);
        }
        last.push(insn);
    }
    None
}

/// first movss xmm,[rdx+disp] (scale factor) before rdx changes. returns disp
fn scale_offset(pe: &Pe, f: u32) -> Option<u32> {
    let code = pe.read_rva(f, 0x80)?;
    let mut dec = Decoder::with_ip(64, code, f as u64, DecoderOptions::NONE);
    let mut insn = Instruction::default();
    while dec.can_decode() {
        dec.decode_out(&mut insn);
        if insn.is_invalid()
            || matches!(
                insn.mnemonic(),
                Mnemonic::Ret | Mnemonic::Call | Mnemonic::Jmp
            )
        {
            return None;
        }
        if insn.mnemonic() == Mnemonic::Movss
            && insn.op1_kind() == OpKind::Memory
            && insn.memory_base() == Register::RDX
            && insn.memory_index() == Register::None
        {
            return u32::try_from(insn.memory_displacement64())
                .ok()
                .filter(|&d| d > 0 && d < 0x10_0000);
        }
        if insn.op_count() > 0
            && insn.op0_kind() == OpKind::Register
            && insn.op0_register().full_register() == Register::RDX
        {
            return None;
        }
    }
    None
}

pub(crate) fn locate(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let (bounds_fn, views) = locate_views(pe, ptr_base, &VIEWS, &VIEW_NAMES)?;
    let scale_offset =
        scale_offset(pe, bounds_fn).ok_or("can't find the scale factor in layout_bounds")?;
    Ok(Located {
        bounds_fn,
        scale_offset,
        views,
    })
}

/// each view's methods + bounds call, all to the same fn (returned first)
pub(crate) fn locate_views(
    pe: &Pe,
    ptr_base: u64,
    views: &[&str],
    short: &[&str],
) -> Result<(u32, Vec<View>), String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let (tva, code) = text(pe)?;
    let names: Vec<String> = views.iter().map(|v| type_name(v)).collect();
    let n = views.len();

    // 1. names and every fn that leas one. 2.0.101989 splits a view's code into
    // pieces so there can be a few
    let mut name_of: HashMap<u32, usize> = HashMap::new();
    for (k, name) in names.iter().enumerate() {
        for hit in cinder_locator::scan::find_bytes(pe, name.as_bytes(), &[".rdata"]) {
            name_of.insert(hit.rva, k);
        }
    }
    let want: HashSet<u32> = name_of.keys().copied().collect();
    let mut diag: Vec<HashSet<u32>> = vec![HashSet::new(); n];
    for (site, t) in lea_refs(code, tva, &want) {
        if let Some(f) = ft.function_start(site) {
            diag[name_of[&t]].insert(f);
        }
    }
    for (k, d) in diag.iter().enumerate() {
        if d.is_empty() {
            return Err(format!("{}: no function names it", short[k]));
        }
    }

    // 2. request_layout candidates: anything calling one of those
    let all_diag: HashSet<u32> = diag.iter().flatten().copied().collect();
    let mut callers: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n];
    for (site, t) in branches_to(code, tva, 0xe8, &all_diag) {
        let Some(f) = ft.function_start(site) else {
            continue;
        };
        for (k, d) in diag.iter().enumerate() {
            if d.contains(&t) && !callers[k].contains(&(t, f)) {
                callers[k].push((t, f));
            }
        }
    }

    // 3. method tables holding a candidate, directly or through a jump
    let mut entry_of: HashMap<u32, u32> = HashMap::new();
    for c in callers.iter().flatten() {
        entry_of.insert(c.1, c.1);
    }
    let want: HashSet<u32> = entry_of.keys().copied().collect();
    for (site, t) in branches_to(code, tva, 0xe9, &want) {
        entry_of.insert(site, t);
    }
    let rdata = pe.section_by_name(".rdata").ok_or("no .rdata section")?;
    let rbytes = pe.section_bytes(rdata).ok_or("can't read .rdata")?;
    let mut slots_of: HashMap<u32, Vec<u32>> = HashMap::new();
    let image_size = pe.size_of_image as u64;
    for (j, w) in rbytes.as_chunks::<8>().0.iter().enumerate() {
        let r = u64::from_le_bytes(*w).wrapping_sub(ptr_base);
        if r >= image_size {
            continue;
        }
        if let Some(&f) = entry_of.get(&(r as u32)) {
            slots_of
                .entry(f)
                .or_default()
                .push(rdata.virtual_address + 8 * j as u32);
        }
    }

    // 4. prepaint after the slot + its bounds call. only one chain per view gets this far
    let mut out = Vec::new();
    let mut bounds_fn = None;
    for k in 0..n {
        let mut found: Vec<(u32, u32, u32, u32)> = Vec::new();
        let mut tables = 0;
        for &(d, r) in &callers[k] {
            for &s in slots_of.get(&r).map(Vec::as_slice).unwrap_or_default() {
                tables += 1;
                if let Some(p) = prepaint_after(pe, &ft, ptr_base, s) {
                    found.push((d, r, s, p));
                }
            }
        }
        found.sort_by_key(|f| f.3);
        found.dedup_by_key(|f| f.3);
        let [(d, r, slot, prepaint)] = found.as_slice() else {
            return Err(format!(
                "{}: expected one prepaint, found {} (in {} tables, {} naming functions)",
                short[k],
                found.len(),
                tables,
                diag[k].len()
            ));
        };
        let (site, t) = bounds_call(pe, &ft, *prepaint)
            .ok_or_else(|| format!("{}: no bounds call in prepaint", short[k]))?;
        if bounds_fn.is_some_and(|b| b != t) {
            return Err("the views ask different functions for their bounds".into());
        }
        bounds_fn = Some(t);
        out.push(View {
            diag: *d,
            request_layout: *r,
            slot: *slot,
            prepaint: *prepaint,
            site,
        });
    }
    Ok((bounds_fn.ok_or("no views")?, out))
}

fn verify(pe: &Pe, ptr_base: u64, l: &Located) -> bool {
    l.views.len() == VIEWS.len()
        && scale_offset(pe, l.bounds_fn) == Some(l.scale_offset)
        && views_still_there(pe, ptr_base, l.bounds_fn, &l.views, &VIEWS)
}

pub(crate) fn views_still_there(
    pe: &Pe,
    ptr_base: u64,
    bounds_fn: u32,
    views: &[View],
    names: &[&str],
) -> bool {
    let Some(ft) = FunctionTable::new(pe) else {
        return false;
    };
    let Ok((tva, code)) = text(pe) else {
        return false;
    };
    views.len() == names.len()
        && views.iter().zip(names).all(|(v, name)| {
            let name = type_name(name);
            let names_it = pe.read_rva(v.diag, SPAN).is_some_and(|c| {
                let mut targets = HashSet::new();
                for i in 1..c.len().saturating_sub(6) {
                    if matches!(c[i - 1], 0x48 | 0x4c) && c[i] == 0x8d && c[i + 1] & 0xc7 == 0x05 {
                        let disp = i32::from_le_bytes(c[i + 2..i + 6].try_into().unwrap());
                        if let Ok(t) = u32::try_from(v.diag as i64 + i as i64 + 6 + disp as i64) {
                            targets.insert(t);
                        }
                    }
                }
                targets
                    .iter()
                    .any(|&t| pe.read_rva(t, name.len()) == Some(name.as_bytes()))
            });
            let calls_it = {
                let lo = (v.request_layout - tva) as usize;
                let hi = (lo + SPAN).min(code.len());
                (lo..hi).any(|i| {
                    call_target(code, tva, i) == Some(v.diag)
                        && ft.function_start(tva + i as u32) == Some(v.request_layout)
                })
            };
            let in_table = method_ptr(pe, &ft, ptr_base, v.slot) == Some(v.request_layout)
                && prepaint_after(pe, &ft, ptr_base, v.slot) == Some(v.prepaint);
            names_it
                && calls_it
                && in_table
                && bounds_call(pe, &ft, v.prepaint) == Some((v.site, bounds_fn))
        })
}

fn format(l: &Located) -> String {
    let mut s = format!("{:x} {:x}\n", l.bounds_fn, l.scale_offset);
    for v in &l.views {
        s += &format!(
            "{:x} {:x} {:x} {:x} {:x}\n",
            v.diag, v.request_layout, v.slot, v.prepaint, v.site
        );
    }
    s
}

fn parse(s: &str) -> Option<Located> {
    let mut lines = s.lines();
    let nums = |l: &str| {
        l.split_whitespace()
            .map(|w| u32::from_str_radix(w, 16).ok())
            .collect::<Option<Vec<u32>>>()
    };
    let head = nums(lines.next()?)?;
    let [bounds_fn, scale_offset] = head.as_slice() else {
        return None;
    };
    let views = lines
        .map(|l| match nums(l)?.as_slice() {
            &[diag, request_layout, slot, prepaint, site] => Some(View {
                diag,
                request_layout,
                slot,
                prepaint,
                site,
            }),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Located {
        bounds_fn: *bounds_fn,
        scale_offset: *scale_offset,
        views,
    })
}

pub(crate) fn locate_cached(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let cache = pe
        .build_id()
        .and_then(|b| paths::root().map(|r| r.join("cache").join(format!("page-area-{b}.txt"))));
    if let Some(path) = &cache {
        if let Some(l) = std::fs::read_to_string(path)
            .ok()
            .as_deref()
            .and_then(parse)
        {
            if verify(pe, ptr_base, &l) {
                return Ok(l);
            }
        }
    }
    let l = locate(pe, ptr_base)?;
    if let Some(path) = &cache {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format(&l));
    }
    Ok(l)
}

// hook

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static RETURNS: [AtomicU64; 4] = [const { AtomicU64::new(u64::MAX) }; 4];
/// set when discord starts drawing, the next bounds call clears it and starts a frame
static DRAWING: AtomicBool = AtomicBool::new(false);
static FRAME: AtomicU64 = AtomicU64::new(1);
static SCALE_OFFSET: AtomicUsize = AtomicUsize::new(0);
static SEEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static BOUNDS: [[AtomicU32; 4]; 4] = [const { [const { AtomicU32::new(0) }; 4] }; 4];
static SCALE: AtomicU32 = AtomicU32::new(0);
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
/// every other call goes through other() too (for anchors)
static OTHERS: AtomicBool = AtomicBool::new(false);
/// discord's ui thread is the only one laying out
static LAST_RET: AtomicU64 = AtomicU64::new(0);
static LAST_SP: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn set_others(on: bool) {
    OTHERS.store(on, Ordering::SeqCst);
}

pub(crate) fn install_alone() -> Result<(), String> {
    if let Some(r) = INSTALLED.get() {
        return r.clone();
    }
    let module = crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
    let pe = module
        .parse()
        .map_err(|e| format!("can't read Discord's image: {e}"))?;
    let l = locate_cached(&pe, module.base as u64)?;
    install(module.base as usize, &l)
}

pub(crate) fn frame() -> u64 {
    FRAME.load(Ordering::Relaxed)
}

/// # Safety
/// `window` is the one layout_bounds got called with
pub(crate) unsafe fn scale_of(window: *const u8) -> f32 {
    let off = SCALE_OFFSET.load(Ordering::Relaxed);
    if window.is_null() || off == 0 {
        return 0.0;
    }
    std::ptr::read_unaligned(window.add(off) as *const f32)
}

/// fine while discord runs, written with every other thread outside the patched bytes
pub(crate) fn install(module_base: usize, l: &Located) -> Result<(), String> {
    INSTALLED
        .get_or_init(|| install_once(module_base, l))
        .clone()
}

fn install_once(module_base: usize, l: &Located) -> Result<(), String> {
    for (slot, v) in RETURNS.iter().zip(&l.views) {
        slot.store((module_base + v.site as usize + 5) as u64, Ordering::SeqCst);
    }
    SCALE_OFFSET.store(l.scale_offset as usize, Ordering::SeqCst);
    let target = module_base + l.bounds_fn as usize;
    let detour = unsafe { RawDetour::new(target as *const (), shim as *const ()) }
        .map_err(|e| format!("can't build the bounds hook: {e}"))?;
    let detour: &'static RawDetour = Box::leak(Box::new(detour));
    ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
    // runs thousands of times a frame, only patch while nobody's inside it
    crate::threads::enable_when_clear(&[(detour, target)]).map_err(|e| format!("bounds hook: {e}"))
}

/// rcx = out, rdx = window, r8 = layout id. starts a frame if one just got drawn,
/// the views' calls go to tracked(), everything else straight to discord untouched
#[unsafe(naked)]
unsafe extern "win64" fn shim() {
    naked_asm!(
        "cmp byte ptr [rip + {drawing}], 0",
        "je 2f",
        "mov byte ptr [rip + {drawing}], 0",
        "lock inc qword ptr [rip + {frame}]",
        "2:",
        "mov rax, qword ptr [rsp]",
        "cmp rax, qword ptr [rip + {rets}]",
        "je 10f",
        "cmp rax, qword ptr [rip + {rets} + 8]",
        "je 11f",
        "cmp rax, qword ptr [rip + {rets} + 16]",
        "je 12f",
        "cmp rax, qword ptr [rip + {rets} + 24]",
        "je 13f",
        "cmp byte ptr [rip + {others}], 0",
        "je 4f",
        "mov qword ptr [rip + {last}], rax",
        "mov qword ptr [rip + {sp}], rsp",
        "jmp {other}",
        "4:",
        "jmp qword ptr [rip + {orig}]",
        "10:",
        "jmp {t0}",
        "11:",
        "jmp {t1}",
        "12:",
        "jmp {t2}",
        "13:",
        "jmp {t3}",
        drawing = sym DRAWING,
        frame = sym FRAME,
        rets = sym RETURNS,
        orig = sym ORIGINAL,
        t0 = sym tracked0,
        t1 = sym tracked1,
        t2 = sym tracked2,
        t3 = sym tracked3,
        others = sym OTHERS,
        last = sym LAST_RET,
        sp = sym LAST_SP,
        other = sym other,
    )
}

unsafe extern "win64" fn other(
    out: *mut [f32; 4],
    window: *const u8,
    id: u64,
    a4: u64,
) -> *mut [f32; 4] {
    let original: BoundsFn = std::mem::transmute(ORIGINAL.load(Ordering::Relaxed));
    let ret = LAST_RET.load(Ordering::Relaxed);
    let sp = LAST_SP.load(Ordering::Relaxed);
    let r = original(out, window, id, a4);
    if !out.is_null() {
        let b = *out;
        let shorter = std::panic::catch_unwind(|| {
            crate::anchors::note(ret, b, window);
            crate::dock::note(b, window, sp)
        });
        if let Ok(Some(h)) = shorter {
            (*out)[3] = h;
        }
    }
    r
}

type BoundsFn = unsafe extern "win64" fn(*mut [f32; 4], *const u8, u64, u64) -> *mut [f32; 4];

unsafe extern "win64" fn tracked0(
    out: *mut [f32; 4],
    window: *const u8,
    id: u64,
    a4: u64,
) -> *mut [f32; 4] {
    tracked(0, out, window, id, a4)
}
unsafe extern "win64" fn tracked1(
    out: *mut [f32; 4],
    window: *const u8,
    id: u64,
    a4: u64,
) -> *mut [f32; 4] {
    tracked(1, out, window, id, a4)
}
unsafe extern "win64" fn tracked2(
    out: *mut [f32; 4],
    window: *const u8,
    id: u64,
    a4: u64,
) -> *mut [f32; 4] {
    tracked(2, out, window, id, a4)
}
unsafe extern "win64" fn tracked3(
    out: *mut [f32; 4],
    window: *const u8,
    id: u64,
    a4: u64,
) -> *mut [f32; 4] {
    tracked(3, out, window, id, a4)
}

/// only atomic stores, no alloc, no locks, can't panic
#[inline(always)]
unsafe fn tracked(
    k: usize,
    out: *mut [f32; 4],
    window: *const u8,
    id: u64,
    a4: u64,
) -> *mut [f32; 4] {
    let original: BoundsFn = std::mem::transmute(ORIGINAL.load(Ordering::Relaxed));
    let r = original(out, window, id, a4);
    if !out.is_null() {
        let b = *out;
        for (slot, v) in BOUNDS[k].iter().zip(b) {
            slot.store(v.to_bits(), Ordering::Relaxed);
        }
        let off = SCALE_OFFSET.load(Ordering::Relaxed);
        if !window.is_null() && off != 0 {
            let s = std::ptr::read_unaligned(window.add(off) as *const f32);
            SCALE.store(s.to_bits(), Ordering::Relaxed);
        }
        SEEN[k].store(FRAME.load(Ordering::Relaxed), Ordering::Release);
    }
    r
}

pub(crate) fn drawing() {
    DRAWING.store(true, Ordering::Relaxed);
    if OTHERS.load(Ordering::Relaxed) {
        crate::anchors::frame_drawn();
        crate::dock::frame_drawn();
    }
}

/// x, y, w, h in logical pixels
pub(crate) type Bounds = [f32; 4];

/// discord caches views: an unchanged one isn't laid out again and its last picture
/// gets reused, so a view missing from `views` can still be on screen where `last` says
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Frame {
    pub views: [Option<Bounds>; 4],
    pub last: [Option<Bounds>; 4],
    pub scale: f32,
    pub id: u64,
}

pub(crate) fn current() -> Frame {
    let now = FRAME.load(Ordering::Relaxed);
    let mut f = Frame {
        scale: f32::from_bits(SCALE.load(Ordering::Relaxed)),
        id: now,
        ..Default::default()
    };
    for k in 0..VIEWS.len() {
        let seen = SEEN[k].load(Ordering::Acquire);
        if seen == 0 {
            continue;
        }
        let b: Bounds =
            std::array::from_fn(|i| f32::from_bits(BOUNDS[k][i].load(Ordering::Relaxed)));
        f.last[k] = Some(b);
        if seen == now {
            f.views[k] = Some(b);
        }
    }
    f
}

/// tests touching the shared state / hooks take turns
#[cfg(test)]
pub(crate) static TEST_STATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn set_for_test(views: [Option<Bounds>; 4], scale: f32) {
    let now = FRAME.load(Ordering::SeqCst);
    for (k, v) in views.iter().enumerate() {
        match v {
            Some(b) => {
                for (slot, x) in BOUNDS[k].iter().zip(b) {
                    slot.store(x.to_bits(), Ordering::SeqCst);
                }
                SEEN[k].store(now, Ordering::SeqCst);
            }
            None => SEEN[k].store(0, Ordering::SeqCst),
        }
    }
    SCALE.store(scale.to_bits(), Ordering::SeqCst);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use cinder_locator::Backing;

    #[test]
    fn scale_read_decodes() {
        let code = [0xf3, 0x0f, 0x10, 0x9a, 0x30, 0x41, 0x00, 0x00, 0xc3];
        let mut dec = Decoder::with_ip(64, &code, 0, DecoderOptions::NONE);
        let i = dec.decode();
        assert_eq!(i.mnemonic(), Mnemonic::Movss);
        assert_eq!(i.memory_base(), Register::RDX);
        assert_eq!(i.memory_displacement64(), 0x4130);
    }

    #[test]
    fn cache_round_trip() {
        let l = Located {
            bounds_fn: 0x9bbebd0,
            scale_offset: 0x4130,
            views: (0..4)
                .map(|k| View {
                    diag: k,
                    request_layout: 10 + k,
                    slot: 20 + k,
                    prepaint: 30 + k,
                    site: 40 + k,
                })
                .collect(),
        };
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(parse("zz\n"), None);
    }

    #[test]
    fn frames_count_views_only_when_laid_out() {
        let _turn = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        set_for_test([Some([1.0, 2.0, 3.0, 4.0]), None, None, None], 1.5);
        let f = current();
        assert_eq!(f.views[PAGE_AREA], Some([1.0, 2.0, 3.0, 4.0]));
        assert_eq!(f.views[1], None, "PageContent wasn't laid out");
        assert_eq!(f.last[PAGE_AREA], f.views[PAGE_AREA]);
        assert_eq!(f.scale, 1.5);
    }

    /// end to end on machine code made here: fake layout_bounds + a fake prepaint calling it
    #[test]
    fn hook_tracks_the_views_calls_and_frames() {
        use windows_sys::Win32::System::Memory::{
            VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
        };
        let _turn = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        const P: usize = 0x100;
        let t: [u8; 41] = [
            0x56, 0x48, 0x83, 0xec, 0x20, //
            0xc7, 0x01, 0x00, 0x00, 0x80, 0x3f, //
            0xc7, 0x41, 0x04, 0x00, 0x00, 0x00, 0x40, //
            0xc7, 0x41, 0x08, 0x00, 0x00, 0x40, 0x40, //
            0xc7, 0x41, 0x0c, 0x00, 0x00, 0x80, 0x40, //
            0x48, 0x89, 0xc8, 0x48, 0x83, 0xc4, 0x20, 0x5e, 0xc3,
        ];
        let rel = (0i64 - (P as i64 + 9)) as i32;
        let mut p = vec![0x48, 0x83, 0xec, 0x28, 0xe8];
        p.extend_from_slice(&rel.to_le_bytes());
        p.extend_from_slice(&[0x48, 0x83, 0xc4, 0x28, 0xc3]);
        let base = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                0x1000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        } as usize;
        assert_ne!(base, 0);
        unsafe {
            std::ptr::copy_nonoverlapping(t.as_ptr(), base as *mut u8, t.len());
            std::ptr::copy_nonoverlapping(p.as_ptr(), (base + P) as *mut u8, p.len());
        }
        let never = 0x800; // the other views' calls never happen here
        let views = (0..4)
            .map(|k| View {
                diag: 0,
                request_layout: 0,
                slot: 0,
                prepaint: P as u32,
                site: if k == 0 { P as u32 + 4 } else { never },
            })
            .collect();
        let l = Located {
            bounds_fn: 0,
            scale_offset: 0x10,
            views,
        };
        install(base, &l).unwrap();

        type F = unsafe extern "win64" fn(*mut [f32; 4], *const u8, u64) -> *mut [f32; 4];
        let bounds: F = unsafe { std::mem::transmute(base) };
        let prepaint: F = unsafe { std::mem::transmute(base + P) };
        let mut window = [0u8; 0x20];
        window[0x10..0x14].copy_from_slice(&1.25f32.to_le_bytes());
        let mut out = [0f32; 4];

        drawing();
        unsafe { bounds(&mut out, window.as_ptr(), 1) };
        assert_eq!(
            unsafe { prepaint(&mut out, window.as_ptr(), 2) },
            &mut out as *mut _
        );
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0], "Discord's answer passes through");
        let f = current();
        assert_eq!(f.views[PAGE_AREA], Some([1.0, 2.0, 3.0, 4.0]));
        assert_eq!(f.scale, 1.25);
        assert_eq!(f.views[1], None);

        drawing();
        out = [0.0; 4];
        unsafe { bounds(&mut out, window.as_ptr(), 3) };
        assert_eq!(
            out,
            [1.0, 2.0, 3.0, 4.0],
            "untracked calls pass through too"
        );
        assert_eq!(current().views[PAGE_AREA], None);
        assert_eq!(
            current().last[PAGE_AREA],
            Some([1.0, 2.0, 3.0, 4.0]),
            "still known"
        );

        for others in [false, true] {
            set_others(others);
            drawing();
            unsafe { bounds(&mut out, window.as_ptr(), 3) };
            unsafe { prepaint(&mut out, window.as_ptr(), 4) };
            assert_eq!(current().views[PAGE_AREA], Some([1.0, 2.0, 3.0, 4.0]));
        }
        set_others(false);
    }

    pub(crate) fn mapped(file: &[u8]) -> Vec<u8> {
        let on_disk = Pe::parse(file, Backing::File).unwrap();
        let mut img = vec![0u8; on_disk.size_of_image as usize];
        let headers = on_disk.size_of_headers as usize;
        img[..headers].copy_from_slice(&file[..headers]);
        for s in &on_disk.sections {
            let n = s.raw_size.min(s.virtual_size) as usize;
            let (src, dst) = (s.raw_pointer as usize, s.virtual_address as usize);
            img[dst..dst + n].copy_from_slice(&file[src..src + n]);
        }
        img
    }

    #[test]
    #[ignore]
    fn real_page_area() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, Backing::Mapped).unwrap();
        let t0 = std::time::Instant::now();
        let l = locate(&pe, pe.image_base).unwrap();
        let took = t0.elapsed();
        println!(
            "bounds fn {:x}, scale at +{:#x} ({} ms)",
            l.bounds_fn,
            l.scale_offset,
            took.as_millis()
        );
        for (v, n) in l.views.iter().zip(VIEW_NAMES) {
            println!(
                "  {n}: diag {:x}, request_layout {:x}, slot {:x}, prepaint {:x}, call {:x}",
                v.diag, v.request_layout, v.slot, v.prepaint, v.site
            );
        }
        let t0 = std::time::Instant::now();
        assert!(verify(&pe, pe.image_base, &l));
        println!("verify: {} us", t0.elapsed().as_micros());
    }
}
