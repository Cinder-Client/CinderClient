//! Anonymised file names: files you send get a random name.
//!
//! When you send a message with files, Discord writes out each attachment
//! (`id`, `filename`, `uploaded_filename`, …) as part of the message it sends.
//! While switched on, Cinder rewrites `filename` in place just before that,
//! to random letters and digits of the same length, keeping the extension:
//! `Screenshot 2026-12-16.png` → `k3Fq9xLwT2mZpA8RtY4.png`. Same length, so
//! Discord's own text buffer is reused as it is; that name is what others see
//! and what the download link uses. (`uploaded_filename`, where the file was
//! uploaded to, has to stay as it is.)
//!
//! Where (no offsets):
//! - the message Discord sends is written out by the one serializer with an
//!   `enforce_nonce` field;
//! - the attachment writer is the one function within three calls of it that
//!   writes both `filename` and `uploaded_filename` (Discord's local cache has
//!   another one, which isn't reached from the message and is left alone);
//! - `filename`'s offset comes from that writer, and where its text's pointer
//!   and length are from the field writer it calls.
//!
//! Every pointer is checked to be readable (and the text writable) first.

use crate::message_log::channels::{calls_in, decode, loaders, serialized_fields};
use crate::message_log::readable;
use crate::switch::{self, Switch};
use cinder_locator::{scan::find_bytes, unwind::FunctionTable, Pe};
use iced_x86::{Code, OpKind, Register};
use retour::RawDetour;
use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

/// A field only the message you send has.
const MESSAGE_FIELD: &[u8] = b"enforce_nonce";
/// Fields only an attachment of a message has.
const ATTACHMENT_FIELD: &[u8] = b"uploaded_filename";
/// How many calls deep the attachment writer is looked for.
const DEPTH: usize = 3;
/// How much of a serializer is read.
const SPAN: usize = 0x8000;
/// Longest file name rewritten.
const MAX_NAME: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Located {
    /// The attachment writer: hooked.
    pub writer: u32,
    /// Where an attachment keeps `filename`.
    pub field: u32,
    /// Where that text's pointer and length are.
    pub ptr: u32,
    pub len: u32,
}

/// Functions that load any of `strings` (exact text, found in `.rdata`).
fn users_of(pe: &Pe, ft: &FunctionTable, text: &[u8]) -> Result<BTreeSet<u32>, String> {
    let at: HashSet<u32> = find_bytes(pe, text, &[".rdata"])
        .into_iter()
        .map(|f| f.rva)
        .collect();
    loaders(pe, ft, &at)
}

/// The field writer `writer` calls for `filename`, and where it reads the
/// text's pointer and length: the first two loads through its fourth
/// argument (`r9` = the field), pointer first.
fn text_layout(pe: &Pe, writer: u32, field: u32) -> Result<(u32, u32), String> {
    let code = decode(pe, writer, SPAN);
    // `lea r9, [obj + field]` ... `call F`.
    let call = code
        .iter()
        .position(|i| {
            i.code() == Code::Lea_r64_m
                && i.op0_register() == Register::R9
                && i.memory_displacement64() == field as u64
        })
        .and_then(|at| code.iter().skip(at).take(8).find(|i| i.is_call_near()))
        .ok_or("the filename's field writer wasn't found")?;
    let f = u32::try_from(call.near_branch_target()).map_err(|_| "bad call")?;
    let body = decode(pe, f, 0x200);
    let arg = body
        .iter()
        .take(30)
        .find_map(|i| {
            (matches!(i.code(), Code::Mov_r64_rm64 | Code::Mov_rm64_r64)
                && i.op0_kind() == OpKind::Register
                && i.op1_kind() == OpKind::Register
                && i.op1_register() == Register::R9)
                .then(|| i.op0_register())
        })
        .ok_or("the field writer doesn't keep its field")?;
    let loads: Vec<u32> = body
        .iter()
        .filter(|i| {
            i.code() == Code::Mov_r64_rm64
                && i.op1_kind() == OpKind::Memory
                && i.memory_base() == arg
                && i.memory_index() == Register::None
        })
        .filter_map(|i| u32::try_from(i.memory_displacement64()).ok())
        .take(2)
        .collect();
    match loads.as_slice() {
        [p, l] if p != l => Ok((*p, *l)),
        _ => Err("the field writer reads its text in an unexpected way".into()),
    }
}

