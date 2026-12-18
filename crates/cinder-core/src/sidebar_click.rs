//! Clicks on Cinder's rows in Discord's settings sidebar.
//!
//! The sidebar hands each row a click closure that captures the row's page,
//! and the row builder boxes it as a `dyn Fn` with a vtable. That closure
//! type's call method is hooked; the check is a few instructions of assembly.
//!
//! - In-page mode ([`IN_PAGE`], set once Cinder can draw inside Discord's
//!   settings): every click goes to Discord, so it switches pages and
//!   highlights the row itself. The hook only notes which of Cinder's rows is
//!   showing, if any ([`SHOWN_ROW`]); Cinder draws its page over Discord's.
//! - Otherwise a click on one of Cinder's rows opens Cinder's window on that
//!   page instead, and Discord's handler is skipped.
//!
//! Found at runtime from the sidebar function and its label calls
//! ([`crate::sidebar_rows`]): the row builder is the call after a label call
//! that boxes a closure, and the page's offset inside the closure is where the
//! sidebar stores the row's page, checked against where the call method reads.

use crate::sidebar_rows::{self, call_target, ROWS};
use crate::ui::{self, Page};
use cinder_locator::{unwind::FunctionTable, Pe};
use retour::RawDetour;
use std::arch::naked_asm;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

/// How far after a label call the row builder call is looked for.
const AFTER_LABEL: u32 = 0x200;
/// How much of the row builder is searched for the boxing.
const BUILDER_SPAN: usize = 0x200;
/// How much of the call method is searched for its reads of the closure.
const CALL_HEAD: usize = 0x100;

/// What each of Cinder's rows opens, in [`ROWS`] order.
const TARGETS: [Page; 2] = [Page::Plugins, Page::Themes];
const _: () = assert!(TARGETS.len() == ROWS.len());

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    /// The click closure's call method.
    pub call: u32,
    /// Where the closure keeps the row's page.
    pub page_offset: u8,
}

