//! discord's own colour themes (appearance > gradient presets: mint apple, sunset, ...)
//!
//! picking one mixes its gradient over discord's palette, which buried cinder's theme.
//! each preset is a fixed record in .rdata:
//!
//! ```text
//! 0x00 id &str   0x10 name &str   0x20 index u32
//! 0x24 stops [(0xRRGGBBAA, position %); 5]   0x4c stop count
//! 0x50 angle f32   0x54 base_mix f32 (% of the gradient mixed into the backgrounds)
//! ```
//!
//! while a cinder theme is on every preset gets the theme's background as its stops and a
//! base_mix of 0, so picking one keeps cinder's colours. no theme = discord's records back.
//! found from the first preset's id string, every record checked before anything is written.
//! phoenix has the table twice (two crates), both get the same

use super::Table;
use crate::{image, paths};
use cinder_locator::{scan::find_bytes, Pe};
use std::sync::Mutex;

pub const REC: usize = 0x68;
const OFF_ID: usize = 0x00;
const OFF_NAME: usize = 0x10;
const OFF_INDEX: usize = 0x20;
const OFF_STOPS: usize = 0x24;
const MAX_STOPS: usize = 5;
const OFF_COUNT: usize = 0x4c;
const OFF_ANGLE: usize = 0x50;
const OFF_MIX: usize = 0x54;
/// what phoenix copies of a record keep byte for byte (it fills in the rest)
pub const COPIED: usize = 0x60;
/// first preset: id then display name, back to back in a string blob
const ANCHOR: &[u8] = b"mint_appleMint Apple";
const ANCHOR_ID: usize = 10;
const MIN_PRESETS: usize = 8;
/// more copies than this and something's off
const MAX_TABLES: usize = 4;