pub(crate) fn locate(pe: &Pe) -> Result<Located, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let message = match users_of(pe, &ft, MESSAGE_FIELD)?
        .into_iter()
        .collect::<Vec<_>>()[..]
    {
        [one] => one,
        [] => return Err("the message Discord sends wasn't found".into()),
        _ => return Err("more than one message writer; refusing to guess".into()),
    };
    let writers: BTreeSet<u32> = users_of(pe, &ft, ATTACHMENT_FIELD)?
        .into_iter()
        .filter(|&f| {
            let fields = serialized_fields(pe, f, SPAN);
            fields.contains_key("filename") && fields.contains_key("uploaded_filename")
        })
        .collect();
    // Within DEPTH calls of the message writer.
    let mut seen = BTreeSet::from([message]);
    let mut frontier = vec![message];
    let mut found = BTreeSet::new();
    for _ in 0..DEPTH {
        let mut next = Vec::new();
        for f in frontier {
            for c in calls_in(pe, &ft, f, SPAN) {
                if writers.contains(&c) {
                    found.insert(c);
                }
                if seen.insert(c) {
                    next.push(c);
                }
            }
        }
        frontier = next;
    }
    let writer = match found.into_iter().collect::<Vec<_>>()[..] {
        [one] => one,
        [] => return Err("the attachment writer of sent messages wasn't found".into()),
        _ => return Err("more than one attachment writer; refusing to guess".into()),
    };
    let field = *serialized_fields(pe, writer, SPAN)
        .get("filename")
        .ok_or("no filename field")?;
    let (ptr, len) = text_layout(pe, writer, field)?;
    Ok(Located {
        writer,
        field,
        ptr,
        len,
    })
}

/// The cached answer still holds: the writer starts a function and writes the
/// same `filename` field, read the same way.
fn verify(pe: &Pe, l: &Located) -> bool {
    let Some(ft) = FunctionTable::new(pe) else {
        return false;
    };
    ft.function_start(l.writer) == Some(l.writer)
        && serialized_fields(pe, l.writer, SPAN).get("filename") == Some(&l.field)
        && text_layout(pe, l.writer, l.field) == Ok((l.ptr, l.len))
}

fn format(l: &Located) -> String {
    format!("{:x} {:x} {:x} {:x}\n", l.writer, l.field, l.ptr, l.len)
}

fn parse(s: &str) -> Option<Located> {
    let mut w = s.split_whitespace();
    let mut hex = || u32::from_str_radix(w.next()?, 16).ok();
    Some(Located {
        writer: hex()?,
        field: hex()?,
        ptr: hex()?,
        len: hex()?,
    })
}

pub(crate) fn locate_cached(pe: &Pe) -> Result<Located, String> {
    switch::cached(
        pe,
        "uploads",
        || locate(pe),
        |l| verify(pe, l),
        parse,
        format,
    )
}

// ------------------------------------------------------------ the name ---

/// A random name for `name`, of the same length in bytes: the extension (a
/// short ASCII one after the last dot) is kept, everything before it becomes
/// letters and digits.
pub(crate) fn anonymised(name: &[u8], seed: u64) -> Vec<u8> {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let stem = match name.iter().rposition(|&c| c == b'.') {
        Some(dot)
            if dot > 0
                && name.len() - dot <= 10
                && name[dot + 1..].iter().all(u8::is_ascii_alphanumeric) =>
        {
            dot
        }
        _ => name.len(),
    };
    // xorshift64*: plenty for a file name.
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(name.len());
    for _ in 0..stem {
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        let r = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        out.push(CHARS[(r >> 33) as usize % CHARS.len()]);
    }
    out.extend_from_slice(&name[stem..]);
    out
}