/// A `dyn` vtable stored by `f`: `lea rax, [rip+V]` then `mov [reg+disp8], rax`.
/// Returns the vtable's (size, call method) if it looks like a closure's:
/// drop, size, align, then three methods.
fn boxed_closure(pe: &Pe, ft: &FunctionTable, ptr_base: u64, f: u32) -> Option<(u64, u32)> {
    let code = pe.read_rva(f, BUILDER_SPAN)?;
    let fn_rva = |p: u64| -> Option<u32> {
        let r = u32::try_from(p.checked_sub(ptr_base)?).ok()?;
        (ft.function_start(r) == Some(r)).then_some(r)
    };
    let mut found = Vec::new();
    for i in 0..code.len().saturating_sub(11) {
        let lea_rax_rip = code[i..i + 3] == [0x48, 0x8d, 0x05];
        let store = &code[i + 7..i + 11];
        // mov [r64 + disp8], rax (REX.W, REX.B optional; no SIB, no rbp base)
        let mov = matches!(store[0], 0x48 | 0x49)
            && store[1] == 0x89
            && store[2] >> 6 == 1
            && store[2] & 0x38 == 0
            && store[2] & 7 != 4;
        if !lea_rax_rip || !mov || ft.function_start(f + i as u32) != Some(f) {
            continue;
        }
        let disp = i32::from_le_bytes(code[i + 3..i + 7].try_into().unwrap());
        let Ok(v) = u32::try_from(f as i64 + i as i64 + 7 + disp as i64) else {
            continue;
        };
        let Some(words) = pe.read_rva(v, 48) else {
            continue;
        };
        let w = |k: usize| u64::from_le_bytes(words[k * 8..k * 8 + 8].try_into().unwrap());
        let (size, align) = (w(1), w(2));
        let shaped = (1..=0x1000).contains(&size)
            && align.is_power_of_two()
            && align <= 64
            && size % align == 0;
        if !shaped || fn_rva(w(0)).is_none() || fn_rva(w(3)).is_none() || fn_rva(w(5)).is_none() {
            continue;
        }
        if let Some(call) = fn_rva(w(4)) {
            found.push((size, call));
        }
    }
    match found.as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

/// `disp8` of each `lea r64, [reg+disp8]` (not rsp/rbp-based) and each byte
/// load `mov r8, [reg+disp8]` / `movzx r32, byte [reg+disp8]` in `code`:
/// the closure fields the call method touches.
fn field_offsets(code: &[u8]) -> Vec<u8> {
    let modrm_ok = |rex_b: bool, m: u8| m >> 6 == 1 && m & 7 != 4 && (m & 7 != 5 || rex_b);
    let mut out = Vec::new();
    for i in 0..code.len().saturating_sub(4) {
        let (rex, rest) = match code[i] {
            r @ 0x40..=0x4f => (r, &code[i + 1..]),
            _ => (0, &code[i..]),
        };
        let rex_b = rex & 1 != 0;
        match rest {
            [0x8d, m, d, ..] if rex & 8 != 0 && modrm_ok(rex_b, *m) => out.push(*d),
            [0x8a, m, d, ..] if modrm_ok(rex_b, *m) => out.push(*d),
            [0x0f, 0xb6, m, d, ..] if modrm_ok(rex_b, *m) => out.push(*d),
            _ => {}
        }
    }
    out
}

/// In the sidebar's code between `lo` and `hi` (offsets into `code`): offsets
/// `Q - B` where the page is copied into `[rbp+Q]` (a byte load
/// `mov r8, [rbp+P]` directly followed by `mov [rbp+Q], r8` with the same
/// register: `al` in 2.0.101321, `bl` in 2.0.101652) and the closure starts
/// at `rbp+B`, at or before it: some `lea r64, [rbp+B]`, or `rbp` itself
/// (`B = 0`) when the code passes `rbp` as the closure (`mov r64, rbp`).
fn page_store_offsets(code: &[u8], lo: usize, hi: usize) -> Vec<i64> {
    // `[rbp+disp]` after an opcode: (disp, reg field, length of modrm+disp).
    let rbp_disp = |b: &[u8]| -> Option<(i64, u8, usize)> {
        let m = *b.first()?;
        if m & 7 != 5 {
            return None;
        }
        let reg = (m >> 3) & 7;
        match m >> 6 {
            1 => Some((*b.get(1)? as i8 as i64, reg, 2)),
            2 => Some((
                i32::from_le_bytes(b.get(1..5)?.try_into().ok()?) as i64,
                reg,
                5,
            )),
            _ => None,
        }
    };
    // An optional REX prefix for a byte register (no W, no B so the base
    // stays rbp): (prefix, its length).
    let rex = |b: &[u8]| -> (u8, usize) {
        match b.first() {
            Some(&r @ 0x40..=0x47) if r & 1 == 0 => (r, 1),
            _ => (0, 0),
        }
    };
    let mut stores = Vec::new();
    let mut bases = Vec::new();
    for i in lo..hi {
        let b = &code[i..];
        // mov r8, [rbp+P]; mov [rbp+Q], r8 (the same register)
        let (r1, n1) = rex(b);
        if b.get(n1) == Some(&0x8a) {
            if let Some((_, reg1, n)) = rbp_disp(&b[n1 + 1..]) {
                let next = &b[n1 + 1 + n..];
                let (r2, n2) = rex(next);
                if r1 == r2 && next.get(n2) == Some(&0x88) {
                    if let Some((q, reg2, _)) = rbp_disp(&next[n2 + 1..]) {
                        if reg1 == reg2 {
                            stores.push(q);
                        }
                    }
                }
            }
        }
        // lea r64, [rbp+B] (REX.W, REX.B clear so the base is rbp)
        if matches!(b[0], 0x48 | 0x4c) && b.get(1) == Some(&0x8d) {
            if let Some((base, _, _)) = rbp_disp(&b[2..]) {
                bases.push(base);
            }
        }
        // mov r64, rbp: `89 /r` with rbp as the source, or `8b /r` with rbp
        // as the r/m operand.
        let mov_from_rbp = match b {
            [0x48 | 0x49, 0x89, m, ..] => m >> 6 == 3 && (m >> 3) & 7 == 5,
            [0x48 | 0x4c, 0x8b, m, ..] => m >> 6 == 3 && m & 7 == 5,
            _ => false,
        };
        if mov_from_rbp {
            bases.push(0);
        }
    }
    let mut out: Vec<i64> = stores
        .iter()
        .flat_map(|q| bases.iter().map(move |b| q - b))
        .filter(|&o| o >= 0)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Find the click closure's call method from the sidebar function.
pub(crate) fn locate(
    pe: &Pe,
    ptr_base: u64,
    sidebar: u32,
    rows: &sidebar_rows::Located,
) -> Result<Located, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let text = pe.section_by_name(".text").ok_or("no .text section")?;
    let tva = text.virtual_address;
    let code = pe.section_bytes(text).ok_or("can't read .text")?;
    let mut returns = rows.returns.clone();
    returns.sort_unstable();

    // Row builder calls: (call site, the label return before it, size, call method).
    let mut builders: Vec<(u32, u32, u64, u32)> = Vec::new();
    for &ret in &returns {
        let lo = (ret - tva) as usize;
        let hi = (lo + AFTER_LABEL as usize).min(code.len());
        for i in memchr::memchr_iter(0xe8, &code[lo..hi]).map(|j| lo + j) {
            let site = tva + i as u32;
            let Some(t) = call_target(code, tva, i) else {
                continue;
            };
            if ft.function_start(site) != Some(sidebar) || ft.function_start(t) != Some(t) {
                continue;
            }
            if let Some((size, call)) = boxed_closure(pe, &ft, ptr_base, t) {
                builders.push((site, ret, size, call));
            }
        }
    }
    // Keep each site once, with the label call nearest before it.
    builders.sort_unstable_by_key(|&(site, ret, ..)| (site, std::cmp::Reverse(ret)));
    builders.dedup_by_key(|b| b.0);

    let mut found: Vec<Located> = Vec::new();
    for &(site, ret, size, call) in &builders {
        let stored = page_store_offsets(code, (ret - tva) as usize, (site - tva) as usize);
        let read = field_offsets(
            pe.read_rva(call, CALL_HEAD)
                .ok_or("can't read the click handler")?,
        );
        let both: Vec<u8> = stored
            .into_iter()
            .filter(|&o| o < size as i64)
            .filter_map(|o| u8::try_from(o).ok())
            .filter(|o| read.contains(o))
            .collect();
        if let [page_offset] = both.as_slice() {
            found.push(Located {
                call,
                page_offset: *page_offset,
            });
        }
    }
    found.dedup();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(format!(
            "expected one sidebar click handler, found {} (of {} boxed closures)",
            found.len(),
            builders.len()
        )),
    }
}

