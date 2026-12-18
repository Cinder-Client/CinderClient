//! Hiding "… is typing" from everyone else.
//!
//! When you type, Discord's typing op (`libdiscord::ops::typing`) decides
//! whether to tell the server, and starts the `POST /channels/<id>/typing`
//! request. While a plugin asks for it, Cinder makes that op return at once:
//! nothing is sent, and nothing else in Discord changes.
//!
//! Finding the op (no offsets): Rust keeps a record of where each possible
//! panic is (file, line, column). Discord's typing op file is
//! `…/libdiscord/crates/client/src\ops\typing.rs`; the op is the one function
//! that uses three or more different records of that file (the request it
//! starts uses two, other helpers one).
//!
//! Its callers ignore what it returns, so returning early is safe.

use crate::switch::{self, lea_refs, text, Switch};
use cinder_locator::scan::find_bytes;
use cinder_locator::{unwind::FunctionTable, Pe};
use retour::RawDetour;
use std::arch::naked_asm;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

/// The end of the typing op's source path, as Rust records it.
const SOURCE: &[u8] = b"libdiscord/crates/client/src\\ops\\typing.rs";
/// How many different panic records the op uses, at least.
const MIN_RECORDS: usize = 3;
/// How far into the op its records are looked for when re-checking.
const SPAN: usize = 0x2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    /// The typing op.
    pub op: u32,
    /// The panic records of `typing.rs` it uses.
    pub records: Vec<u32>,
}

/// Panic records (`&str` file, `u32` line, `u32` column) whose file ends with
/// [`SOURCE`]: their RVAs.
fn records(pe: &Pe, ptr_base: u64) -> Result<HashSet<u32>, String> {
    let ends: HashSet<u64> = find_bytes(pe, SOURCE, &[".rdata"])
        .into_iter()
        .map(|f| ptr_base + f.rva as u64 + SOURCE.len() as u64)
        .collect();
    if ends.is_empty() {
        return Err("Discord's typing code isn't in this build".into());
    }
    let rdata = pe.section_by_name(".rdata").ok_or("no .rdata section")?;
    let bytes = pe.section_bytes(rdata).ok_or("can't read .rdata")?;
    let mut out = HashSet::new();
    let (words, _) = bytes.as_chunks::<8>();
    for (i, w) in words.iter().enumerate() {
        let ptr = u64::from_le_bytes(*w);
        let Some(len) = words.get(i + 1) else { break };
        let len = u64::from_le_bytes(*len);
        if (SOURCE.len() as u64..512).contains(&len) && ends.contains(&ptr.wrapping_add(len)) {
            out.insert(rdata.virtual_address + (i * 8) as u32);
        }
    }
    Ok(out)
}

pub(crate) fn locate(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let recs = records(pe, ptr_base)?;
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let (tva, code) = text(pe)?;
    let mut by_fn: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for (site, rec) in lea_refs(code, tva, &recs) {
        if let Some(f) = ft.function_start(site) {
            by_fn.entry(f).or_default().insert(rec);
        }
    }
    let ops: Vec<(&u32, &BTreeSet<u32>)> = by_fn
        .iter()
        .filter(|(_, r)| r.len() >= MIN_RECORDS)
        .collect();
    match ops.as_slice() {
        [(op, r)] => Ok(Located {
            op: **op,
            records: r.iter().copied().collect(),
        }),
        [] => Err(format!(
            "Discord's typing op isn't where Cinder expects ({} candidates)",
            by_fn.len()
        )),
        many => Err(format!(
            "{} functions look like Discord's typing op; refusing to guess",
            many.len()
        )),
    }
}

/// The cached op still starts a function and uses the same records, which
/// still name the typing file.
fn verify(pe: &Pe, ptr_base: u64, l: &Located) -> bool {
    let Some(ft) = FunctionTable::new(pe) else {
        return false;
    };
    if ft.function_start(l.op) != Some(l.op) || l.records.len() < MIN_RECORDS {
        return false;
    }
    let names_source = |rec: u32| {
        let read = |at: u32| {
            pe.read_rva(at, 8)
                .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        };
        let (Some(ptr), Some(len)) = (read(rec), read(rec + 8)) else {
            return false;
        };
        let Ok(end) = u32::try_from(ptr.wrapping_add(len).wrapping_sub(ptr_base)) else {
            return false;
        };
        pe.read_rva(end.wrapping_sub(SOURCE.len() as u32), SOURCE.len()) == Some(SOURCE)
    };
    if !l.records.iter().all(|&r| names_source(r)) {
        return false;
    }
    let Some(code) = pe.read_to_section_end(l.op, SPAN) else {
        return false;
    };
    let want: HashSet<u32> = l.records.iter().copied().collect();
    let used: HashSet<u32> = lea_refs(code, l.op, &want)
        .into_iter()
        .map(|(_, r)| r)
        .collect();
    used == want
}

fn format(l: &Located) -> String {
    let recs: Vec<String> = l.records.iter().map(|r| format!("{r:x}")).collect();
    format!("{:x} {}\n", l.op, recs.join(","))
}

