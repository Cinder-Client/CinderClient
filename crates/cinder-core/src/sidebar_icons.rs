//! icons for the cinder rows in discord's settings sidebar
//!
//! the sidebar picks icons from a u16 table indexed by page (lea rcx,[rip+table];
//! mov si,[rcx+rax*2]), values index the client's icon set. icon names are compiled
//! in as one space separated list in the same order, so indices get found by name
//! the sidebar's lea gets repointed at a patched copy, original table untouched
//! cosmetic only, if anything doesn't check out the rows keep discord's icons

use crate::sidebar_rows::ROWS;
use crate::{image, paths};
use cinder_locator::{unwind::FunctionTable, Pe};

const ICONS: [&str; 2] = ["PuzzlePiece", "PaintbrushThick"];
const _: () = assert!(ICONS.len() == ROWS.len());

const NAMES_ANCHOR: &[u8] = b"A Accessibility Achievements Activities ";
/// phoenix has ~700
const MIN_NAMES: usize = 200;
const NAMES_SPAN: usize = 64 * 1024;
/// pages are < 64
const ENTRIES: usize = 64;
const SIDEBAR_SPAN: usize = 0x10000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    pub table: u32,
    pub lea: u32,
    pub icons: [u16; ICONS.len()],
    pub names: u32,
}

fn names_at(list: &[u8]) -> Vec<&[u8]> {
    // not nul terminated, the last name runs into the next string so drop it
    let end = list
        .iter()
        .position(|&b| !(b.is_ascii_alphanumeric() || b == b' '))
        .unwrap_or(list.len());
    let mut names: Vec<&[u8]> = list[..end].split(|&b| b == b' ').collect();
    names.pop();
    names
}

/// indices every copy of the name list agrees on + how many icons there are
fn icon_indices(pe: &Pe) -> Result<([u16; ICONS.len()], usize, u32), String> {
    let mut answers = Vec::new();
    for s in pe
        .sections
        .iter()
        .filter(|s| !s.is_executable() && !s.is_writable())
    {
        let Some(bytes) = pe.section_bytes(s) else {
            continue;
        };
        for at in memchr::memmem::find_iter(bytes, NAMES_ANCHOR) {
            let rva = s.virtual_address + at as u32;
            let names = names_at(&bytes[at..(at + NAMES_SPAN).min(bytes.len())]);
            if names.len() < MIN_NAMES {
                continue;
            }
            let mut icons = [0u16; ICONS.len()];
            for (slot, want) in icons.iter_mut().zip(ICONS) {
                let mut hits = names
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| **n == want.as_bytes());
                let (Some((i, _)), None) = (hits.next(), hits.next()) else {
                    return Err(format!("icon {want} isn't named exactly once"));
                };
                *slot = u16::try_from(i).map_err(|_| "too many icons")?;
            }
            answers.push((icons, names.len(), rva));
        }
    }
    // copies can run into different text, compare only my icons, the shortest gives the count
    let Some(&(icons, _, rva)) = answers.first() else {
        return Err("no icon name list".into());
    };
    if answers.iter().any(|&(i, ..)| i != icons) {
        return Err("the icon name lists disagree".into());
    }
    Ok((
        icons,
        answers.iter().map(|&(_, n, _)| n).min().unwrap_or(0),
        rva,
    ))
}

