//! just enough zip to read a plugin package: stored or deflated files, no zip64, no
//! encryption. every name gets checked before anything comes out

use std::collections::BTreeMap;

const EOCD: u32 = 0x0605_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;
const MAX_ENTRIES: usize = 64;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// a safe name: relative, forward slashes, no `..`, no drive, nothing odd
pub(crate) fn safe_name(name: &str) -> bool {
    let bad_char =
        |c: char| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('/')
        && !name.chars().any(bad_char)
        && name
            .trim_end_matches('/')
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.ends_with(['.', ' ']))
}

/// the files in the archive by name, folders left out. `max` = biggest file unpacked
pub(crate) fn files(zip: &[u8], max: usize) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let bad = |what: &str| format!("the package isn't a usable ZIP: {what}");
    // end of central directory, from the back (a comment can follow it)
    let floor = zip.len().saturating_sub(22 + 0xffff);
    let eocd = (floor..zip.len().saturating_sub(21))
        .rev()
        .find(|&i| u32_at(zip, i) == Some(EOCD))
        .ok_or_else(|| bad("no end record"))?;
    let disk = u16_at(zip, eocd + 4).ok_or_else(|| bad("short end record"))?;
    let cd_disk = u16_at(zip, eocd + 6).ok_or_else(|| bad("short end record"))?;
    let count = u16_at(zip, eocd + 10).ok_or_else(|| bad("short end record"))? as usize;
    let cd_size = u32_at(zip, eocd + 12).ok_or_else(|| bad("short end record"))? as usize;
    let cd_at = u32_at(zip, eocd + 16).ok_or_else(|| bad("short end record"))? as usize;
    if disk != 0 || cd_disk != 0 {
        return Err(bad("split archives aren't supported"));
    }
    if count == 0xffff || cd_at == 0xffff_ffff {
        return Err(bad("ZIP64 isn't supported"));
    }
    if count > MAX_ENTRIES {
        return Err(bad(&format!("more than {MAX_ENTRIES} entries")));
    }
    if cd_at.checked_add(cd_size).is_none_or(|end| end > eocd) {
        return Err(bad("the file list points outside the file"));
    }

    let mut out = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut at = cd_at;
    for _ in 0..count {
        let short = || bad("a file entry is cut short");
        if u32_at(zip, at) != Some(CENTRAL) {
            return Err(short());
        }
        let flags = u16_at(zip, at + 8).ok_or_else(short)?;
        let method = u16_at(zip, at + 10).ok_or_else(short)?;
        let crc = u32_at(zip, at + 16).ok_or_else(short)?;
        let packed = u32_at(zip, at + 20).ok_or_else(short)? as usize;
        let size = u32_at(zip, at + 24).ok_or_else(short)? as usize;
        let name_len = u16_at(zip, at + 28).ok_or_else(short)? as usize;
        let extra_len = u16_at(zip, at + 30).ok_or_else(short)? as usize;
        let comment_len = u16_at(zip, at + 32).ok_or_else(short)? as usize;
        let local = u32_at(zip, at + 42).ok_or_else(short)? as usize;
        let name = zip.get(at + 46..at + 46 + name_len).ok_or_else(short)?;
        let name = std::str::from_utf8(name).map_err(|_| bad("a name isn't UTF-8"))?;
        at += 46 + name_len + extra_len + comment_len;

        if !safe_name(name) {
            return Err(bad(&format!("unsafe path {name:?}")));
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(bad(&format!("{name} is in it twice")));
        }
        if flags & 1 != 0 {
            return Err(bad("encrypted files aren't supported"));
        }
        if packed == 0xffff_ffff || size == 0xffff_ffff || local == 0xffff_ffff {
            return Err(bad("ZIP64 isn't supported"));
        }
        if name.ends_with('/') {
            continue;
        }
        if size > max {
            return Err(bad(&format!("{name} is bigger than {} KiB", max / 1024)));
        }
        // the local header's own name/extra lengths say where the data starts
        if u32_at(zip, local) != Some(LOCAL) {
            return Err(bad(&format!("{name} has no local header")));
        }
        let lname = u16_at(zip, local + 26).ok_or_else(short)? as usize;
        let lextra = u16_at(zip, local + 28).ok_or_else(short)? as usize;
        let start = local + 30 + lname + lextra;
        let data = zip
            .get(start..start.checked_add(packed).ok_or_else(short)?)
            .filter(|_| start + packed <= cd_at)
            .ok_or_else(|| bad(&format!("{name} runs past its place")))?;
        let bytes = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, max)
                .map_err(|_| bad(&format!("{name} doesn't unpack")))?,
            m => return Err(bad(&format!("{name} uses compression method {m}"))),
        };
        if bytes.len() != size || crc32(&bytes) != crc {
            return Err(bad(&format!("{name} doesn't match its checksum")));
        }
        out.insert(name.to_string(), bytes);
    }
    Ok(out)
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
        }
    }
    !c
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// a zip with these files, deflated when `deflate`
    pub(crate) fn make(files: &[(&str, &[u8])], deflate: bool) -> Vec<u8> {
        let (mut out, mut central) = (Vec::new(), Vec::new());
        for (name, data) in files {
            let packed = if deflate {
                miniz_oxide::deflate::compress_to_vec(data, 6)
            } else {
                data.to_vec()
            };
            let method: u16 = if deflate { 8 } else { 0 };
            let at = out.len() as u32;
            let crc = crc32(data);
            let head = |v: &mut Vec<u8>, sig: u32| {
                v.extend(sig.to_le_bytes());
                if sig == CENTRAL {
                    v.extend(20u16.to_le_bytes());
                }
                v.extend(20u16.to_le_bytes());
                v.extend(0u16.to_le_bytes());
                v.extend(method.to_le_bytes());
                v.extend([0u8; 4]);
                v.extend(crc.to_le_bytes());
                v.extend((packed.len() as u32).to_le_bytes());
                v.extend((data.len() as u32).to_le_bytes());
                v.extend((name.len() as u16).to_le_bytes());
                v.extend(0u16.to_le_bytes());
            };
            head(&mut out, LOCAL);
            out.extend(name.as_bytes());
            out.extend(&packed);
            head(&mut central, CENTRAL);
            // comment length, disk, internal and external attributes
            central.extend([0u8; 10]);
            central.extend(at.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let cd_at = out.len() as u32;
        out.extend(&central);
        out.extend(EOCD.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(cd_at.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    #[test]
    fn reads_stored_and_deflated() {
        for deflate in [false, true] {
            let z = make(
                &[("plugin.json", b"{}"), ("plugin.wasm", &[7u8; 5000])],
                deflate,
            );
            let f = files(&z, 1 << 20).unwrap();
            assert_eq!(f["plugin.json"], b"{}");
            assert_eq!(f["plugin.wasm"].len(), 5000);
        }
    }

    #[test]
    fn unsafe_and_broken_archives_are_refused() {
        for name in [
            "../x", "/abs", "a\\b", "C:/x", "a/../b", "a/./b", "con.", "",
        ] {
            assert!(!safe_name(name), "{name:?}");
        }
        assert!(safe_name("plugin.json") && safe_name("dir/") && safe_name("a/b.wasm"));
        let z = make(&[("../evil", b"x")], false);
        assert!(files(&z, 1024).unwrap_err().contains("unsafe path"));
        let z = make(&[("a", b"x"), ("A", b"y")], false);
        assert!(files(&z, 1024).unwrap_err().contains("twice"));
        let z = make(&[("big", &[0u8; 4096])], true);
        assert!(files(&z, 1024).unwrap_err().contains("bigger"));
        let mut z = make(&[("a", b"hello")], false);
        let at = z.windows(5).position(|w| w == b"hello").unwrap();
        z[at] = b'j';
        assert!(files(&z, 1024).unwrap_err().contains("checksum"));
        assert!(files(b"not a zip at all, nope", 1024).is_err());
        assert!(files(&[], 1024).is_err());
    }

    #[test]
    fn crc_matches_the_standard_one() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
