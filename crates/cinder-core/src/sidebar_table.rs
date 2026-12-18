//! Discord's desktop settings sidebar.
//!
//! The sidebar is drawn from a compiled table of sections, not from the
//! settings tree in `sidebar.rs` (the tree only feeds the settings search).
//! Each 0x40-byte entry is `(flag u64, i18n key &str, English text &str,
//! key hash u64, pages &[u8])`. A page is one of the client's compiled
//! settings pages: its label, icon and content are chosen by matching on it.
//!
//! We give the function that draws the sidebar a copy of the table with a
//! Cinder section added before the last section ("Other"). Three things in
//! that function name the table, and all three must be found exactly:
//! - `lea r, [table]`, once or more: repointed at the copy.
//! - `cmp r, N*0x40`, the loop bound: raised by one entry.
//! - `cmp r, N-1`, just before `lea r, [table + (N-1)*0x40]`: the index of
//!   "Other". Log Out goes under that header without drawing it again when
//!   "Other" was the last section drawn, so it moves up by one with ours in
//!   front. The `lea` of that entry itself stays: the bytes are the same.
//!
//! Other users of the table (choosing which page settings open on) keep the
//! original, so they never see Cinder's section.

use crate::{image, paths};
use cinder_locator::{scan::find_bytes, unwind::FunctionTable, Pe};

const ENTRY: usize = 0x40;
const OFF_KEY: usize = 0x08;
const OFF_TEXT: usize = 0x18;
const OFF_HASH: usize = 0x28;
const OFF_PAGES: usize = 0x30;
const ANCHOR_KEY: &[u8] = b"USER_SETTINGS_EXPERIENCE_SECTION";
/// Bytes either side of a table `lea` searched for the instructions that go
/// with it.
const WINDOW: usize = 0x80;

/// Our section: (i18n key, English text).
const SECTION: (&str, &str) = ("CINDER_SECTION", "Cinder");

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    pub table: u32,
    pub count: usize,
    /// `lea r, [table]` in the sidebar function.
    pub base_leas: Vec<u32>,
    /// Where the imm32 of `cmp r, count*0x40` is.
    pub bound_imm: u32,
    /// Where the imm8 of `cmp r, count-1` is.
    pub last_imm: u32,
}

fn word(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

fn rva_of(ptr: u64, ptr_base: u64) -> Option<u32> {
    u32::try_from(ptr.checked_sub(ptr_base)?).ok()
}

/// The (key, pages) of the section entry at `rva`, if it looks like one.
fn entry<'a>(pe: &'a Pe, ptr_base: u64, rva: u32) -> Option<(&'a str, &'a [u8])> {
    let e = pe.read_rva(rva, ENTRY)?;
    if word(e, 0) > 1 {
        return None;
    }
    let text = |off: usize| -> Option<&'a str> {
        let len = word(e, off + 8) as usize;
        if !(1..=64).contains(&len) {
            return None;
        }
        std::str::from_utf8(pe.read_rva(rva_of(word(e, off), ptr_base)?, len)?).ok()
    };
    let key = text(OFF_KEY)?;
    text(OFF_TEXT)?;
    if !key
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        return None;
    }
    let n = word(e, OFF_PAGES + 8) as usize;
    if !(1..=32).contains(&n) {
        return None;
    }
    let pages = pe.read_rva(rva_of(word(e, OFF_PAGES), ptr_base)?, n)?;
    pages.iter().all(|&p| p < 64).then_some((key, pages))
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