/// Whether `[p, p + len)` can be written.
///
/// # Safety
/// Only queries the address space.
unsafe fn writable(p: *const u8, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READWRITE, PAGE_READWRITE,
    };
    let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    if VirtualQuery(
        p as *const core::ffi::c_void,
        &mut mbi,
        std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
    ) == 0
    {
        return false;
    }
    let end = mbi.BaseAddress as usize + mbi.RegionSize;
    mbi.State == MEM_COMMIT
        && mbi.Protect & (PAGE_READWRITE | PAGE_EXECUTE_READWRITE) != 0
        && (p as usize).checked_add(len).is_some_and(|e| e <= end)
}

// ----------------------------------------------------------------- hook ---

/// The attachment writer, past the hook.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);
static HOLDERS: Switch = Switch::new(&ON);
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
static LAYOUT: OnceLock<Located> = OnceLock::new();
/// Names rewritten so far (for the log; never the names themselves).
static RENAMED: AtomicU64 = AtomicU64::new(0);
/// The composer's toggle has it off for now (the plugin stays on).
static PAUSED: AtomicBool = AtomicBool::new(false);
static PAUSED_LOADED: std::sync::Once = std::sync::Once::new();

/// Called with the attachment (the writer's first argument) before Discord
/// writes it out.
extern "win64" fn before_write(attachment: *const u8) {
    if !ON.load(Ordering::Relaxed) || PAUSED.load(Ordering::Relaxed) {
        return;
    }
    let _ = std::panic::catch_unwind(|| unsafe { rename(attachment) });
}

/// # Safety
/// `attachment` is the writer's first argument; nothing is read before it's
/// checked.
unsafe fn rename(attachment: *const u8) {
    let Some(l) = LAYOUT.get() else { return };
    let field = l.field as usize;
    let reach = field + l.ptr.max(l.len) as usize + 8;
    if attachment.is_null() || !readable(attachment, reach) {
        return;
    }
    let text = attachment.add(field);
    let p = std::ptr::read_unaligned(text.add(l.ptr as usize) as *const *mut u8);
    let n = std::ptr::read_unaligned(text.add(l.len as usize) as *const usize);
    if p.is_null() || n == 0 || n > MAX_NAME || !readable(p, n) || !writable(p, n) {
        return;
    }
    let name = std::slice::from_raw_parts(p, n);
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ (p as u64).rotate_left(17)
        ^ RENAMED
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let new = anonymised(name, seed);
    if new.len() == n {
        std::ptr::copy_nonoverlapping(new.as_ptr(), p, n);
    }
}

// Save the argument registers, let `before_write` see the attachment (rcx),
// restore them, and go on into Discord's writer as if called directly.
std::arch::global_asm!(
    ".text",
    ".globl cinder_upload_name_hook",
    ".p2align 4",
    "cinder_upload_name_hook:",
    ".seh_proc cinder_upload_name_hook",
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
    "call {before}",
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
    before = sym before_write,
    orig = sym ORIGINAL,
);

unsafe extern "win64" {
    fn cinder_upload_name_hook();
}

fn hook_address() -> *const () {
    cinder_upload_name_hook as *const ()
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
            let _ = LAYOUT.set(l);
            let target = module.base as usize + l.writer as usize;
            let detour = unsafe { RawDetour::new(target as *const (), hook_address()) }
                .map_err(|e| format!("can't build the upload hook: {e}"))?;
            let detour: &'static RawDetour = Box::leak(Box::new(detour));
            ORIGINAL.store(detour.trampoline() as *const () as usize, Ordering::SeqCst);
            crate::threads::enable_when_clear(&[(detour, target)])
                .map_err(|e| format!("upload hook: {e}"))?;
            log::info!(
                "uploads: found Discord's attachment writer at +{:#x} ({} ms)",
                l.writer,
                t0.elapsed().as_millis()
            );
            Ok(())
        })
        .clone()
}

/// Find the writer ahead of time (cached per Discord build).
pub(crate) fn warm_up() {
    let Some(module) = crate::image::MainModule::current() else {
        return;
    };
    let Ok(pe) = module.parse() else { return };
    if let Err(e) = locate_cached(&pe) {
        log::warn!("uploads: {e}");
    }
}

