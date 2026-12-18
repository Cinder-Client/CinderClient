//! Cinder's rows in Discord's settings sidebar.
//!
//! A sidebar row is one of the client's compiled settings pages, and the
//! sidebar asks a label function for each row's text: `(out, page) -> out`.
//! That function builds the text from an i18n key, its hash and English
//! fallback text, then hands them to one shared resolver.
//!
//! Our rows borrow pages that no sidebar section and no settings id uses, so
//! nothing else in the sidebar shows them. The label function is hooked: when
//! one of the sidebar's own label calls asks about one of those pages, the
//! hook calls the resolver with Cinder's key and text instead. So does the
//! settings header's title call ([`TITLE_RETURN`]) while that row's page is
//! showing (see [`crate::page_nav`]). Every other caller, and every other
//! page, goes to Discord's function unchanged.

use cinder_locator::{unwind::FunctionTable, Pe};
use retour::RawDetour;
use std::arch::naked_asm;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

/// How far past the sidebar function's start its call sites are looked for
/// (each one is checked to belong to the function).
const SIDEBAR_SPAN: usize = 0x10000;
/// How much of the label function is read when checking it.
const LABEL_SPAN: usize = 0x1000;

/// (i18n key, English text) of each row, in order.
pub(crate) const ROWS: [(&str, &str); 2] =
    [("CINDER_PLUGINS", "Plugins"), ("CINDER_THEMES", "Themes")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    /// The label function.
    pub label: u32,
    /// The resolver it hands the key, hash and text to.
    pub resolver: u32,
    /// Return addresses of the sidebar's calls to the label function.
    pub returns: Vec<u32>,
}

/// Target of a `call rel32` at `i`.
pub(crate) fn call_target(code: &[u8], code_rva: u32, i: usize) -> Option<u32> {
    if i + 5 > code.len() || code[i] != 0xe8 {
        return None;
    }
    let rel = i32::from_le_bytes(code[i + 1..i + 5].try_into().unwrap());
    u32::try_from(code_rva as i64 + i as i64 + 5 + rel as i64).ok()
}

/// Does the function at `f` start by dispatching on the page in `dl`
/// (`movzx eax, dl` then a jump table), and hand most cases to one resolver
/// through a shared tail (`mov rcx, rsi; call resolver`, which many cases
/// jump to)? Returns the resolver.
fn label_resolver(pe: &Pe, ft: &FunctionTable, f: u32) -> Option<u32> {
    let code = pe.read_rva(f, LABEL_SPAN)?;
    let head = &code[..0x20];
    let dispatch = head.windows(3).any(|w| w == [0x0f, 0xb6, 0xc2])
        && head.windows(4).any(|w| w == [0x48, 0x63, 0x04, 0x81]);
    if !dispatch {
        return None;
    }
    let inside = |i: usize| ft.function_start(f + i as u32) == Some(f);
    // `jmp rel32` / `jmp rel8` targets inside the function, as offsets.
    let jumps: Vec<usize> = (0..code.len())
        .filter(|&i| inside(i))
        .filter_map(|i| match code[i] {
            0xe9 if i + 5 <= code.len() => {
                (i as i64 + 5 + i32::from_le_bytes(code[i + 1..i + 5].try_into().unwrap()) as i64)
                    .try_into()
                    .ok()
            }
            0xeb if i + 2 <= code.len() => {
                (i as i64 + 2 + code[i + 1] as i8 as i64).try_into().ok()
            }
            _ => None,
        })
        .collect();
    // Candidate tails, with how many jumps land on them.
    let mut tails: Vec<(usize, u32)> = code
        .windows(4)
        .enumerate()
        .filter(|(i, w)| w[..3] == [0x48, 0x89, 0xf1] && w[3] == 0xe8 && inside(*i))
        .filter_map(|(i, _)| {
            Some((
                jumps.iter().filter(|&&j| j == i).count(),
                call_target(code, f, i + 3)?,
            ))
        })
        .filter(|&(n, _)| n >= 3)
        .collect();
    tails.sort_unstable();
    match tails.as_slice() {
        [(_, r)] if ft.function_start(*r) == Some(*r) => Some(*r),
        _ => None,
    }
}

/// Find the label function from the sidebar function at `sidebar`.
pub(crate) fn locate(pe: &Pe, sidebar: u32) -> Result<Located, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let text = pe.section_by_name(".text").ok_or("no .text section")?;
    let tva = text.virtual_address;
    let code = pe.section_bytes(text).ok_or("can't read .text")?;
    let lo = (sidebar - tva) as usize;
    let hi = (lo + SIDEBAR_SPAN).min(code.len());

    // Direct calls made by the sidebar function: (call rva, target).
    let mut calls: Vec<(u32, u32)> = Vec::new();
    for i in memchr::memchr_iter(0xe8, &code[lo..hi]).map(|j| lo + j) {
        let Some(t) = call_target(code, tva, i) else {
            continue;
        };
        let site = tva + i as u32;
        if ft.function_start(site) == Some(sidebar) && ft.function_start(t) == Some(t) {
            calls.push((site, t));
        }
    }
    let mut targets: Vec<u32> = calls.iter().map(|&(_, t)| t).collect();
    targets.sort_unstable();
    targets.dedup();
    let found: Vec<(u32, u32)> = targets
        .into_iter()
        .filter_map(|t| label_resolver(pe, &ft, t).map(|r| (t, r)))
        .collect();
    let &[(label, resolver)] = found.as_slice() else {
        return Err(format!(
            "expected one sidebar label function, found {}",
            found.len()
        ));
    };
    let returns: Vec<u32> = calls
        .iter()
        .filter(|&&(_, t)| t == label)
        .map(|&(s, _)| s + 5)
        .collect();
    Ok(Located {
        label,
        resolver,
        returns,
    })
}

