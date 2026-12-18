//! Make Discord treat the page Cinder borrows as Cinder's own while it shows.
//!
//! Cinder's rows borrow two of Discord's settings pages that the sidebar
//! never lists (see [`crate::sidebar_rows`]). Discord files those pages under
//! Account, with two small functions over the page number:
//!
//! - `top_level(page)`: the sidebar row to highlight. For Account's
//!   sub-pages it's Account.
//! - `parent(page)`: the page in the header's breadcrumb ("Account /
//!   Account Standing", with a back arrow), or none.
//!
//! While one of Cinder's rows is showing ([`SHOWN_ROW`]), both are hooked to
//! say that row's page is a top-level page of its own, so the sidebar
//! highlights the Cinder row, and the header shows only its title. The
//! title's label call is answered with Cinder's text through
//! [`crate::sidebar_rows`]. When Discord reaches those pages any other way,
//! nothing changes.
//!
//! Found at runtime: `top_level` is the small function the sidebar calls that
//! tests the page against a mask (`and cl, M; cmp cl, V; … cmov`); `parent` is
//! the one with the same test that answers with `setne`, and the breadcrumb is
//! the function calling the label function after asking `parent` (`call
//! parent; cmp al, 0FFh`).

use crate::paths;
use crate::sidebar_click::{NO_ROW, PAGES, SHOWN_ROW};
use crate::sidebar_rows::{call_target, TITLE_RETURN};
use cinder_locator::{unwind::FunctionTable, Pe};
use retour::RawDetour;
use std::arch::naked_asm;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// How far past the sidebar function's start its calls are looked for.
const SIDEBAR_SPAN: usize = 0x10000;
/// How much of the breadcrumb function is read.
const BREADCRUMB_SPAN: usize = 0x200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    pub top_level: u32,
    pub parent: u32,
    /// The breadcrumb function.
    pub breadcrumb: u32,
    /// Return address of its label call for the page's own title.
    pub title_return: u32,
}

/// A leaf function over the page in `cl` that starts by testing
/// `and cl, M; cmp cl, V` and returns within a few bytes, with no calls.
/// Returns (M, V, the code up to and including its `ret`).
fn page_test<'a>(pe: &Pe<'a>, f: u32) -> Option<(u8, u8, &'a [u8])> {
    let code = pe.read_rva(f, 0x20)?;
    let i = code
        .windows(6)
        .position(|w| w[0] == 0x80 && w[1] == 0xe1 && w[3] == 0x80 && w[4] == 0xf9)?;
    if i > 3 {
        return None;
    }
    let end = code.iter().position(|&b| b == 0xc3)?;
    let body = &code[..=end];
    if end < i + 6 || body.contains(&0xe8) || body.contains(&0xe9) {
        return None;
    }
    Some((code[i + 2], code[i + 5], body))
}

/// `top_level`: picks the page or a fixed one with `cmov`.
fn is_top_level(pe: &Pe, f: u32) -> Option<(u8, u8)> {
    let (m, v, body) = page_test(pe, f)?;
    body.windows(2)
        .any(|w| w[0] == 0x0f && (0x40..=0x4f).contains(&w[1]))
        .then_some((m, v))
}

/// `parent`: answers with `setne al`.
fn is_parent(pe: &Pe, f: u32) -> Option<(u8, u8)> {
    let (m, v, body) = page_test(pe, f)?;
    body.windows(3)
        .any(|w| w == [0x0f, 0x95, 0xc0])
        .then_some((m, v))
}

fn text<'a>(pe: &Pe<'a>) -> Result<(u32, &'a [u8]), String> {
    let s = pe.section_by_name(".text").ok_or("no .text section")?;
    Ok((
        s.virtual_address,
        pe.section_bytes(s).ok_or("can't read .text")?,
    ))
}

