//! lists channels the account isn't allowed to view
//!
//! discord's servers send every channel, even hidden ones, and the client hides them
//! by checking the View Channel bit it works out. while a plugin wants it, cinder adds
//! that bit to the answer so they get listed. messages stay out of reach, the servers refuse
//!
//! finding it:
//! - the per-member permission calc is the only fn loading 0x1_0231_0400 (voice
//!   perms some members keep: view, history, connect, speak, vad, request to speak).
//!   everything that needs channel perms runs through it, it returns the bitmask
//! - cross-check: the cached lookup of my own perms is the caller of that calc that's
//!   called from by far the most places (300+ in 2.0.101321, next one has 18)
//!
//! the hook runs the calc and ors in View Channel while on. discord caches the
//! already-changed value, so switching off kicks in as the cache turns over

use crate::switch::{self, text, Switch};
use cinder_locator::{unwind::FunctionTable, Pe};
use retour::RawDetour;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

const ANCHOR: [u8; 8] = 0x1_0231_0400u64.to_le_bytes();
/// the lookup is called from at least this many places...
const MIN_CALLERS: usize = 64;
/// ...and this many times more than the next caller of the calc
const LEAD: usize = 4;
const SPAN: usize = 0x2000;
pub(crate) const VIEW_CHANNEL: u64 = 1 << 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    /// hooked
    pub lookup: u32,
    pub calc: u32,
}

fn anchor_sites(code: &[u8], tva: u32) -> Vec<u32> {
    memchr::memmem::find_iter(code, &ANCHOR)
        .filter(|&i| {
            i >= 2 && matches!(code[i - 2], 0x48 | 0x49) && (0xb8..=0xbf).contains(&code[i - 1])
        })
        .map(|i| tva + i as u32 - 2)
        .collect()
}

fn calls_to(code: &[u8], tva: u32, want: &HashSet<u32>) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for i in memchr::memchr_iter(0xe8, code) {
        let Some(rel) = code.get(i + 1..i + 5) else {
            break;
        };
        let rel = i32::from_le_bytes(rel.try_into().unwrap());
        if let Ok(t) = u32::try_from(tva as i64 + i as i64 + 5 + rel as i64) {
            if want.contains(&t) {
                out.push((tva + i as u32, t));
            }
        }
    }
    out
}

pub(crate) fn locate(pe: &Pe) -> Result<Located, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let (tva, code) = text(pe)?;
    let calc = match anchor_sites(code, tva).as_slice() {
        [site] => ft
            .function_start(*site)
            .ok_or("Discord's permission calculation has no function record")?,
        [] => return Err("Discord's permission calculation isn't in this build".into()),
        many => {
            return Err(format!(
                "{} places look like Discord's permission calculation; refusing to guess",
                many.len()
            ))
        }
    };
    let callers: HashSet<u32> = calls_to(code, tva, &HashSet::from([calc]))
        .into_iter()
        .filter_map(|(site, _)| ft.function_start(site))
        .filter(|&f| f != calc)
        .collect();
    let mut counts: HashMap<u32, usize> = HashMap::new();
    for (_, t) in calls_to(code, tva, &callers) {
        *counts.entry(t).or_default() += 1;
    }
    let mut ranked: Vec<(usize, u32)> = counts.into_iter().map(|(f, n)| (n, f)).collect();
    ranked.sort_unstable_by(|a, b| b.cmp(a));
    let (best, lookup) = ranked.first().copied().unwrap_or_default();
    let next = ranked.get(1).map_or(0, |r| r.0);
    if best < MIN_CALLERS || best < LEAD * next {
        return Err(format!(
            "Discord's permission lookup isn't where Cinder expects ({best} vs {next} callers)"
        ));
    }
    Ok(Located { lookup, calc })
}

fn verify(pe: &Pe, l: &Located) -> bool {
    let Some(ft) = FunctionTable::new(pe) else {
        return false;
    };
    if ft.function_start(l.lookup) != Some(l.lookup) || ft.function_start(l.calc) != Some(l.calc) {
        return false;
    }
    let (Some(calc), Some(lookup)) = (
        pe.read_to_section_end(l.calc, SPAN),
        pe.read_to_section_end(l.lookup, SPAN),
    ) else {
        return false;
    };
    !anchor_sites(calc, l.calc).is_empty()
        && !calls_to(lookup, l.lookup, &HashSet::from([l.calc])).is_empty()
}

fn format(l: &Located) -> String {
    format!("{:x} {:x}\n", l.lookup, l.calc)
}

fn parse(s: &str) -> Option<Located> {
    let (lookup, calc) = s.trim().split_once(' ')?;
    Some(Located {
        lookup: u32::from_str_radix(lookup, 16).ok()?,
        calc: u32::from_str_radix(calc, 16).ok()?,
    })
}

pub(crate) fn locate_cached(pe: &Pe) -> Result<Located, String> {
    switch::cached(
        pe,
        "hidden-channels",
        || locate(pe),
        |l| verify(pe, l),
        parse,
        format,
    )
}

// hook

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static SHOW: AtomicBool = AtomicBool::new(false);
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
static SHOWERS: Switch = Switch::new(&SHOW);