/// lea r64,[rip+T] followed right away by mov r16,[r64+idx*2]: (lea rva, T)
fn table_leas(code: &[u8], code_rva: u32, lo: usize, hi: usize) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for i in lo..hi.min(code.len().saturating_sub(11)) {
        let rex = code[i];
        let m = code[i + 2];
        if !matches!(rex, 0x48 | 0x4c) || code[i + 1] != 0x8d || m & 0xc7 != 0x05 {
            continue;
        }
        let reg = ((m >> 3) & 7) | if rex & 4 != 0 { 8 } else { 0 };
        // 66 [rex] 8b modrm sib: mod=00 rm=100, scale 2, base = reg
        let load = &code[i + 7..i + 12];
        let (rex2, rest) = match load[1] {
            r @ 0x40..=0x4f => (r, &load[2..]),
            _ => (0, &load[1..]),
        };
        if load[0] != 0x66 || rest[0] != 0x8b || rest[1] & 0xc7 != 0x04 {
            continue;
        }
        let Some(&sib) = rest.get(2) else { continue };
        let base = (sib & 7) | if rex2 & 1 != 0 { 8 } else { 0 };
        if sib >> 6 != 1 || base != reg {
            continue;
        }
        let disp = i32::from_le_bytes(code[i + 3..i + 7].try_into().unwrap());
        let rva = code_rva + i as u32;
        if let Ok(t) = u32::try_from(rva as i64 + 7 + disp as i64) {
            out.push((rva, t));
        }
    }
    out
}

fn entries_ok(pe: &Pe, table: u32, pages: &[u8], count: usize) -> bool {
    let n = pages.iter().copied().max().unwrap_or(0) as usize + 1;
    pe.read_rva(table, n * 2).is_some_and(|b| {
        b.as_chunks::<2>()
            .0
            .iter()
            .all(|&c| (u16::from_le_bytes(c) as usize) < count)
    })
}

fn locate(pe: &Pe, sidebar: u32, pages: &[u8]) -> Result<Located, String> {
    let (icons, count, names) = icon_indices(pe)?;
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let text = pe.section_by_name(".text").ok_or("no .text section")?;
    let tva = text.virtual_address;
    let code = pe.section_bytes(text).ok_or("can't read .text")?;
    let lo = (sidebar - tva) as usize;
    let found: Vec<(u32, u32)> = table_leas(code, tva, lo, lo + SIDEBAR_SPAN)
        .into_iter()
        .filter(|&(lea, _)| ft.function_start(lea) == Some(sidebar))
        .filter(|&(_, t)| entries_ok(pe, t, pages, count))
        .collect();
    let &[(lea, table)] = found.as_slice() else {
        return Err(format!(
            "expected one sidebar icon table, found {}",
            found.len()
        ));
    };
    Ok(Located {
        table,
        lea,
        icons,
        names,
    })
}

fn verify(pe: &Pe, pages: &[u8], l: &Located) -> bool {
    let Some(list) = pe.read_to_section_end(l.names, NAMES_SPAN) else {
        return false;
    };
    let names = names_at(list);
    let lea_ok = pe
        .read_rva(l.lea, 12)
        .is_some_and(|c| table_leas(c, l.lea, 0, 1) == [(l.lea, l.table)]);
    list.starts_with(NAMES_ANCHOR)
        && names.len() >= MIN_NAMES
        && lea_ok
        && l.icons
            .iter()
            .zip(ICONS)
            .all(|(&i, want)| names.get(i as usize) == Some(&want.as_bytes()))
        && entries_ok(pe, l.table, pages, names.len())
}

fn format(l: &Located) -> String {
    format!(
        "{:x} {:x} {:x} {:x} {:x}",
        l.table, l.lea, l.names, l.icons[0], l.icons[1]
    )
}

fn parse(t: &str) -> Option<Located> {
    let v: Vec<u32> = t
        .split_whitespace()
        .map(|s| u32::from_str_radix(s, 16).ok())
        .collect::<Option<_>>()?;
    let &[table, lea, names, a, b] = v.as_slice() else {
        return None;
    };
    Some(Located {
        table,
        lea,
        names,
        icons: [u16::try_from(a).ok()?, u16::try_from(b).ok()?],
    })
}

pub(crate) fn locate_cached(pe: &Pe, sidebar: u32, pages: &[u8]) -> Result<Located, String> {
    let cache = pe.build_id().and_then(|b| {
        paths::root().map(|r| r.join("cache").join(format!("sidebar-icons-{b}.txt")))
    });
    if let Some(path) = &cache {
        if let Some(l) = std::fs::read_to_string(path)
            .ok()
            .as_deref()
            .and_then(parse)
        {
            if verify(pe, pages, &l) {
                return Ok(l);
            }
        }
    }
    let l = locate(pe, sidebar, pages)?;
    if let Some(path) = &cache {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format(&l));
    }
    Ok(l)
}