/// In the breadcrumb candidate `f`: a `call parent; cmp al, 0FFh`, then
/// exactly two label calls. Returns (parent, the second label call's return).
fn breadcrumb_shape(
    pe: &Pe,
    ft: &FunctionTable,
    f: u32,
    label: u32,
    test: (u8, u8),
) -> Option<(u32, u32)> {
    let code = pe.read_rva(f, BREADCRUMB_SPAN)?;
    let inside = |i: usize| ft.function_start(f + i as u32) == Some(f);
    let parent = (0..code.len().saturating_sub(7)).find_map(|i| {
        let t = call_target(code, f, i)?;
        (code[i + 5..i + 7] == [0x3c, 0xff] && inside(i) && is_parent(pe, t) == Some(test))
            .then_some(t)
    })?;
    let labels: Vec<u32> = (0..code.len())
        .filter(|&i| inside(i) && call_target(code, f, i) == Some(label))
        .map(|i| f + i as u32 + 5)
        .collect();
    match labels.as_slice() {
        [_, title] => Some((parent, *title)),
        _ => None,
    }
}

/// Find the three from the sidebar function and its label function.
pub(crate) fn locate(pe: &Pe, sidebar: u32, label: u32) -> Result<Located, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let (tva, code) = text(pe)?;

    let lo = (sidebar - tva) as usize;
    let hi = (lo + SIDEBAR_SPAN).min(code.len());
    let mut tops: HashSet<(u32, (u8, u8))> = HashSet::new();
    for i in memchr::memchr_iter(0xe8, &code[lo..hi]).map(|j| lo + j) {
        let Some(t) = call_target(code, tva, i) else {
            continue;
        };
        if ft.function_start(tva + i as u32) == Some(sidebar) {
            if let Some(test) = is_top_level(pe, t) {
                tops.insert((t, test));
            }
        }
    }
    let [(top_level, test)] = tops.into_iter().collect::<Vec<_>>()[..] else {
        return Err("expected one top-level page function in the sidebar".into());
    };

    let want: HashSet<u32> = [label].into();
    let mut found: HashSet<(u32, u32, u32)> = HashSet::new();
    for i in memchr::memchr_iter(0xe8, code) {
        if call_target(code, tva, i).is_none_or(|t| !want.contains(&t)) {
            continue;
        }
        let Some(f) = ft.function_start(tva + i as u32) else {
            continue;
        };
        if f == sidebar {
            continue;
        }
        if let Some((parent, title)) = breadcrumb_shape(pe, &ft, f, label, test) {
            found.insert((f, parent, title));
        }
    }
    let [(breadcrumb, parent, title_return)] = found.into_iter().collect::<Vec<_>>()[..] else {
        return Err("expected one settings breadcrumb".into());
    };
    Ok(Located {
        top_level,
        parent,
        breadcrumb,
        title_return,
    })
}

fn verify(pe: &Pe, sidebar: u32, label: u32, l: &Located) -> bool {
    let Some(ft) = FunctionTable::new(pe) else {
        return false;
    };
    let Ok((tva, code)) = text(pe) else {
        return false;
    };
    let Some(test) = is_top_level(pe, l.top_level) else {
        return false;
    };
    let lo = (sidebar - tva) as usize;
    let hi = (lo + SIDEBAR_SPAN).min(code.len());
    let sidebar_calls = (lo..hi).any(|i| {
        call_target(code, tva, i) == Some(l.top_level)
            && ft.function_start(tva + i as u32) == Some(sidebar)
    });
    sidebar_calls
        && breadcrumb_shape(pe, &ft, l.breadcrumb, label, test) == Some((l.parent, l.title_return))
}

fn format(l: &Located) -> String {
    format!(
        "{:x} {:x} {:x} {:x}\n",
        l.top_level, l.parent, l.breadcrumb, l.title_return
    )
}