fn word(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

fn dword(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

fn float(b: &[u8], off: usize) -> f32 {
    f32::from_bits(dword(b, off))
}

/// `text(ptr, len)` reads a string discord points at
fn valid_record(r: &[u8], text: &dyn Fn(u64, usize) -> Option<Vec<u8>>) -> bool {
    if r.len() < REC {
        return false;
    }
    let string = |off: usize, max: usize, ok: fn(u8) -> bool| {
        let len = word(r, off + 8) as usize;
        (1..=max).contains(&len)
            && text(word(r, off), len).is_some_and(|s| s.iter().all(|&b| ok(b)))
    };
    let count = dword(r, OFF_COUNT) as usize;
    let (angle, mix) = (float(r, OFF_ANGLE), float(r, OFF_MIX));
    string(OFF_ID, 32, |b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && string(OFF_NAME, 64, |b| b >= 0x20)
        && dword(r, OFF_INDEX) < 256
        && (1..=MAX_STOPS).contains(&count)
        && (0.0..=360.0).contains(&angle)
        && (0.0..=100.0).contains(&mix)
        && (0..count).all(|k| (0.0..=100.0).contains(&float(r, OFF_STOPS + k * 8 + 4)))
}

/// records valid from `at` on
fn run(pe: &Pe, ptr_base: u64, at: u32) -> usize {
    let text = |ptr: u64, len: usize| {
        let rva = u32::try_from(ptr.checked_sub(ptr_base)?).ok()?;
        pe.read_rva(rva, len).map(<[u8]>::to_vec)
    };
    let mut n = 0;
    while let Some(r) = pe.read_rva(at + (n * REC) as u32, REC) {
        if !valid_record(r, &text) {
            break;
        }
        n += 1;
    }
    n
}

fn find(pe: &Pe, ptr_base: u64) -> Result<Vec<(u32, usize)>, String> {
    let mut found = Vec::new();
    for s in find_bytes(pe, ANCHOR, &[".rdata"]) {
        let mut needle = [0u8; 16];
        needle[..8].copy_from_slice(&(ptr_base + s.rva as u64).to_le_bytes());
        needle[8..].copy_from_slice(&(ANCHOR_ID as u64).to_le_bytes());
        for h in find_bytes(pe, &needle, &[".rdata"]) {
            let at = h.rva - OFF_ID as u32;
            let n = run(pe, ptr_base, at);
            if n >= MIN_PRESETS {
                found.push((at, n));
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    match found.len() {
        0 => Err("Discord's colour theme presets weren't found in this build".into()),
        n if n > MAX_TABLES => Err(format!("found {n} preset tables; refusing to guess")),
        _ => Ok(found),
    }
}

fn locate(pe: &Pe, ptr_base: u64) -> Result<Vec<(u32, usize)>, String> {
    let cache = pe
        .build_id()
        .and_then(|b| paths::root().map(|r| r.join("cache").join(format!("presets-{b}.txt"))));
    if let Some(path) = &cache {
        let cached: Option<Vec<(u32, usize)>> = std::fs::read_to_string(path).ok().and_then(|s| {
            s.split(';')
                .map(|t| {
                    let (a, n) = t.trim().split_once(' ')?;
                    Some((u32::from_str_radix(a, 16).ok()?, n.parse::<usize>().ok()?))
                })
                .collect()
        });
        if let Some(tables) = cached {
            if (1..=MAX_TABLES).contains(&tables.len())
                && tables
                    .iter()
                    .all(|&(at, n)| n >= MIN_PRESETS && run(pe, ptr_base, at) == n)
            {
                return Ok(tables);
            }
            log::info!("theme presets: cached location is stale; searching again");
        }
    }
    let tables = find(pe, ptr_base)?;
    if let Some(path) = &cache {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let line: Vec<String> = tables.iter().map(|(at, n)| format!("{at:x} {n}")).collect();
        let _ = std::fs::write(path, line.join(";"));
    }
    Ok(tables)
}

/// every record recoloured to `colour`, gradient mix off
fn recolour(original: &[u8], colour: u32) -> Vec<u8> {
    let mut out = original.to_vec();
    for r in out.as_chunks_mut::<REC>().0 {
        let count = (dword(r, OFF_COUNT) as usize).min(MAX_STOPS);
        for k in 0..count {
            let off = OFF_STOPS + k * 8;
            r[off..off + 4].copy_from_slice(&colour.to_le_bytes());
        }
        r[OFF_MIX..OFF_MIX + 4].copy_from_slice(&0f32.to_bits().to_le_bytes());
    }
    out
}

/// the colour presets take under a theme: its darkest background, opaque
pub fn colour_for(
    original: &super::Original,
    table: &Table,
    spec: Option<&super::ThemeSpec>,
) -> Option<u32> {
    let want = if spec?.mode.as_deref() == Some("light") {
        "light"
    } else {
        "dark"
    };
    let n = original.themes.iter().position(|t| t.id == want)?;
    let i = original.themes[n]
        .tokens
        .iter()
        .position(|t| t == "background-base-lowest")?;
    Some(table.get(n)?.get(i)? | 0xff)
}

struct Located {
    addr: usize,
    original: Vec<u8>,
    current: Vec<u8>,
}

static STATE: Mutex<Option<Vec<Located>>> = Mutex::new(None);

/// one record's copied bytes before and after, for heap copies
pub struct Swap {
    pub old: Vec<u32>,
    pub new: Vec<u32>,
}

pub struct Plan {
    /// per table
    targets: Vec<Vec<u8>>,
    pub swaps: Vec<Swap>,
}

fn words(b: &[u8]) -> Vec<u32> {
    b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect()
}

/// what switching presets to `colour` (None = discord's own) changes. nothing written yet
pub fn plan(colour: Option<u32>) -> Result<Plan, String> {
    let mut st = STATE.lock().map_err(|_| "preset state is unavailable")?;
    if st.is_none() {
        let module = image::MainModule::current().ok_or("can't find Discord's main module")?;
        let pe = module
            .parse()
            .map_err(|e| format!("can't parse Discord's image: {e}"))?;
        let mut tables = Vec::new();
        for (at, n) in locate(&pe, module.base as u64)? {
            let bytes = pe
                .read_rva(at, n * REC)
                .ok_or("can't read the presets")?
                .to_vec();
            tables.push(Located {
                addr: module.base as usize + at as usize,
                current: bytes.clone(),
                original: bytes,
            });
        }
        *st = Some(tables);
    }
    let tables = st.as_ref().unwrap();
    let mut targets = Vec::new();
    let mut swaps = Vec::new();
    for t in tables {
        let target = match colour {
            Some(c) => recolour(&t.original, c),
            None => t.original.clone(),
        };
        swaps.extend(
            t.current
                .as_chunks::<REC>()
                .0
                .iter()
                .zip(target.as_chunks::<REC>().0)
                .filter(|(a, b)| a != b)
                .map(|(a, b)| Swap {
                    old: words(&a[..COPIED]),
                    new: words(&b[..COPIED]),
                }),
        );
        targets.push(target);
    }
    Ok(Plan { targets, swaps })
}

/// writes the plan into discord's tables, how many presets changed
pub fn commit(plan: Plan) -> Result<usize, String> {
    let mut st = STATE.lock().map_err(|_| "preset state is unavailable")?;
    let tables = st.as_mut().ok_or("presets weren't located")?;
    if plan.targets.len() != tables.len()
        || plan
            .targets
            .iter()
            .zip(tables.iter())
            .any(|(t, l)| t.len() != l.current.len())
    {
        return Err("internal error: preset tables don't line up".into());
    }
    let mut changed = 0;
    for (target, t) in plan.targets.iter().zip(tables.iter_mut()) {
        if *target == t.current {
            continue;
        }
        // safety: addr..+len is a located table inside the image, same length. discord only
        // reads a record when a preset gets picked, a read mid-write sees old and new colours
        unsafe { image::write_readonly(t.addr, target)? };
        t.current.copy_from_slice(target);
        changed += target.len() / REC;
    }
    Ok(changed)
}

/// my own copies of the records, never to be taken for discord's
pub fn ours() -> Vec<(usize, usize)> {
    STATE
        .lock()
        .ok()
        .and_then(|st| {
            st.as_ref().map(|tables| {
                tables
                    .iter()
                    .flat_map(|t| {
                        [
                            (t.original.as_ptr() as usize, t.original.len()),
                            (t.current.as_ptr() as usize, t.current.len()),
                        ]
                    })
                    .collect()
            })
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id_ptr: u64, count: u32, mix: f32) -> Vec<u8> {
        let mut r = vec![0u8; REC];
        r[OFF_ID..OFF_ID + 8].copy_from_slice(&id_ptr.to_le_bytes());
        r[OFF_ID + 8..OFF_ID + 16].copy_from_slice(&10u64.to_le_bytes());
        r[OFF_NAME..OFF_NAME + 8].copy_from_slice(&(id_ptr + 10).to_le_bytes());
        r[OFF_NAME + 8..OFF_NAME + 16].copy_from_slice(&10u64.to_le_bytes());
        for k in 0..count as usize {
            let off = OFF_STOPS + k * 8;
            r[off..off + 4].copy_from_slice(&0x56b6_9fffu32.to_le_bytes());
            r[off + 4..off + 8].copy_from_slice(&(k as f32 * 40.0).to_bits().to_le_bytes());
        }
        r[OFF_COUNT..OFF_COUNT + 4].copy_from_slice(&count.to_le_bytes());
        r[OFF_ANGLE..OFF_ANGLE + 4].copy_from_slice(&180f32.to_bits().to_le_bytes());
        r[OFF_MIX..OFF_MIX + 4].copy_from_slice(&mix.to_bits().to_le_bytes());
        r
    }

    fn text(ptr: u64, len: usize) -> Option<Vec<u8>> {
        let blob = b"mint_appleMint Apple";
        let at = ptr.checked_sub(0x1000)? as usize;
        blob.get(at..at + len).map(<[u8]>::to_vec)
    }

    #[test]
    fn records_are_checked() {
        assert!(valid_record(&record(0x1000, 3, 27.0), &text));
        assert!(!valid_record(&record(0x1000, 0, 27.0), &text), "no stops");
        assert!(!valid_record(&record(0x1000, 6, 27.0), &text), "too many");
        assert!(!valid_record(&record(0x1000, 3, 250.0), &text), "mix over 100");
        assert!(!valid_record(&record(0x9000, 3, 27.0), &text), "id elsewhere");
    }

    #[test]
    fn recolouring_touches_stops_and_mix_only() {
        let mut table = record(0x1000, 3, 27.0);
        table.extend(record(0x1000, 2, 50.0));
        let out = recolour(&table, 0x1122_33ff);
        for (r, o) in out.as_chunks::<REC>().0.iter().zip(table.as_chunks::<REC>().0) {
            let count = dword(r, OFF_COUNT) as usize;
            for k in 0..MAX_STOPS {
                let c = dword(r, OFF_STOPS + k * 8);
                if k < count {
                    assert_eq!(c, 0x1122_33ff);
                } else {
                    assert_eq!(c, dword(o, OFF_STOPS + k * 8), "unused stops stay");
                }
                assert_eq!(
                    dword(r, OFF_STOPS + k * 8 + 4),
                    dword(o, OFF_STOPS + k * 8 + 4),
                    "positions stay"
                );
            }
            assert_eq!(float(r, OFF_MIX), 0.0);
            assert_eq!(r[..OFF_STOPS], o[..OFF_STOPS]);
            assert_eq!(r[OFF_COUNT..OFF_MIX], o[OFF_COUNT..OFF_MIX]);
            assert_eq!(r[OFF_MIX + 4..], o[OFF_MIX + 4..]);
        }
    }

    /// CINDER_PHOENIX_EXE=path cargo test -p cinder-core -- --ignored
    #[test]
    #[ignore]
    fn real_preset_table() {
        use cinder_locator::Backing;
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let file = std::fs::read(path).unwrap();
        let on_disk = Pe::parse(&file, Backing::File).unwrap();
        let tables = find(&on_disk, on_disk.image_base).unwrap();
        for &(at, n) in &tables {
            println!("{n} presets at rva 0x{at:x}");
            assert!(n >= 20, "{n}");
            let first = on_disk.read_rva(at, REC).unwrap();
            assert_eq!(dword(first, OFF_INDEX), 0);
        }
    }
}