// ------------------------------------------------------------------ hook ---

/// Discord's call method, past our hook.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// Where the closure keeps its page.
static PAGE_OFFSET: AtomicUsize = AtomicUsize::new(0);
/// Our rows' pages, in [`ROWS`] order (`u8::MAX` = unset; real pages are < 64).
pub(crate) static PAGES: [AtomicU8; 2] = [AtomicU8::new(u8::MAX), AtomicU8::new(u8::MAX)];
const _: () = assert!(PAGES.len() == ROWS.len());

/// Cinder draws its pages inside Discord's settings: let clicks through.
pub(crate) static IN_PAGE: AtomicBool = AtomicBool::new(false);
/// No Cinder row is showing.
pub(crate) const NO_ROW: u8 = u8::MAX;
/// The Cinder row last clicked ([`ROWS`] index), or [`NO_ROW`] after a click
/// on any other row. The overlay clears it when the settings close.
pub(crate) static SHOWN_ROW: AtomicU8 = AtomicU8::new(NO_ROW);

/// The page Cinder shows for a row.
pub(crate) fn target(row: u8) -> Option<Page> {
    TARGETS.get(row as usize).copied()
}

/// Install the click hook. Runs from `DllMain`, before any of Discord's code
/// (see `sidebar_hook::install`).
pub(crate) fn install(module_base: usize, l: &Located, pages: &[u8]) -> Result<(), String> {
    if pages.len() != PAGES.len() || pages.contains(&u8::MAX) {
        return Err("wrong pages for Cinder's rows".into());
    }
    for (slot, &p) in PAGES.iter().zip(pages) {
        slot.store(p, Ordering::SeqCst);
    }
    PAGE_OFFSET.store(l.page_offset as usize, Ordering::SeqCst);

    let target = module_base + l.call as usize;
    let detour = unsafe { RawDetour::new(target as *const (), shim as *const ()) }
        .map_err(|e| format!("can't build the click hook: {e}"))?;
    let detour: &'static RawDetour = Box::leak(Box::new(detour));
    ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
    unsafe { detour.enable() }.map_err(|e| format!("can't enable the click hook: {e}"))?;
    Ok(())
}

/// Entry from Discord, `rcx` = the closure. Notes which Cinder row (if any)
/// was clicked, then goes to Discord's code with every argument register as
/// it came, except for a Cinder row outside in-page mode: that goes to
/// [`clicked`].
#[unsafe(naked)]
unsafe extern "win64" fn shim() {
    naked_asm!(
        "mov rax, qword ptr [rip + {off}]",
        "movzx eax, byte ptr [rcx + rax]",
        "cmp al, byte ptr [rip + {pages}]",
        "je 2f",
        "cmp al, byte ptr [rip + {pages} + 1]",
        "je 3f",
        "mov byte ptr [rip + {shown}], {none}",
        "jmp qword ptr [rip + {orig}]",
        "2:",
        "mov byte ptr [rip + {shown}], 0",
        "jmp 4f",
        "3:",
        "mov byte ptr [rip + {shown}], 1",
        "4:",
        "cmp byte ptr [rip + {in_page}], 0",
        "je 5f",
        "jmp qword ptr [rip + {orig}]",
        "5:",
        "jmp {clicked}",
        off = sym PAGE_OFFSET,
        pages = sym PAGES,
        shown = sym SHOWN_ROW,
        none = const NO_ROW,
        in_page = sym IN_PAGE,
        orig = sym ORIGINAL,
        clicked = sym clicked,
    )
}