/// Every table that looks like the section table. Discord has more than one
/// copy; [`locate`] keeps the one the sidebar draws.
fn find_tables(pe: &Pe, ptr_base: u64) -> Vec<(u32, usize)> {
    let mut found = Vec::new();
    for s in find_bytes(pe, ANCHOR_KEY, &[".rdata"]) {
        let mut needle = [0u8; 16];
        needle[..8].copy_from_slice(&(ptr_base + s.rva as u64).to_le_bytes());
        needle[8..].copy_from_slice(&(ANCHOR_KEY.len() as u64).to_le_bytes());
        for h in find_bytes(pe, &needle, &[".rdata"]) {
            let Some(at) = h.rva.checked_sub(OFF_KEY as u32) else {
                continue;
            };
            if entry(pe, ptr_base, at).is_none() {
                continue;
            }
            let (start, n) = run(pe, ptr_base, at);
            if n >= 3 {
                found.push((start, n));
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// Target of a RIP-relative `lea r64, [rip+disp32]` at `i`, if there is one.
fn lea_target(code: &[u8], code_rva: u32, i: usize) -> Option<u32> {
    if i + 7 > code.len()
        || !matches!(code[i], 0x48 | 0x4c)
        || code[i + 1] != 0x8d
        || code[i + 2] & 0xc7 != 0x05
    {
        return None;
    }
    let disp = i32::from_le_bytes(code[i + 3..i + 7].try_into().unwrap());
    u32::try_from(code_rva as i64 + i as i64 + 7 + disp as i64).ok()
}

/// Offsets of `cmp r64, imm` (register operand) in `code[lo..hi]` whose
/// immediate is `value`; returns where each immediate starts. `wide` picks
/// the imm32 form (`81 /7`), otherwise the imm8 form (`83 /7`).
fn cmp_imm(code: &[u8], lo: usize, hi: usize, value: u32, wide: bool) -> Vec<usize> {
    let (op, size) = if wide { (0x81, 4) } else { (0x83, 1) };
    let hi = hi.min(code.len().saturating_sub(3 + size - 1));
    (lo..hi)
        .filter(|&i| {
            matches!(code[i], 0x48 | 0x49) && code[i + 1] == op && code[i + 2] & 0xf8 == 0xf8 && {
                let imm = &code[i + 3..i + 3 + size];
                if wide {
                    u32::from_le_bytes(imm.try_into().unwrap()) == value
                } else {
                    imm[0] as u32 == value
                }
            }
        })
        .map(|i| i + 3)
        .collect()
}

pub(crate) fn locate(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let tables = find_tables(pe, ptr_base);
    if tables.is_empty() {
        return Err("Discord's sidebar section table wasn't found".into());
    }
    let mut hits = Vec::new();
    let mut misses = Vec::new();
    for (table, count) in tables {
        match sites(pe, table, count) {
            Ok(l) => hits.push(l),
            Err(e) => misses.push(format!("{table:x}: {e}")),
        }
    }
    match hits.len() {
        1 => Ok(hits.remove(0)),
        0 => Err(format!(
            "no section table is the sidebar's ({})",
            misses.join("; ")
        )),
        n => Err(format!(
            "{n} section tables look like the sidebar's; refusing to guess"
        )),
    }
}

/// The sidebar function's uses of the table at `table`, if it has them.
fn sites(pe: &Pe, table: u32, count: usize) -> Result<Located, String> {
    let last = table + ((count - 1) * ENTRY) as u32;
    let text = pe.section_by_name(".text").ok_or("no .text section")?;
    let code = pe.section_bytes(text).ok_or("can't read .text")?;
    let tva = text.virtual_address;
    let ft = FunctionTable::new(pe).ok_or("no function table")?;

    let mut to_base = Vec::new();
    let mut to_last = Vec::new();
    for i in memchr::memchr_iter(0x8d, code).filter_map(|j| j.checked_sub(1)) {
        match lea_target(code, tva, i) {
            Some(t) if t == table => to_base.push(i),
            Some(t) if t == last => to_last.push(i),
            _ => {}
        }
    }
    // The sidebar function is the one that names the last section.
    let &[last_lea] = to_last.as_slice() else {
        return Err(format!(
            "expected one use of the last sidebar section, found {}",
            to_last.len()
        ));
    };
    let func = ft
        .function_start(tva + last_lea as u32)
        .ok_or("the sidebar function has no unwind data")?;
    let base_leas: Vec<usize> = to_base
        .into_iter()
        .filter(|&i| ft.function_start(tva + i as u32) == Some(func))
        .collect();
    if base_leas.is_empty() {
        return Err("the sidebar function doesn't load the section table".into());
    }

    let mut bounds: Vec<usize> = base_leas
        .iter()
        .flat_map(|&i| {
            cmp_imm(
                code,
                i.saturating_sub(WINDOW),
                i + WINDOW,
                (count * ENTRY) as u32,
                true,
            )
        })
        .collect();
    bounds.sort_unstable();
    bounds.dedup();
    let &[bound] = bounds.as_slice() else {
        return Err(format!(
            "expected one sidebar loop bound, found {}",
            bounds.len()
        ));
    };
    let lasts = cmp_imm(
        code,
        last_lea.saturating_sub(WINDOW),
        last_lea,
        (count - 1) as u32,
        false,
    );
    let &[last_cmp] = lasts.as_slice() else {
        return Err(format!(
            "expected one check for the last sidebar section, found {}",
            lasts.len()
        ));
    };

    Ok(Located {
        table,
        count,
        base_leas: base_leas.into_iter().map(|i| tva + i as u32).collect(),
        bound_imm: tva + bound as u32,
        last_imm: tva + last_cmp as u32,
    })
}

/// Do the cached sites still say what [`locate`] found?
fn verify(pe: &Pe, ptr_base: u64, l: &Located) -> bool {
    let read = |rva: u32, n: usize| pe.read_rva(rva, n);
    let lea_ok = |rva: u32| read(rva, 7).is_some_and(|c| lea_target(c, rva, 0) == Some(l.table));
    run(pe, ptr_base, l.table) == (l.table, l.count)
        && !l.base_leas.is_empty()
        && l.base_leas.iter().all(|&r| lea_ok(r))
        && read(l.bound_imm, 4)
            .is_some_and(|b| u32::from_le_bytes(b.try_into().unwrap()) == (l.count * ENTRY) as u32)
        && read(l.last_imm, 1).is_some_and(|b| b[0] as usize == l.count - 1)
}

fn format(l: &Located) -> String {
    let leas: Vec<String> = l.base_leas.iter().map(|r| format!("{r:x}")).collect();
    format!(
        "{:x} {:x} {:x} {:x} {}",
        l.table,
        l.count,
        l.bound_imm,
        l.last_imm,
        leas.join(" ")
    )
}

fn parse(t: &str) -> Option<Located> {
    let v: Vec<u32> = t
        .split_whitespace()
        .map(|s| u32::from_str_radix(s, 16).ok())
        .collect::<Option<_>>()?;
    let [table, count, bound_imm, last_imm, leas @ ..] = v.as_slice() else {
        return None;
    };
    Some(Located {
        table: *table,
        count: *count as usize,
        bound_imm: *bound_imm,
        last_imm: *last_imm,
        base_leas: leas.to_vec(),
    })
}

/// [`locate`], with a per-build cache that is re-verified before use.
pub(crate) fn locate_cached(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let cache = pe.build_id().and_then(|b| {
        paths::root().map(|r| r.join("cache").join(format!("sidebar-table-{b}.txt")))
    });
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

/// The function that draws the sidebar.
pub(crate) fn function_of(pe: &Pe, l: &Located) -> Result<u32, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let lea = *l.base_leas.first().ok_or("no sidebar sites")?;
    ft.function_start(lea)
        .ok_or_else(|| "the sidebar function has no unwind data".into())
}

/// Every page some section of the table lists.
pub(crate) fn section_pages(pe: &Pe, ptr_base: u64, l: &Located) -> Vec<u8> {
    (0..l.count)
        .filter_map(|i| entry(pe, ptr_base, l.table + (i * ENTRY) as u32))
        .flat_map(|(_, pages)| pages.iter().copied())
        .collect()
}

/// FNV-1a, for our section's key hash: Discord's catalogue has no entry for
/// it, so the English text is shown.
fn key_hash(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The new table: Discord's sections with ours before the last one.
/// `template` is an entry of Discord's to copy the flag from.
fn build(original: &[u8], count: usize, template: usize, pages: &'static [u8]) -> Vec<u8> {
    let mut ours = original[template * ENTRY..(template + 1) * ENTRY].to_vec();
    let mut put = |off: usize, v: u64| ours[off..off + 8].copy_from_slice(&v.to_le_bytes());
    put(OFF_KEY, SECTION.0.as_ptr() as u64);
    put(OFF_KEY + 8, SECTION.0.len() as u64);
    put(OFF_TEXT, SECTION.1.as_ptr() as u64);
    put(OFF_TEXT + 8, SECTION.1.len() as u64);
    put(OFF_HASH, key_hash(SECTION.0));
    put(OFF_PAGES, pages.as_ptr() as u64);
    put(OFF_PAGES + 8, pages.len() as u64);

    let split = (count - 1) * ENTRY;
    let mut table = Vec::with_capacity((count + 1) * ENTRY);
    table.extend_from_slice(&original[..split]);
    table.extend_from_slice(&ours);
    table.extend_from_slice(&original[split..count * ENTRY]);
    table
}

/// Give the sidebar a copy of the table with Cinder's section showing
/// `pages`. Call before any of Discord's code runs.
pub(crate) fn install(
    pe: &Pe,
    l: &Located,
    module_base: usize,
    module_size: usize,
    pages: &'static [u8],
) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let original = pe
        .read_rva(l.table, l.count * ENTRY)
        .ok_or("can't read the sidebar table")?;
    let template = (0..l.count)
        .find(|&i| {
            entry(pe, module_base as u64, l.table + (i * ENTRY) as u32)
                .is_some_and(|(k, _)| k.as_bytes() == ANCHOR_KEY)
        })
        .ok_or("no section to copy")?;
    let table = build(original, l.count, template, pages);

    let new = image::alloc_near(module_base + module_size, table.len(), 1 << 30)
        .ok_or("no memory near Discord's code for the sidebar table")?;
    // Every patched value must fit before anything is written.
    let mut writes: Vec<(u32, Vec<u8>)> = Vec::new();
    for &r in &l.base_leas {
        let disp = i32::try_from(new as i64 - (module_base as i64 + r as i64 + 7))
            .map_err(|_| "the new sidebar table is out of reach")?;
        writes.push((r + 3, disp.to_le_bytes().to_vec()));
    }
    writes.push((
        l.bound_imm,
        (((l.count + 1) * ENTRY) as u32).to_le_bytes().to_vec(),
    ));
    let last = u8::try_from(l.count).map_err(|_| "too many sidebar sections")?;
    writes.push((l.last_imm, vec![last]));

    unsafe {
        std::ptr::copy_nonoverlapping(table.as_ptr(), new as *mut u8, table.len());
        image::protect_readonly(new, table.len());
        for (rva, bytes) in &writes {
            image::write_code(module_base, *rva, bytes)?;
        }
    }
    log::info!(
        "sidebar: Cinder section added to the sidebar ({} sections, {} site(s), {} ms)",
        l.count + 1,
        writes.len(),
        t0.elapsed().as_millis()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cinder_locator::Backing;

    #[test]
    fn cmp_immediates_are_found_only_in_cmp() {
        // cmp rsi,180h ; mov ecx,180h ; cmp rbx,5 ; add rbx,5
        let code = [
            0x48, 0x81, 0xfe, 0x80, 0x01, 0x00, 0x00, 0xb9, 0x80, 0x01, 0x00, 0x00, 0x48, 0x83,
            0xfb, 0x05, 0x48, 0x83, 0xc3, 0x05,
        ];
        assert_eq!(cmp_imm(&code, 0, code.len(), 0x180, true), vec![3]);
        assert_eq!(cmp_imm(&code, 0, code.len(), 5, false), vec![15]);
        assert!(cmp_imm(&code, 0, code.len(), 6, false).is_empty());
    }

    #[test]
    fn cache_format_roundtrips() {
        let l = Located {
            table: 0x1163ace0,
            count: 6,
            base_leas: vec![0x2f5dce, 0x2f5e9e],
            bound_imm: 0x2f5dbd,
            last_imm: 0x2f7952,
        };
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(parse("1 2 3"), None);
    }

    #[test]
    fn ours_goes_before_the_last_section() {
        let mut original = vec![0u8; 3 * ENTRY];
        for (i, e) in original.chunks_mut(ENTRY).enumerate() {
            e[0] = i as u8;
            e[OFF_HASH] = 0xa0 + i as u8;
        }
        static PAGES: [u8; 2] = [11, 12];
        let t = build(&original, 3, 1, &PAGES);
        assert_eq!(t.len(), 4 * ENTRY);
        assert_eq!(&t[..2 * ENTRY], &original[..2 * ENTRY]);
        assert_eq!(&t[3 * ENTRY..], &original[2 * ENTRY..]);
        let ours = &t[2 * ENTRY..3 * ENTRY];
        assert_eq!(ours[0], 1, "flag comes from the template");
        assert_eq!(word(ours, OFF_PAGES), PAGES.as_ptr() as u64);
        assert_eq!(word(ours, OFF_PAGES + 8), 2);
        assert_eq!(word(ours, OFF_TEXT + 8), 6);
    }

    /// Against the installed Phoenix, laid out as the loader maps it. Read-only.
    #[test]
    #[ignore]
    fn real_sidebar_table() {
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
        println!("{} in {} ms", format(&l), t0.elapsed().as_millis());
        assert!(verify(&pe, pe.image_base, &l));
        for i in 0..l.count {
            let (key, pages) = entry(&pe, pe.image_base, l.table + (i * ENTRY) as u32).unwrap();
            println!("  {key}: {pages:?}");
        }
    }
}
