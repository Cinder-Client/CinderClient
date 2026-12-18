//! Makes Discord show Cinder's sidebar entries (see [`crate::sidebar`]).
//!
//! Discord only shows a settings sidebar item if it can tell which page the
//! item opens. It asks one small function: sidebar id → page number (or 0xFF
//! for "none"), which searches a compiled table of `(id, page)` pairs. Cinder's
//! ids aren't in that table, so the items were hidden.
//!
//! We replace that function: for Cinder's ids it answers with a stand-in page,
//! and everything else goes to the original untouched. The stand-in is the
//! page of the Discord item Cinder's entries were copied from, read from the
//! table at run time.
//!
//! Located structurally, never by address:
//! - the table: a run of ≥10 consecutive 24-byte `(&str, page)` entries, one
//!   of them `phoenix_sidebar_item`; exactly one such run;
//! - the function: the only code that loads the table's address (its search
//!   loop may start at the table or one entry before it, depending on how the
//!   compiler laid it out), contains the table's byte length as its loop
//!   bound (give or take the loop's starting offset), and answers `0xFF` for
//!   "none". Exactly one function passes all of that.

use crate::paths;
use cinder_locator::{scan::find_bytes, unwind::FunctionTable, Pe};
use retour::RawDetour;
use std::arch::naked_asm;
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};

const ENTRY: usize = 24;
const ANCHOR_ID: &[u8] = b"phoenix_sidebar_item";

/// Ids we answer for: our section, sidebar items and their panels. Discord
/// hides a section whose id is neither one of its own nor known to this
/// lookup, so the section must be answered for too, or nothing in it shows.
const OUR_IDS: [&str; 5] = [
    "cinder_section",
    "cinder_plugins_sidebar_item",
    "cinder_themes_sidebar_item",
    "cinder_plugins_panel",
    "cinder_themes_panel",
];
/// The entry whose page ours borrow; see `install`.
const STAND_IN_ID: &str = "poggermode_sidebar_item";
const MIN_ID: usize = 14;
const MAX_ID: usize = 27;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static STAND_IN: AtomicU8 = AtomicU8::new(0xff);
static MODULE_BASE: AtomicUsize = AtomicUsize::new(0);
static OUR_CALLS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Located {
    pub table: u32,
    pub count: usize,
    pub lookup: u32,
    /// The page Discord's Phoenix item opens.
    pub stand_in: u8,
}

fn word(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

/// One `(id, page)` entry at `rva`, if it looks like one.
fn entry<'a>(pe: &'a Pe, ptr_base: u64, rva: u32) -> Option<(&'a str, u64)> {
    let e = pe.read_rva(rva, ENTRY)?;
    let (ptr, len, page) = (word(e, 0), word(e, 8), word(e, 16));
    if !(1..=64).contains(&len) || page >= 0xff {
        return None;
    }
    let srva = u32::try_from(ptr.checked_sub(ptr_base)?).ok()?;
    let s = std::str::from_utf8(pe.read_rva(srva, len as usize)?).ok()?;
    s.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        .then_some((s, page))
}

/// The run of entries around `rva`: (first entry rva, count).
fn run(pe: &Pe, ptr_base: u64, rva: u32) -> (u32, usize) {
    let mut start = rva;
    while start >= ENTRY as u32 && entry(pe, ptr_base, start - ENTRY as u32).is_some() {
        start -= ENTRY as u32;
    }
    let mut n = 0;
    while entry(pe, ptr_base, start + (n * ENTRY) as u32).is_some() {
        n += 1;
    }
    (start, n)
}