fn parse(s: &str) -> Option<Located> {
    let (op, recs) = s.trim().split_once(' ')?;
    let records = recs
        .split(',')
        .map(|r| u32::from_str_radix(r, 16).ok())
        .collect::<Option<Vec<u32>>>()?;
    Some(Located {
        op: u32::from_str_radix(op, 16).ok()?,
        records,
    })
}

/// [`locate`], with a per-build cache that is re-verified before use.
pub(crate) fn locate_cached(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    switch::cached(
        pe,
        "typing",
        || locate(pe, ptr_base),
        |l| verify(pe, ptr_base, l),
        parse,
        format,
    )
}

// ------------------------------------------------------------------ hook ---

/// Discord's typing op, past the hook.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// Typing is hidden: the op returns at once.
static HIDE: AtomicBool = AtomicBool::new(false);
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
/// Plugins that asked for typing to be hidden.
static HIDERS: Switch = Switch::new(&HIDE);

/// Discord's typing op, while typing is hidden: return without doing
/// anything (its callers ignore the result). Otherwise straight into
/// Discord's code, every register and stack argument as it came.
#[unsafe(naked)]
unsafe extern "win64" fn shim() {
    naked_asm!(
        "cmp byte ptr [rip + {hide}], 0",
        "jne 2f",
        "jmp qword ptr [rip + {orig}]",
        "2:",
        "ret",
        hide = sym HIDE,
        orig = sym ORIGINAL,
    )
}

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
            let target = module.base as usize + l.op as usize;
            let detour = unsafe { RawDetour::new(target as *const (), shim as *const ()) }
                .map_err(|e| format!("can't build the typing hook: {e}"))?;
            let detour: &'static RawDetour = Box::leak(Box::new(detour));
            ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
            crate::threads::enable_when_clear(&[(detour, target)])
                .map_err(|e| format!("typing hook: {e}"))?;
            log::info!(
                "typing: found Discord's typing op at +{:#x} ({} ms)",
                l.op,
                t0.elapsed().as_millis()
            );
            Ok(())
        })
        .clone()
}

/// Find the typing op ahead of time (cached per Discord build), so a plugin
/// asking for it doesn't spend its start-up time budget searching.
pub(crate) fn warm_up() {
    let Some(module) = crate::image::MainModule::current() else {
        return;
    };
    let Ok(pe) = module.parse() else { return };
    if let Err(e) = locate_cached(&pe, module.base as u64) {
        log::warn!("typing: {e}");
    }
}

/// Plugin `by` wants typing hidden (or not any more).
pub(crate) fn set_hidden(by: &str, hidden: bool) -> Result<(), String> {
    if hidden {
        install().map_err(|e| format!("can't hide typing in this version of Discord: {e}"))?;
    }
    if let Some(now) = HIDERS.set(by, hidden) {
        log::info!(
            "typing: {}",
            if now {
                "hidden from others"
            } else {
                "shown to others again"
            }
        );
    }
    Ok(())
}

/// Plugin `by` stopped: whatever it asked for ends with it.
pub(crate) fn release(by: &str) {
    let _ = set_hidden(by, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_round_trip() {
        let l = Located {
            op: 0xb844330,
            records: vec![0x154b6ec8, 0x154b6ee0, 0x154b6ef8],
        };
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(parse("zz 1,2"), None);
    }

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    /// Stands in for Discord's op: four register and two stack arguments.
    #[inline(never)]
    extern "win64" fn fake_op(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
        CALLS.fetch_add(1, Ordering::SeqCst);
        a + b + c + d + e + f
    }

    /// The hook passes calls (and every argument) through while typing is
    /// shown, and returns before the op runs while it's hidden.
    #[test]
    fn the_shim_skips_the_op_only_while_hidden() {
        let target = fake_op as *const ();
        let detour = unsafe { RawDetour::new(target, shim as *const ()) }.unwrap();
        ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
        unsafe { detour.enable() }.unwrap();
        let op: extern "win64" fn(u64, u64, u64, u64, u64, u64) -> u64 =
            std::hint::black_box(fake_op);
        HIDE.store(false, Ordering::SeqCst);
        assert_eq!(op(1, 2, 3, 4, 5, 6), 21, "all six arguments arrive");
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        HIDE.store(true, Ordering::SeqCst);
        op(1, 2, 3, 4, 5, 6);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1, "skipped while hidden");
        HIDE.store(false, Ordering::SeqCst);
        op(1, 2, 3, 4, 5, 6);
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
        unsafe { detour.disable() }.unwrap();
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_typing_op() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let base = pe.image_base;
        let t0 = std::time::Instant::now();
        let l = locate(&pe, base).unwrap();
        println!(
            "typing op {:#x}, records {:x?} ({} ms)",
            l.op,
            l.records,
            t0.elapsed().as_millis()
        );
        assert!(verify(&pe, base, &l));
        assert_eq!(l.records.len(), 3);
    }
}
