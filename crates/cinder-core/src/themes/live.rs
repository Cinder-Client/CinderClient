//! Switching themes while Discord runs.
//!
//! After start-up Phoenix keeps its colours, as `u32` `0xRRGGBBAA` in document
//! order, in two kinds of place:
//!
//! - the parsed theme table in its globals (`.data`): one block per theme;
//! - a few heap objects holding a copy of the active theme's palette.
//!
//! Each is a contiguous run of one theme's full colour list (~750 values,
//! ~3 KB), and we know exactly what that run holds right now (the table we last
//! wrote, or Discord's originals). So rather than relying on any address, we
//! search our own process for those exact runs and replace them with the new
//! table. A run of thousands of specific bytes doesn't occur by accident.
//!
//! Safety:
//! - memory is read with `ReadProcessMemory` on our own process, so a region
//!   freed while we scan just fails the read instead of crashing Discord;
//! - our own copies of the tables are excluded;
//! - every match must still hold the old run, checked again right before the
//!   write, with Discord's threads paused so nothing changes in between;
//! - each theme's block must be found exactly once in Discord's image, or we
//!   change nothing (Discord's layout isn't what we expect: restart instead).

use super::Table;
use crate::{image, threads::ThreadFreeze};
use memchr::memmem::Finder;
use std::time::Instant;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{RedrawWindow, RDW_ALLCHILDREN, RDW_INVALIDATE};
use windows_sys::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE, PAGE_GUARD,
    PAGE_NOACCESS, PAGE_READWRITE, PAGE_WRITECOPY,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed,
    PostMessageW, SIZE_MAXIMIZED, SIZE_RESTORED, WM_SIZE,
};

/// What a live switch did.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Theme blocks rewritten in Discord's parsed table.
    pub table_blocks: usize,
    /// Copies of the active palette rewritten on the heap.
    pub heap_copies: usize,
    /// Matches that changed before we could write them (left alone).
    pub skipped: usize,
    /// Discord windows asked to redraw.
    pub windows: usize,
    pub scanned_mb: usize,
    pub millis: u128,
}

/// Bytes read per `ReadProcessMemory` call.
const CHUNK: usize = 4 << 20;
/// Memory pages, for scanning around memory that went away mid-scan.
const PAGE: usize = 4096;

struct Hit {
    addr: usize,
    theme: usize,
    in_image: bool,
}

/// Replace every run of `current[n]` with `target[n]`, for each theme that
/// changes. `ours` are (address, byte length) ranges of our own buffers.
pub fn rewrite(current: &Table, target: &Table, ours: &[(usize, usize)]) -> Result<Report, String> {
    let module = image::MainModule::current().ok_or("can't find Discord's main module")?;
    let image_range = (module.base as usize, module.base as usize + module.size);
    let mut report = rewrite_in(image_range, current, target, ours)?;
    report.windows = repaint();
    log::info!(
        "theme live switch: {} table block(s), {} heap copie(s), {} skipped, {} MB scanned, {} window(s) redrawn, {} ms",
        report.table_blocks,
        report.heap_copies,
        report.skipped,
        report.scanned_mb,
        report.windows,
        report.millis
    );
    Ok(report)
}