/// Plugin `by` wants file names anonymised (or not any more).
pub(crate) fn set_on(by: &str, on: bool) -> Result<(), String> {
    if on {
        install()
            .map_err(|e| format!("can't anonymise file names in this version of Discord: {e}"))?;
        PAUSED_LOADED.call_once(|| {
            PAUSED.store(
                crate::settings::Settings::load().anonymise_paused,
                Ordering::SeqCst,
            )
        });
        if let Err(e) = crate::buttons::start() {
            log::warn!("uploads: no toggle in the composer: {e}");
        }
    }
    if let Some(now) = HOLDERS.set(by, on) {
        log::info!(
            "uploads: file names {}",
            if now { "anonymised" } else { "kept" }
        );
    }
    Ok(())
}

/// Plugin `by` stopped.
pub(crate) fn release(by: &str) {
    let _ = set_on(by, false);
}

/// Whether a plugin has file names anonymised (the toggle shows then).
pub(crate) fn active() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Whether the composer's toggle has it off for now.
pub(crate) fn paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}

/// The composer's toggle: anonymise (or keep names) from now on. Saved.
pub(crate) fn set_paused(paused: bool) {
    PAUSED.store(paused, Ordering::SeqCst);
    log::info!(
        "uploads: file names {} (composer toggle)",
        if paused { "kept" } else { "anonymised" }
    );
    let mut s = crate::settings::Settings::load();
    s.anonymise_paused = paused;
    if let Err(e) = s.save() {
        log::warn!("uploads: couldn't save the toggle: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_their_length_and_extension() {
        for name in [
            &b"Screenshot 2026-12-16 at 21.04.png"[..],
            b"a.png",
            b"no-extension",
            b"archive.tar.gz",
            b".hidden",
            b"weird.ext with space",
        ] {
            let out = anonymised(name, 42);
            assert_eq!(out.len(), name.len(), "{}", String::from_utf8_lossy(name));
            assert!(std::str::from_utf8(&out).is_ok());
            assert_ne!(out, name);
        }
        assert!(anonymised(b"Screenshot 2026.png", 1).ends_with(b".png"));
        assert!(anonymised(b"archive.tar.gz", 1).ends_with(b".gz"));
        // A name in another script: bytes become letters, still valid UTF-8.
        let s = "фото.jpg".as_bytes();
        let out = anonymised(s, 7);
        assert_eq!(out.len(), s.len());
        assert!(out.ends_with(b".jpg") && out.is_ascii());
        // Different seeds, different names.
        assert_ne!(anonymised(b"photo.png", 1), anonymised(b"photo.png", 2));
    }

    #[test]
    fn cache_round_trip() {
        let l = Located {
            writer: 0xb40c66e,
            field: 0x28,
            ptr: 8,
            len: 0x10,
        };
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(parse("zz"), None);
    }

    /// A Rust `String` with its text in a buffer of ours: the hook's rewrite
    /// replaces the text in place, same length.
    #[test]
    fn the_name_is_rewritten_in_place() {
        let mut text = b"holiday photo.jpeg".to_vec();
        let mut attachment = [0u64; 12];
        // filename at +0x28: { cap, ptr, len }.
        attachment[5] = text.len() as u64;
        attachment[6] = text.as_mut_ptr() as u64;
        attachment[7] = text.len() as u64;
        let _ = LAYOUT.set(Located {
            writer: 0,
            field: 0x28,
            ptr: 8,
            len: 0x10,
        });
        unsafe { rename(attachment.as_ptr() as *const u8) };
        assert_eq!(text.len(), 18);
        assert!(text.ends_with(b".jpeg"));
        assert_ne!(&text[..13], b"holiday photo");
        unsafe { rename(std::ptr::null()) }; // ignored
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_attachment_writer() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let t0 = std::time::Instant::now();
        let l = locate(&pe).unwrap();
        println!("{l:x?} ({} ms)", t0.elapsed().as_millis());
        assert!(verify(&pe, &l));
    }
}