/// A click on one of Cinder's rows: open Cinder's window there. Two atomic
/// stores (see [`ui::request_open`]); no allocation, no locks, can't panic.
unsafe extern "win64" fn clicked(closure: *const u8) {
    let page = *closure.add(PAGE_OFFSET.load(Ordering::Relaxed));
    if let Some(row) = PAGES.iter().position(|p| p.load(Ordering::Relaxed) == page) {
        ui::request_open(TARGETS[row]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cinder_locator::Backing;

    #[test]
    fn closure_field_reads_are_found() {
        // lea rdx,[rcx+38h]; lea r14,[rbx+58h]; lea rcx,[rbp-20h]; movzx eax,byte [rcx+10h]
        let code = [
            0x48, 0x8d, 0x51, 0x38, 0x4c, 0x8d, 0x73, 0x58, 0x48, 0x8d, 0x4d, 0xe0, 0x0f, 0xb6,
            0x41, 0x10, 0x90, 0x90, 0x90, 0x90,
        ];
        let got = field_offsets(&code);
        assert!(got.contains(&0x38) && got.contains(&0x58) && got.contains(&0x10));
        assert!(
            !got.contains(&0xe0),
            "rbp-based leas are locals, not closure fields"
        );
    }

    /// 2.0.101652: the page goes through `bl`, and the closure is `rbp`
    /// itself (`mov rax, rbp`).
    #[test]
    fn page_stores_through_other_registers_and_rbp_itself() {
        let code = [
            0x48, 0x8d, 0x5d, 0x38, // lea rbx, [rbp+38h]
            0x8a, 0x9d, 0xff, 0x19, 0x00, 0x00, // mov bl, [rbp+19FFh]
            0x88, 0x5d, 0x58, // mov [rbp+58h], bl
            0x48, 0x89, 0xe8, // mov rax, rbp
        ];
        assert_eq!(page_store_offsets(&code, 0, code.len()), vec![0x20, 0x58]);
        // A load into one register and a store from another is no copy.
        let code = [
            0x8a, 0x9d, 0xff, 0x19, 0, 0, 0x88, 0x45, 0x58, 0x48, 0x89, 0xe8,
        ];
        assert!(page_store_offsets(&code, 0, code.len()).is_empty());
    }

    #[test]
    fn page_stores_are_paired_with_closure_bases() {
        // lea r14,[rbp-10h]; mov al,[rbp+19D1h]; mov [rbp+48h],al; lea rbx,[rbp+0C60h]
        let code = [
            0x4c, 0x8d, 0x75, 0xf0, 0x8a, 0x85, 0xd1, 0x19, 0, 0, 0x88, 0x45, 0x48, 0x48, 0x8d,
            0x9d, 0x60, 0x0c, 0, 0, 0x90,
        ];
        assert_eq!(page_store_offsets(&code, 0, code.len() - 1), vec![0x58]);
    }

    /// Against the installed Phoenix, laid out as the loader maps it. Read-only.
    #[test]
    #[ignore]
    fn real_click_handler() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let file = std::fs::read(path).unwrap();
        let on_disk = Pe::parse(&file, Backing::File).unwrap();
        let mut img = vec![0u8; on_disk.size_of_image as usize];
        let headers = on_disk.size_of_headers as usize;
        img[..headers].copy_from_slice(&file[..headers]);
        for s in &on_disk.sections {
            let n = s.raw_size.min(s.virtual_size) as usize;
            let (src, dst) = (s.raw_pointer as usize, s.virtual_address as usize);
            img[dst..dst + n].copy_from_slice(&file[src..src + n]);
        }
        let pe = Pe::parse(&img, Backing::Mapped).unwrap();
        let t = crate::sidebar_table::locate(&pe, pe.image_base).unwrap();
        let sidebar = crate::sidebar_table::function_of(&pe, &t).unwrap();
        let rows = sidebar_rows::locate(&pe, sidebar).unwrap();
        let t0 = std::time::Instant::now();
        let l = locate(&pe, pe.image_base, sidebar, &rows).unwrap();
        println!(
            "click handler {:x}, page at +{:#x} ({} ms)",
            l.call,
            l.page_offset,
            t0.elapsed().as_millis()
        );
    }
}