fn find_table(pe: &Pe, ptr_base: u64) -> Result<(u32, usize, u8), String> {
    let mut found = Vec::new();
    for s in find_bytes(pe, ANCHOR_ID, &[".rdata"]) {
        let mut needle = [0u8; 16];
        needle[..8].copy_from_slice(&(ptr_base + s.rva as u64).to_le_bytes());
        needle[8..].copy_from_slice(&(ANCHOR_ID.len() as u64).to_le_bytes());
        for h in find_bytes(pe, &needle, &[".rdata"]) {
            let Some((_, page)) = entry(pe, ptr_base, h.rva) else {
                continue;
            };
            let (start, n) = run(pe, ptr_base, h.rva);
            if n >= 10 {
                found.push((start, n, page as u8));
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err("Discord's sidebar page table wasn't found".into()),
        many => Err(format!(
            "found {} sidebar page tables; refusing to guess",
            many.len()
        )),
    }
}

/// RIP-relative `lea r64, [rip+disp32]` at `i` in `code` (rva `code_rva`)
/// pointing at `target`?
fn lea_to(code: &[u8], code_rva: u32, i: usize, target: u32) -> bool {
    if i + 7 > code.len()
        || !matches!(code[i], 0x48 | 0x4c)
        || code[i + 1] != 0x8d
        || code[i + 2] & 0xc7 != 0x05
    {
        return false;
    }
    let disp = i32::from_le_bytes(code[i + 3..i + 7].try_into().unwrap());
    (code_rva as i64 + i as i64 + 7 + disp as i64) == target as i64
}

/// Where the lookup's search loop may load the table from: the table itself,
/// or one entry before it.
fn loop_bases(table: u32) -> [u32; 2] {
    [table, table - ENTRY as u32]
}

/// Does the function at `f` look like the lookup over this table?
fn is_lookup(pe: &Pe, f: u32, table: u32, count: usize) -> bool {
    let Some(code) = pe.read_rva(f, 0x60) else {
        return false;
    };
    let lea = (0..0x40).any(|i| loop_bases(table).iter().any(|&t| lea_to(code, f, i, t)));
    // The loop bound: the table's length, plus where the loop's index starts
    // (0x2A0 + 0x10 in 2.0.101652, where the index points at each entry's page).
    let bounds: Vec<[u8; 4]> = [0u32, 8, 16, 24]
        .iter()
        .map(|k| ((count * ENTRY) as u32 + k).to_le_bytes())
        .collect();
    let has_size = code.windows(4).any(|w| bounds.iter().any(|b| w == b));
    let has_none = code.windows(2).any(|w| w == [0xb0, 0xff]); // mov al, 0FFh
    lea && has_size && has_none
}

fn find_lookup(pe: &Pe, table: u32, count: usize) -> Result<u32, String> {
    let text = pe.section_by_name(".text").ok_or("no .text section")?;
    let code = pe.section_bytes(text).ok_or("can't read .text")?;
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let mut funcs: Vec<u32> = memchr::memchr_iter(0x8d, code)
        .filter_map(|j| j.checked_sub(1))
        .filter(|&i| {
            loop_bases(table)
                .iter()
                .any(|&t| lea_to(code, text.virtual_address, i, t))
        })
        .filter_map(|i| ft.function_start(text.virtual_address + i as u32))
        .collect();
    funcs.sort_unstable();
    funcs.dedup();
    let loaders = funcs.len();
    funcs.retain(|&f| is_lookup(pe, f, table, count));
    match funcs.as_slice() {
        [f] => Ok(*f),
        [] if loaders > 0 => Err(format!(
            "the sidebar page lookup doesn't look as expected ({loaders} function(s) load the table)"
        )),
        [] => Err("the sidebar page lookup wasn't found".into()),
        many => Err(format!(
            "found {} candidates for the sidebar page lookup; refusing to guess",
            many.len()
        )),
    }
}

/// The page the table gives `id`.
fn page_of(pe: &Pe, ptr_base: u64, table: u32, count: usize, id: &str) -> Option<u8> {
    (0..count).find_map(|i| match entry(pe, ptr_base, table + (i * ENTRY) as u32) {
        Some((s, page)) if s == id => Some(page as u8),
        _ => None,
    })
}

pub(crate) fn locate(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let (table, count, stand_in) = find_table(pe, ptr_base)?;
    let lookup = find_lookup(pe, table, count)?;
    Ok(Located {
        table,
        count,
        lookup,
        stand_in,
    })
}

/// Every page Discord's id -> page table gives out.
pub(crate) fn lookup_pages(pe: &Pe, ptr_base: u64) -> Result<Vec<u8>, String> {
    let l = locate_cached(pe, ptr_base)?;
    Ok((0..l.count)
        .filter_map(|i| entry(pe, ptr_base, l.table + (i * ENTRY) as u32))
        .map(|(_, p)| p as u8)
        .collect())
}

/// [`locate`], with a per-build cache that is re-verified before use.
fn locate_cached(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let cache = pe.build_id().and_then(|b| {
        paths::root().map(|r| r.join("cache").join(format!("sidebar-lookup-{b}.txt")))
    });
    if let Some(path) = &cache {
        if let Ok(text) = std::fs::read_to_string(path) {
            let v: Vec<u32> = text
                .split_whitespace()
                .filter_map(|s| u32::from_str_radix(s, 16).ok())
                .collect();
            if let [table, count, lookup, stand_in] = v[..] {
                let ok = run(pe, ptr_base, table) == (table, count as usize)
                    && is_lookup(pe, lookup, table, count as usize)
                    && stand_in < 0xff;
                if ok {
                    return Ok(Located {
                        table,
                        count: count as usize,
                        lookup,
                        stand_in: stand_in as u8,
                    });
                }
            }
        }
    }
    let l = locate(pe, ptr_base)?;
    if let Some(path) = &cache {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(
            path,
            format!(
                "{:x} {:x} {:x} {:x}",
                l.table, l.count, l.lookup, l.stand_in
            ),
        );
    }
    Ok(l)
}

// ------------------------------------------------------------------ hook ---

/// Install the hook.
///
/// Runs from `DllMain`, before any of Discord's code: Discord asks which page
/// each sidebar entry opens while it starts up and keeps the answer, so a hook
/// installed later (as it first was, on the worker thread) is too late for the
/// sidebar and only ever sees the settings search. No other thread runs
/// Discord code yet, so the patch is written without freezing threads (which
/// under the loader lock could deadlock on a suspended thread's heap lock).
pub fn install(pe: &Pe, module_base: usize) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let l = locate_cached(pe, module_base as u64)?;
    log::info!(
        "sidebar: page lookup at +0x{:x}, table +0x{:x} ({} entries), stand-in page {} ({} ms)",
        l.lookup,
        l.table,
        l.count,
        l.stand_in,
        t0.elapsed().as_millis()
    );
    // Our entries borrow the page of an entry the sidebar never shows. With a
    // visible entry's page they were dropped, which suggests the sidebar keeps
    // one entry per page. Party Mode is hidden by its own record's gate, not by
    // its page, so its page is free to borrow.
    let page = page_of(pe, module_base as u64, l.table, l.count, STAND_IN_ID)
        .ok_or_else(|| format!("no page for {STAND_IN_ID}"))?;
    log::info!("sidebar: Cinder's entries open page {page} (the page of {STAND_IN_ID}) for now");
    MODULE_BASE.store(module_base, Ordering::SeqCst);
    STAND_IN.store(page, Ordering::SeqCst);

    let target = module_base + l.lookup as usize;
    let detour = unsafe { RawDetour::new(target as *const (), shim as *const ()) }
        .map_err(|e| format!("can't build the hook: {e}"))?;
    let detour: &'static RawDetour = Box::leak(Box::new(detour));
    ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
    unsafe { detour.enable() }.map_err(|e| format!("can't enable the hook: {e}"))?;
    log::info!("sidebar: hook installed");
    Ok(())
}

/// Entry from Discord. Passes the caller's return address on to
/// [`lookup_impl`] (diagnostics only) and leaves the stack untouched, so
/// `lookup_impl` returns straight to Discord.
#[unsafe(naked)]
unsafe extern "win64" fn shim() {
    naked_asm!("mov r8, [rsp]", "jmp {imp}", imp = sym lookup_impl)
}

type LookupFn = unsafe extern "win64" fn(*const u8, usize) -> u8;

/// Same contract as Discord's function: `(id ptr, id len) -> page | 0xFF`.
/// Hot path (called while Discord draws its settings): no allocation, no
/// locks, except the rate-limited diagnostics for our own ids.
unsafe extern "win64" fn lookup_impl(ptr: *const u8, len: usize, ret: usize) -> u8 {
    if !ptr.is_null() && (MIN_ID..=MAX_ID).contains(&len) {
        let id = std::slice::from_raw_parts(ptr, len);
        if let Some(which) = OUR_IDS.iter().position(|o| o.as_bytes() == id) {
            note(which, ret);
            return STAND_IN.load(Ordering::Relaxed);
        }
    }
    let original: LookupFn = std::mem::transmute(ORIGINAL.load(Ordering::Relaxed));
    original(ptr, len)
}

/// Log the first few lookups of our ids and then a sample, with who asked, so
/// we can tell drawing from clicking. Never unwinds into Discord.
fn note(which: usize, ret: usize) {
    let n = OUR_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 40 || n.is_multiple_of(500) {
        let _ = std::panic::catch_unwind(|| {
            let caller = ret.wrapping_sub(MODULE_BASE.load(Ordering::Relaxed));
            log::info!(
                "sidebar: lookup #{n} for {} from +0x{caller:x}",
                OUR_IDS[which]
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_filter_covers_every_id() {
        for id in OUR_IDS {
            assert!((MIN_ID..=MAX_ID).contains(&id.len()), "{id}");
        }
        assert_eq!(OUR_IDS.iter().map(|i| i.len()).min(), Some(MIN_ID));
        assert_eq!(OUR_IDS.iter().map(|i| i.len()).max(), Some(MAX_ID));
    }
    use cinder_locator::Backing;

    /// Against the installed Phoenix, mapped as the loader maps it. Read-only.
    #[test]
    #[ignore]
    fn real_lookup() {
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
        let t0 = std::time::Instant::now();
        let l = locate(&pe, pe.image_base).unwrap();
        println!("{l:x?} in {} ms", t0.elapsed().as_millis());
        assert!(l.count >= 20);
        let (id, page) = entry(&pe, pe.image_base, l.table).unwrap();
        println!("first entry {id} -> {page}");
        let stand_in = page_of(&pe, pe.image_base, l.table, l.count, STAND_IN_ID);
        println!("{STAND_IN_ID} -> {stand_in:?}");
        // No other entry may share the borrowed page.
        let shared = (0..l.count)
            .filter_map(|i| entry(&pe, pe.image_base, l.table + i as u32 * 24))
            .filter(|(id, page)| Some(*page as u8) == stand_in && *id != STAND_IN_ID)
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        assert!(stand_in.is_some() && shared.is_empty(), "{shared:?}");
    }
}