fn parse(s: &str) -> Option<Located> {
    let v: Vec<u32> = s
        .split_whitespace()
        .map(|w| u32::from_str_radix(w, 16).ok())
        .collect::<Option<_>>()?;
    let [top_level, parent, breadcrumb, title_return] = v[..] else {
        return None;
    };
    Some(Located {
        top_level,
        parent,
        breadcrumb,
        title_return,
    })
}

/// [`locate`], with a per-build cache that is re-verified before use.
pub(crate) fn locate_cached(pe: &Pe, sidebar: u32, label: u32) -> Result<Located, String> {
    let cache = pe
        .build_id()
        .and_then(|b| paths::root().map(|r| r.join("cache").join(format!("page-nav-{b}.txt"))));
    if let Some(path) = &cache {
        if let Some(l) = std::fs::read_to_string(path)
            .ok()
            .as_deref()
            .and_then(parse)
        {
            if verify(pe, sidebar, label, &l) {
                return Ok(l);
            }
        }
    }
    let l = locate(pe, sidebar, label)?;
    if let Some(path) = &cache {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format(&l));
    }
    Ok(l)
}

// ----------------------------------------------------------------- hooks ---

static TOP_LEVEL: AtomicUsize = AtomicUsize::new(0);
static PARENT: AtomicUsize = AtomicUsize::new(0);
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();

/// Install the hooks (once per process), while Discord runs.
pub(crate) fn install(module_base: usize, l: &Located) -> Result<(), String> {
    INSTALLED
        .get_or_init(|| install_once(module_base, l))
        .clone()
}

fn install_once(module_base: usize, l: &Located) -> Result<(), String> {
    let build = |rva: u32,
                 hook: usize,
                 original: &AtomicUsize|
     -> Result<(&'static RawDetour, usize), String> {
        let at = module_base + rva as usize;
        let d = unsafe { RawDetour::new(at as *const (), hook as *const ()) }
            .map_err(|e| format!("can't build a page hook: {e}"))?;
        let d: &'static RawDetour = Box::leak(Box::new(d));
        original.store(d.trampoline() as *const () as usize, Ordering::SeqCst);
        Ok((d, at))
    };
    let hooks = [
        build(
            l.top_level,
            top_level_shim as *const () as usize,
            &TOP_LEVEL,
        )?,
        build(l.parent, parent_shim as *const () as usize, &PARENT)?,
    ];
    crate::threads::enable_when_clear(&hooks).map_err(|e| format!("page hooks: {e}"))?;
    TITLE_RETURN.store(module_base + l.title_return as usize, Ordering::SeqCst);
    Ok(())
}

/// `top_level(page in cl) -> al`: the shown Cinder row's page is its own.
#[unsafe(naked)]
unsafe extern "win64" fn top_level_shim() {
    naked_asm!(
        "cmp byte ptr [rip + {shown}], 0",
        "jne 2f",
        "cmp cl, byte ptr [rip + {pages}]",
        "je 8f",
        "jmp 9f",
        "2:",
        "cmp byte ptr [rip + {shown}], 1",
        "jne 9f",
        "cmp cl, byte ptr [rip + {pages} + 1]",
        "je 8f",
        "9:",
        "jmp qword ptr [rip + {orig}]",
        "8:",
        "movzx eax, cl",
        "ret",
        shown = sym SHOWN_ROW,
        pages = sym PAGES,
        orig = sym TOP_LEVEL,
    )
}