// runs the calc (args pass through in their regs) then ors in View Channel while on
// has its own frame + seh unwind info so a panic in discord can still unwind through it
std::arch::global_asm!(
    ".text",
    ".globl cinder_view_channel_shim",
    ".p2align 4",
    "cinder_view_channel_shim:",
    ".seh_proc cinder_view_channel_shim",
    "sub rsp, 40",
    ".seh_stackalloc 40",
    ".seh_endprologue",
    "call qword ptr [rip + {orig}]",
    "cmp byte ptr [rip + {show}], 0",
    "je 2f",
    "or rax, {view}",
    "2:",
    "add rsp, 40",
    "ret",
    ".seh_endproc",
    orig = sym ORIGINAL,
    show = sym SHOW,
    view = const VIEW_CHANNEL,
);

unsafe extern "win64" {
    fn cinder_view_channel_shim();
}

fn shim_address() -> *const () {
    cinder_view_channel_shim as *const ()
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
            let l = locate_cached(&pe)?;
            let target = module.base as usize + l.calc as usize;
            let detour = unsafe { RawDetour::new(target as *const (), shim_address()) }
                .map_err(|e| format!("can't build the hidden-channels hook: {e}"))?;
            let detour: &'static RawDetour = Box::leak(Box::new(detour));
            ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
            crate::threads::enable_when_clear(&[(detour, target)])
                .map_err(|e| format!("hidden-channels hook: {e}"))?;
            log::info!(
                "hidden channels: found Discord's permission calculation at +{:#x} \
                 (via the lookup at +{:#x}) ({} ms)",
                l.calc,
                l.lookup,
                t0.elapsed().as_millis()
            );
            Ok(())
        })
        .clone()
}

/// find it early (cached per build) so the plugin's start budget isn't spent searching
pub(crate) fn warm_up() {
    let Some(module) = crate::image::MainModule::current() else {
        return;
    };
    let Ok(pe) = module.parse() else { return };
    if let Err(e) = locate_cached(&pe) {
        log::warn!("hidden channels: {e}");
    }
}

pub(crate) fn set_shown(by: &str, show: bool) -> Result<(), String> {
    if show {
        install()
            .map_err(|e| format!("can't show hidden channels in this version of Discord: {e}"))?;
    }
    if let Some(now) = SHOWERS.set(by, show) {
        log::info!(
            "hidden channels: {}",
            if now { "shown" } else { "hidden again" }
        );
    }
    Ok(())
}

pub(crate) fn release(by: &str) {
    let _ = set_shown(by, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_round_trip() {
        let l = Located {
            lookup: 0xc5f4a10,
            calc: 0xc581670,
        };
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(parse("zz 1"), None);
    }

    #[test]
    fn finds_anchor_loads_and_calls() {
        // mov rax,imm; nop; mov r9,imm; then the bare constant (not a mov)
        let mut code = vec![0x48, 0xb8];
        code.extend(ANCHOR);
        code.push(0x90);
        code.extend([0x49, 0xb9]);
        code.extend(ANCHOR);
        code.extend([0x00, 0x00]);
        code.extend(ANCHOR);
        assert_eq!(anchor_sites(&code, 0x1000), vec![0x1000, 0x100b]);

        // call +0 at 0x2000 lands on 0x2005, call -10 at 0x2005 back on 0x2000
        let code = [0xe8, 0, 0, 0, 0, 0xe8, 0xf6, 0xff, 0xff, 0xff];
        let want = HashSet::from([0x2005, 0x2000]);
        assert_eq!(
            calls_to(&code, 0x2000, &want),
            vec![(0x2000, 0x2005), (0x2005, 0x2000)]
        );
    }

    #[inline(never)]
    extern "win64" fn fake_lookup(state: u64, channel: u64) -> u64 {
        state ^ channel
    }

    /// passes args + answer through while off, adds View Channel while on
    #[test]
    fn the_shim_adds_view_channel_only_while_on() {
        let target = fake_lookup as *const ();
        let detour = unsafe { RawDetour::new(target, shim_address()) }.unwrap();
        ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
        unsafe { detour.enable() }.unwrap();
        let lookup: extern "win64" fn(u64, u64) -> u64 = std::hint::black_box(fake_lookup);
        SHOW.store(false, Ordering::SeqCst);
        assert_eq!(lookup(0xf0f0, 0x0f01), 0xfff1);
        SHOW.store(true, Ordering::SeqCst);
        assert_eq!(lookup(0xf0f0, 0x0f01), 0xfff1 | VIEW_CHANNEL);
        assert_eq!(lookup(0, 0), VIEW_CHANNEL);
        SHOW.store(false, Ordering::SeqCst);
        assert_eq!(lookup(0, 0), 0);
        unsafe { detour.disable() }.unwrap();
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, history: *mut ()) -> *const u32;
    }

    /// windows can unwind through the hook (it has a function record)
    #[test]
    fn the_shim_has_unwind_info() {
        let pc = shim_address() as u64 + 8;
        let mut base = 0u64;
        let entry = unsafe { RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut()) };
        assert!(!entry.is_null());
        let begin = unsafe { *entry } as u64 + base;
        assert_eq!(begin, shim_address() as u64);
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_permission_lookup() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let t0 = std::time::Instant::now();
        let l = locate(&pe).unwrap();
        println!(
            "lookup {:#x}, calculation {:#x} ({} ms)",
            l.lookup,
            l.calc,
            t0.elapsed().as_millis()
        );
        assert!(verify(&pe, &l));
    }
}
