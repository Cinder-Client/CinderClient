//! phoenix's embedded sound table: 32 byte records {name ptr, name len, data ptr, data len}
//! sitting in .rdata, one per "sounds/<name>.mp3"

use cinder_locator::Pe;
use std::collections::BTreeMap;

pub(crate) const RECORD: usize = 32;
const PREFIX: &[u8] = b"sounds/";
const SUFFIX: &[u8] = b".mp3";
pub(crate) const MAX_DATA: u64 = 16 << 20;

/// sound name ("message1") -> record rva
pub(crate) type Table = BTreeMap<String, u32>;

fn rdata<'a>(pe: &Pe<'a>) -> Result<(u32, &'a [u8]), String> {
    let s = pe.section_by_name(".rdata").ok_or("no .rdata section")?;
    Ok((
        s.virtual_address,
        pe.section_bytes(s).ok_or("can't read .rdata")?,
    ))
}

fn word(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// mpeg audio: id3 tag or a frame sync
pub(crate) fn looks_like_mp3(b: &[u8]) -> bool {
    b.starts_with(b"ID3") || (b.len() >= 2 && b[0] == 0xff && b[1] & 0xe0 == 0xe0)
}

/// the name a record points at, if it's a sounds/*.mp3 string
fn name_at(pe: &Pe, ptr_base: u64, ptr: u64, len: u64) -> Option<String> {
    if !(PREFIX.len() as u64 + 5..=64).contains(&len) {
        return None;
    }
    let rva = u32::try_from(ptr.checked_sub(ptr_base)?).ok()?;
    let s = pe.read_rva(rva, len as usize)?;
    if !s.starts_with(PREFIX) || !s.ends_with(SUFFIX) {
        return None;
    }
    let stem = &s[PREFIX.len()..s.len() - SUFFIX.len()];
    stem.iter()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        .then(|| String::from_utf8_lossy(stem).into_owned())
}

/// name of the record at rva if its name half still checks out (data half may be mine)
pub(crate) fn name_of(pe: &Pe, ptr_base: u64, rva: u32) -> Option<String> {
    let r = pe.read_rva(rva, RECORD)?;
    name_at(pe, ptr_base, word(r, 0), word(r, 8))
}

pub(crate) fn locate(pe: &Pe, ptr_base: u64) -> Result<Table, String> {
    let (va, bytes) = rdata(pe)?;
    let lo = ptr_base + va as u64;
    let hi = lo + bytes.len() as u64;
    let mut found: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut at = (8 - va as usize % 8) % 8;
    while at + RECORD <= bytes.len() {
        let (len, dlen) = (word(bytes, at + 8), word(bytes, at + 24));
        if !(12..=64).contains(&len) || !(100..MAX_DATA).contains(&dlen) {
            at += 8;
            continue;
        }
        let (ptr, data) = (word(bytes, at), word(bytes, at + 16));
        let inside = |p: u64, n: u64| p >= lo && p.checked_add(n).is_some_and(|e| e <= hi);
        if inside(ptr, len) && inside(data, dlen) {
            let d = &bytes[(data - lo) as usize..];
            if looks_like_mp3(d) {
                if let Some(name) = name_at(pe, ptr_base, ptr, len) {
                    found.entry(name).or_default().push(va + at as u32);
                }
            }
        }
        at += 8;
    }
    // a name seen twice is ambiguous, leave it alone
    let table: Table = found
        .into_iter()
        .filter_map(|(k, v)| (v.len() == 1).then(|| (k, v[0])))
        .collect();
    if table.len() < 10 {
        return Err(format!(
            "found {} of discord's sounds, expected dozens",
            table.len()
        ));
    }
    Ok(table)
}

pub(crate) fn verify(pe: &Pe, ptr_base: u64, t: &Table) -> bool {
    !t.is_empty()
        && t.iter()
            .all(|(k, &rva)| name_of(pe, ptr_base, rva).as_deref() == Some(k.as_str()))
}

pub(crate) fn format(t: &Table) -> String {
    let mut s = String::from("v1\n");
    for (k, rva) in t {
        s.push_str(&format!("{k} {rva:x}\n"));
    }
    s
}

pub(crate) fn parse(s: &str) -> Option<Table> {
    let mut lines = s.lines();
    if lines.next()? != "v1" {
        return None;
    }
    let mut t = Table::new();
    for l in lines {
        let (k, v) = l.split_once(' ')?;
        t.insert(k.to_string(), u32::from_str_radix(v, 16).ok()?);
    }
    (!t.is_empty()).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cinder_locator::pe::Backing;

    #[test]
    fn mp3_sniff() {
        assert!(looks_like_mp3(b"ID3\x04"));
        assert!(looks_like_mp3(&[0xff, 0xfb, 0x90]));
        assert!(!looks_like_mp3(b"RIFF"));
        assert!(!looks_like_mp3(&[0xff]));
    }

    #[test]
    fn cache_round_trips() {
        let t: Table = [
            ("message1".to_string(), 0x1234u32),
            ("call_ringing".into(), 0x40),
        ]
        .into_iter()
        .collect();
        assert_eq!(parse(&format(&t)), Some(t));
        assert_eq!(parse("v0\na 1\n"), None);
        assert_eq!(parse("v1\n"), None);
    }

    #[test]
    #[ignore]
    fn real_sound_table() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, Backing::Mapped).unwrap();
        let t0 = std::time::Instant::now();
        let t = locate(&pe, pe.image_base).unwrap();
        println!("{} sounds in {:?}", t.len(), t0.elapsed());
        for k in [
            "message1",
            "call_ringing",
            "call_calling",
            "user_join",
            "mention2",
        ] {
            assert!(t.contains_key(k), "missing {k}");
        }
        assert!(t.len() >= 80, "only {}", t.len());
        assert!(verify(&pe, pe.image_base, &t));
        println!("{}", t.keys().cloned().collect::<Vec<_>>().join(" "));
    }
}