/// `parent(page in cl) -> al` (0xFF = none): the shown Cinder row's page has none.
#[unsafe(naked)]
unsafe extern "win64" fn parent_shim() {
    naked_asm!(
        "cmp byte ptr [rip + {shown}], 0",
        "jne 2f",
        "cmp cl, byte ptr [rip + {pages}]",
        "je 8f",
        "jmp 9f",
        "2:",
        "cmp byte ptr [rip + {shown}], 1",
        "jne 9f",
        "cmp cl, byte ptr [rip + {pages} + 1]",
        "je 8f",
        "9:",
        "jmp qword ptr [rip + {orig}]",
        "8:",
        "mov al, {none}",
        "ret",
        shown = sym SHOWN_ROW,
        pages = sym PAGES,
        orig = sym PARENT,
        none = const NO_ROW,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cinder_locator::Backing;

    #[test]
    fn cache_round_trip() {
        let l = Located {
            top_level: 1,
            parent: 2,
            breadcrumb: 3,
            title_return: 4,
        };
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(parse("1 2"), None);
    }

    /// The hooks end to end, on copies of Discord's two functions made here.
    #[test]
    fn hooks_make_the_shown_page_top_level() {
        use crate::sidebar_click::NO_ROW;
        use windows_sys::Win32::System::Memory::{
            VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
        };
        let _turn = crate::page_area::TEST_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // top_level: movzx edx,cl; and cl,1Ch; cmp cl,4; mov eax,1; cmovne eax,edx; ret
        let top = [
            0x0f, 0xb6, 0xd1, 0x80, 0xe1, 0x1c, 0x80, 0xf9, 0x04, 0xb8, 1, 0, 0, 0, 0x0f, 0x45,
            0xc2, 0xc3,
        ];
        // parent: and cl,1Ch; cmp cl,4; setne al; neg al; or al,1; ret
        let parent = [
            0x80, 0xe1, 0x1c, 0x80, 0xf9, 0x04, 0x0f, 0x95, 0xc0, 0xf6, 0xd8, 0x0c, 0x01, 0xc3,
        ];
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
            std::ptr::copy_nonoverlapping(top.as_ptr(), base as *mut u8, top.len());
            std::ptr::copy_nonoverlapping(parent.as_ptr(), (base + 0x40) as *mut u8, parent.len());
        }
        PAGES[0].store(6, Ordering::SeqCst);
        PAGES[1].store(7, Ordering::SeqCst);
        install(
            base,
            &Located {
                top_level: 0,
                parent: 0x40,
                breadcrumb: 0,
                title_return: 0x80,
            },
        )
        .unwrap();
        type F = unsafe extern "win64" fn(u32) -> u32;
        let (top, parent) = unsafe {
            (
                std::mem::transmute::<usize, F>(base),
                std::mem::transmute::<usize, F>(base + 0x40),
            )
        };
        let ask = |p: u32| unsafe { (top(p) as u8, parent(p) as u8) };

        SHOWN_ROW.store(NO_ROW, Ordering::SeqCst);
        assert_eq!(ask(6), (1, 1), "Discord's own answer: under Account");
        assert_eq!(ask(7), (1, 1));
        assert_eq!(ask(3), (3, 0xff));
        SHOWN_ROW.store(0, Ordering::SeqCst);
        assert_eq!(ask(6), (6, 0xff), "Cinder's shown page is its own");
        assert_eq!(ask(7), (1, 1), "the other borrowed page isn't showing");
        assert_eq!(ask(5), (1, 1));
        SHOWN_ROW.store(1, Ordering::SeqCst);
        assert_eq!(ask(7), (7, 0xff));
        assert_eq!(ask(6), (1, 1));
        SHOWN_ROW.store(NO_ROW, Ordering::SeqCst);
        assert_eq!(TITLE_RETURN.load(Ordering::SeqCst), base + 0x80);
    }

    /// Against the installed Phoenix, laid out as the loader maps it. Read-only.
    #[test]
    #[ignore]
    fn real_page_nav() {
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
        let rows = crate::sidebar_rows::locate(&pe, sidebar).unwrap();
        let t0 = std::time::Instant::now();
        let l = locate(&pe, sidebar, rows.label).unwrap();
        println!(
            "top_level {:x}, parent {:x}, breadcrumb {:x}, title returns to {:x} ({} ms)",
            l.top_level,
            l.parent,
            l.breadcrumb,
            l.title_return,
            t0.elapsed().as_millis()
        );
        assert!(verify(&pe, sidebar, rows.label, &l));
    }
}