// ------------------------------------------------------------------ hook ---

/// What Discord's label code passes the resolver as the English fallback.
#[repr(C)]
struct Fallback {
    ptr: *const u8,
    len: usize,
    one: u64,
    zero: u64,
}

type LabelFn = unsafe extern "win64" fn(*mut u8, u32) -> *mut u8;
type ResolverFn =
    unsafe extern "win64" fn(*mut u8, *const u8, usize, u64, *const Fallback) -> *mut u8;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static RESOLVER: AtomicUsize = AtomicUsize::new(0);
/// Our pages, one per row, as `page + 1` (0 = unset).
static PAGES: [AtomicU64; ROWS.len()] = [AtomicU64::new(0), AtomicU64::new(0)];
/// Absolute return addresses of the sidebar's label calls.
static RETURNS: OnceLock<Vec<usize>> = OnceLock::new();
/// Absolute return address of the settings header's title label call (0 = unknown).
pub(crate) static TITLE_RETURN: AtomicUsize = AtomicUsize::new(0);

fn key_hash(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Install the label hook, giving row `i` page `pages[i]`. Runs from
/// `DllMain`, before any of Discord's code (see `sidebar_hook::install`).
pub(crate) fn install(module_base: usize, l: &Located, pages: &[u8]) -> Result<(), String> {
    if pages.len() != ROWS.len() {
        return Err("wrong number of pages for Cinder's rows".into());
    }
    for (slot, &p) in PAGES.iter().zip(pages) {
        slot.store(p as u64 + 1, Ordering::SeqCst);
    }
    let _ = RETURNS.set(
        l.returns
            .iter()
            .map(|&r| module_base + r as usize)
            .collect(),
    );
    RESOLVER.store(module_base + l.resolver as usize, Ordering::SeqCst);

    let target = module_base + l.label as usize;
    let detour = unsafe { RawDetour::new(target as *const (), shim as *const ()) }
        .map_err(|e| format!("can't build the label hook: {e}"))?;
    let detour: &'static RawDetour = Box::leak(Box::new(detour));
    ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
    unsafe { detour.enable() }.map_err(|e| format!("can't enable the label hook: {e}"))?;
    Ok(())
}

/// Entry from Discord: passes the return address on to [`label_impl`].
#[unsafe(naked)]
unsafe extern "win64" fn shim() {
    naked_asm!("mov r8, [rsp]", "jmp {imp}", imp = sym label_impl)
}

/// Same contract as Discord's label function. No allocation, no locks.
unsafe extern "win64" fn label_impl(out: *mut u8, page: u32, ret: usize) -> *mut u8 {
    let page = page as u8 as u64 + 1;
    if let Some(row) = PAGES.iter().position(|p| p.load(Ordering::Relaxed) == page) {
        let sidebar = RETURNS.get().is_some_and(|r| r.contains(&ret));
        let title = ret == TITLE_RETURN.load(Ordering::Relaxed)
            && crate::sidebar_click::SHOWN_ROW.load(Ordering::Relaxed) as usize == row;
        if sidebar || title {
            let (key, text) = ROWS[row];
            let fallback = Fallback {
                ptr: text.as_ptr(),
                len: text.len(),
                one: 1,
                zero: 0,
            };
            let resolver: ResolverFn = std::mem::transmute(RESOLVER.load(Ordering::Relaxed));
            resolver(out, key.as_ptr(), key.len(), key_hash(key), &fallback);
            return out;
        }
    }
    let original: LabelFn = std::mem::transmute(ORIGINAL.load(Ordering::Relaxed));
    original(out, page as u32 - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cinder_locator::Backing;

    #[test]
    fn calls_decode() {
        // call +0x10 at offset 2 of code at 0x1000
        let code = [0x90, 0x90, 0xe8, 0x10, 0, 0, 0];
        assert_eq!(call_target(&code, 0x1000, 2), Some(0x1000 + 2 + 5 + 0x10));
        assert_eq!(call_target(&code, 0x1000, 0), None);
    }

    /// Against the installed Phoenix, laid out as the loader maps it. Read-only.
    #[test]
    #[ignore]
    fn real_label_function() {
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
        let t0 = std::time::Instant::now();
        let l = locate(&pe, sidebar).unwrap();
        println!(
            "sidebar fn {sidebar:x}: label {:x}, resolver {:x}, returns {:x?} ({} ms)",
            l.label,
            l.resolver,
            l.returns,
            t0.elapsed().as_millis()
        );
        assert_eq!(l.returns.len(), 3);
        let unused = crate::sidebar::unused_pages(&pe, pe.image_base).unwrap();
        println!("unused pages {unused:?}");
        assert!(unused.len() >= ROWS.len());
    }
}