fn build(original: &[u8], pages: &[u8], icons: &[u16]) -> Vec<u8> {
    let mut table = original.to_vec();
    for (&p, &icon) in pages.iter().zip(icons) {
        let at = p as usize * 2;
        table[at..at + 2].copy_from_slice(&icon.to_le_bytes());
    }
    table
}

/// runs from DllMain (see sidebar_hook::install)
pub(crate) fn install(
    pe: &Pe,
    l: &Located,
    module_base: usize,
    module_size: usize,
    pages: &[u8],
) -> Result<(), String> {
    if pages.len() != ICONS.len() || pages.iter().any(|&p| p as usize >= ENTRIES) {
        return Err("wrong pages for Cinder's icons".into());
    }
    let original = pe
        .read_rva(l.table, ENTRIES * 2)
        .ok_or("can't read the icon table")?;
    let table = build(original, pages, &l.icons);
    let new = image::alloc_near(module_base + module_size, table.len(), 1 << 30)
        .ok_or("no memory near Discord's code for the icon table")?;
    let disp = i32::try_from(new as i64 - (module_base as i64 + l.lea as i64 + 7))
        .map_err(|_| "the new icon table is out of reach")?;
    unsafe {
        std::ptr::copy_nonoverlapping(table.as_ptr(), new as *mut u8, table.len());
        image::protect_readonly(new, table.len());
        image::write_code(module_base, l.lea + 3, &disp.to_le_bytes())?;
    }
    log::info!(
        "sidebar: Cinder's rows have their own icons ({})",
        ICONS.join(", ")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cinder_locator::Backing;

    #[test]
    fn names_split_and_the_run_on_last_one_is_dropped() {
        let list = b"A Accessibility Bell YoutubeNeutralmana-plus/marquee";
        assert_eq!(names_at(list), vec![&b"A"[..], b"Accessibility", b"Bell"]);
    }

    #[test]
    fn icon_table_lea_is_found() {
        let code = [
            0x48, 0x8d, 0x0d, 0x00, 0x01, 0, 0, 0x66, 0x8b, 0x34, 0x41, //
            0x48, 0x8d, 0x0d, 0x00, 0x01, 0, 0, 0x8b, 0x34, 0x81, 0x90, 0x90, 0x90, 0x90, 0x90,
            0x90,
        ];
        assert_eq!(
            table_leas(&code, 0x1000, 0, code.len()),
            vec![(0x1000, 0x1000 + 7 + 0x100)]
        );
    }

    #[test]
    fn our_pages_get_our_icons() {
        let original: Vec<u8> = (0u16..8).flat_map(|i| (i * 10).to_le_bytes()).collect();
        let t = build(&original, &[6, 7], &[506, 431]);
        let at = |p: usize| u16::from_le_bytes([t[p * 2], t[p * 2 + 1]]);
        assert_eq!((at(5), at(6), at(7)), (50, 506, 431));
    }

    #[test]
    #[ignore]
    fn real_icon_table() {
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
        let pages = crate::sidebar::unused_pages(&pe, pe.image_base).unwrap();
        let pages = &pages[..ROWS.len()];
        let t0 = std::time::Instant::now();
        let l = locate(&pe, sidebar, pages).unwrap();
        println!(
            "icon table {:x} via lea {:x}, icons {:?} ({} ms)",
            l.table,
            l.lea,
            l.icons,
            t0.elapsed().as_millis()
        );
        let t0 = std::time::Instant::now();
        assert!(verify(&pe, pages, &l), "what locate found must verify");
        println!("verified in {} us", t0.elapsed().as_micros());
        assert_eq!(parse(&format(&l)), Some(l));
    }
}