/// [`rewrite`] without the redraw; `image` is the address range holding the
/// parsed table (Discord's main module).
fn rewrite_in(
    image: (usize, usize),
    current: &Table,
    target: &Table,
    ours: &[(usize, usize)],
) -> Result<Report, String> {
    let t0 = Instant::now();
    if current.len() != target.len() || current.iter().zip(target).any(|(a, b)| a.len() != b.len())
    {
        return Err("internal error: colour tables don't line up".into());
    }
    let changed: Vec<usize> = (0..current.len())
        .filter(|&n| current[n] != target[n])
        .collect();
    let mut report = Report::default();
    if changed.is_empty() {
        return Ok(report);
    }

    // Search.
    let needles: Vec<(usize, &[u8])> = changed
        .iter()
        .map(|&n| (n, as_bytes(&current[n])))
        .collect();
    let longest = needles.iter().map(|(_, b)| b.len()).max().unwrap_or(0);
    let finders: Vec<(usize, Finder)> = needles.iter().map(|&(n, b)| (n, Finder::new(b))).collect();
    let mut buf = vec![0u8; CHUNK + longest];
    let buf_range = (buf.as_ptr() as usize, buf.len());
    let mut hits: Vec<Hit> = Vec::new();
    let mut scanned = 0usize;

    // Matches in `data` (read from `pos`) that start within its first `main`
    // bytes; later ones are found again by the next window.
    let find = |pos: usize, data: &[u8], main: usize, hits: &mut Vec<Hit>| {
        for (n, f) in &finders {
            for off in f.find_iter(data) {
                if off >= main {
                    continue;
                }
                let addr = pos + off;
                let n_len = current[*n].len() * 4;
                let overlaps = |&(a, l): &(usize, usize)| addr < a + l && a < addr + n_len;
                if !addr.is_multiple_of(4) || ours.iter().any(overlaps) || overlaps(&buf_range) {
                    continue;
                }
                hits.push(Hit {
                    addr,
                    theme: *n,
                    in_image: addr >= image.0 && addr < image.1,
                });
            }
        }
    };
    for (base, size) in writable_regions(image) {
        let end = base + size;
        let mut pos = base;
        while pos < end {
            let main = (end - pos).min(CHUNK);
            let len = (end - pos).min(CHUNK + longest);
            if read(pos, &mut buf[..len]) {
                scanned += main;
                let data = &buf[..len];
                find(
                    pos,
                    data,
                    if pos + CHUNK < end { main } else { len },
                    &mut hits,
                );
            } else {
                // Part of the chunk went away (another thread freed it):
                // look at what's left, a page at a time.
                let mut page = pos;
                while page < pos + main {
                    let p_main = (pos + main - page).min(PAGE);
                    let p_len = (end - page).min(PAGE + longest);
                    // With the overlap into the next page if that's still
                    // there, else this page alone.
                    let got = if read(page, &mut buf[..p_len]) {
                        p_len
                    } else if read(page, &mut buf[..p_main]) {
                        p_main
                    } else {
                        0
                    };
                    if got > 0 {
                        scanned += p_main;
                        let whole = got == p_main || page + PAGE >= end;
                        find(
                            page,
                            &buf[..got],
                            if whole { got } else { p_main },
                            &mut hits,
                        );
                    }
                    page += PAGE;
                }
            }
            pos += CHUNK;
        }
    }
    report.scanned_mb = scanned >> 20;

    for &n in &changed {
        let in_image = hits.iter().filter(|h| h.theme == n && h.in_image).count();
        if in_image != 1 {
            return Err(format!(
                "Discord's colour table isn't laid out as Cinder expects (theme {n} found {in_image} times); \
                 restart Discord to apply the theme"
            ));
        }
    }

    // Write: pause Discord, check each match still holds the old run, replace.
    // No allocation, logging or locks while threads are paused.
    let mut check = vec![0u8; longest];
    let (mut blocks, mut heap, mut skipped) = (0usize, 0usize, 0usize);
    {
        let _freeze = ThreadFreeze::all_other_threads();
        for h in &hits {
            let old = as_bytes(&current[h.theme]);
            let new = as_bytes(&target[h.theme]);
            let check = &mut check[..old.len()];
            if read(h.addr, check) && check == old && write(h.addr, new) {
                if h.in_image {
                    blocks += 1;
                } else {
                    heap += 1;
                }
            } else {
                skipped += 1;
            }
        }
    }
    report.table_blocks = blocks;
    report.heap_copies = heap;
    report.skipped = skipped;
    report.millis = t0.elapsed().as_millis();
    Ok(report)
}

fn as_bytes(v: &[u32]) -> &[u8] {
    // u32 has no padding and Windows on x64 is little-endian, which matches
    // Phoenix's in-memory layout.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), std::mem::size_of_val(v)) }
}

fn read(addr: usize, out: &mut [u8]) -> bool {
    let mut got = 0usize;
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const _,
            out.as_mut_ptr().cast(),
            out.len(),
            &mut got,
        )
    };
    ok != 0 && got == out.len()
}

fn write(addr: usize, data: &[u8]) -> bool {
    let mut put = 0usize;
    let ok = unsafe {
        WriteProcessMemory(
            GetCurrentProcess(),
            addr as *const _,
            data.as_ptr().cast(),
            data.len(),
            &mut put,
        )
    };
    ok != 0 && put == data.len()
}

/// Committed, writable regions that may hold Discord's colours: private memory
/// (heaps) and Discord's own image. Not mapped files or shared GPU memory, and
/// not other modules (ours included).
fn writable_regions(image: (usize, usize)) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut addr = 0usize;
    loop {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let n = unsafe {
            VirtualQuery(
                addr as *const _,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if n == 0 {
            break;
        }
        let base = mbi.BaseAddress as usize;
        let size = mbi.RegionSize;
        let prot = mbi.Protect;
        let writable = prot & (PAGE_GUARD | PAGE_NOACCESS) == 0
            && (prot & 0xff == PAGE_READWRITE || prot & 0xff == PAGE_WRITECOPY);
        let in_image = base >= image.0 && base < image.1;
        if mbi.State == MEM_COMMIT
            && writable
            && (mbi.Type == MEM_PRIVATE || (mbi.Type == MEM_IMAGE && in_image))
        {
            out.push((base, size));
        }
        match base.checked_add(size) {
            Some(next) if next > addr => addr = next,
            _ => break,
        }
    }
    out
}

// --------------------------------------------------------------- repaint ---

struct Collect {
    pid: u32,
    skip: HWND,
    found: Vec<HWND>,
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
    let c = &mut *(lparam as *mut Collect);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == c.pid && hwnd != c.skip && IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 {
        c.found.push(hwnd);
    }
    1
}

/// Ask Discord's windows to lay out and draw again. A same-size `WM_SIZE`
/// makes GPUI refresh the whole window rather than reuse its last frame.
fn repaint() -> usize {
    let mut c = Collect {
        pid: unsafe { GetCurrentProcessId() },
        skip: crate::ui::settings_hwnd(),
        found: Vec::new(),
    };
    unsafe { EnumWindows(Some(collect), &mut c as *mut Collect as LPARAM) };
    for &hwnd in &c.found {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            if GetClientRect(hwnd, &mut r) != 0 {
                let (w, h) = (
                    (r.right - r.left) as u32 & 0xffff,
                    (r.bottom - r.top) as u32 & 0xffff,
                );
                let kind = if IsZoomed(hwnd) != 0 {
                    SIZE_MAXIMIZED
                } else {
                    SIZE_RESTORED
                };
                PostMessageW(hwnd, WM_SIZE, kind as WPARAM, ((h << 16) | w) as LPARAM);
            }
            RedrawWindow(
                hwnd,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_ALLCHILDREN,
            );
        }
    }
    c.found.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(seed: u32) -> Vec<u32> {
        // Values unlikely to occur anywhere else in the test process.
        (0..752u32)
            .map(|i| seed ^ i.wrapping_mul(0x9E37_79B9))
            .collect()
    }

    /// Plants a "parsed table" and "heap copies" of a palette, and checks
    /// they get replaced while our own buffers are left alone.
    #[test]
    fn table_and_heap_copies_are_rewritten_and_ours_are_not() {
        let old = palette(0xC1D0_0001);
        let new: Vec<u32> = old.iter().map(|v| v ^ 0x00ff_ff00).collect();
        let current: Table = vec![old.clone()];
        let target: Table = vec![new.clone()];

        let table: Box<[u32]> = old.clone().into_boxed_slice();
        let copy_a: Box<[u32]> = old.clone().into_boxed_slice();
        let copy_b: Box<[u32]> = old.clone().into_boxed_slice();
        let image = (table.as_ptr() as usize, table.as_ptr() as usize + 752 * 4);
        let ours = [
            (current[0].as_ptr() as usize, 752 * 4),
            (old.as_ptr() as usize, 752 * 4),
        ];

        let r = rewrite_in(image, &current, &target, &ours).unwrap();
        assert_eq!(r.table_blocks, 1);
        assert!(r.heap_copies >= 2, "{r:?}");
        assert_eq!(&table[..], &new[..]);
        assert_eq!(&copy_a[..], &new[..]);
        assert_eq!(&copy_b[..], &new[..]);
        assert_eq!(current[0], old, "our own table is excluded");
        assert_eq!(old, palette(0xC1D0_0001), "our own buffers are excluded");
    }

    #[test]
    fn no_table_in_the_image_means_no_writes() {
        let old = palette(0xC1D0_0002);
        let new: Vec<u32> = old.iter().map(|v| v ^ 0x00ff_ff00).collect();
        let current: Table = vec![old.clone()];
        let target: Table = vec![new];
        let copy: Box<[u32]> = old.clone().into_boxed_slice();
        let ours = [
            (current[0].as_ptr() as usize, 752 * 4),
            (old.as_ptr() as usize, 752 * 4),
        ];

        let err = rewrite_in((0, 0), &current, &target, &ours).unwrap_err();
        assert!(err.contains("found 0 times"), "{err}");
        assert_eq!(&copy[..], &old[..]);
    }

    #[test]
    fn nothing_changed_writes_nothing() {
        let t: Table = vec![vec![1, 2, 3]];
        let r = rewrite_in((0, 0), &t, &t.clone(), &[]).unwrap();
        assert_eq!(r.table_blocks + r.heap_copies + r.skipped, 0);
    }

    #[test]
    fn regions_include_the_heap() {
        let probe = vec![0u8; 1 << 16];
        let p = probe.as_ptr() as usize;
        assert!(writable_regions((0, 0))
            .iter()
            .any(|&(b, s)| p >= b && p < b + s));
    }
}
