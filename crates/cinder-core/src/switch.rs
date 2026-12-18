//! Pieces shared by the changes plugins can switch on in Discord (hidden
//! typing, hidden channels): who has a change on, and the per-build cache of
//! where its code is.

use crate::paths;
use cinder_locator::Pe;
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// A change that is on while at least one plugin wants it.
pub(crate) struct Switch {
    /// Read by the hook itself.
    on: &'static AtomicBool,
    holders: Mutex<BTreeSet<String>>,
}

impl Switch {
    pub(crate) const fn new(on: &'static AtomicBool) -> Self {
        Self {
            on,
            holders: Mutex::new(BTreeSet::new()),
        }
    }

    /// Plugin `by` wants the change (or doesn't any more). Returns the new
    /// state when this flipped it.
    pub(crate) fn set(&self, by: &str, on: bool) -> Option<bool> {
        let mut holders = self.holders.lock().unwrap_or_else(|e| e.into_inner());
        if on {
            holders.insert(by.to_string());
        } else {
            holders.remove(by);
        }
        let now = !holders.is_empty();
        (self.on.swap(now, Ordering::SeqCst) != now).then_some(now)
    }

    /// Whether plugin `by` has the change on.
    pub(crate) fn holds(&self, by: &str) -> bool {
        self.holders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(by)
    }
}

/// `.text`: its RVA and bytes.
pub(crate) fn text<'a>(pe: &Pe<'a>) -> Result<(u32, &'a [u8]), String> {
    let s = pe.section_by_name(".text").ok_or("no .text section")?;
    Ok((
        s.virtual_address,
        pe.section_bytes(s).ok_or("can't read .text")?,
    ))
}

/// `lea r64, [rip+X]` sites in `code` (at `tva`) with X in `want`: (site, X).
pub(crate) fn lea_refs(code: &[u8], tva: u32, want: &HashSet<u32>) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for i in memchr::memchr_iter(0x8d, code) {
        if i == 0
            || i + 6 > code.len()
            || !matches!(code[i - 1], 0x48 | 0x4c)
            || code[i + 1] & 0xc7 != 0x05
        {
            continue;
        }
        let disp = i32::from_le_bytes(code[i + 2..i + 6].try_into().unwrap());
        if let Ok(t) = u32::try_from(tva as i64 + i as i64 + 6 + disp as i64) {
            if want.contains(&t) {
                out.push((tva + i as u32 - 1, t));
            }
        }
    }
    out
}

/// `%LocalAppData%\Cinder\cache\<stem>-<build>.txt`.
fn cache_file(pe: &Pe, stem: &str) -> Option<PathBuf> {
    let build = pe.build_id()?;
    Some(
        paths::root()?
            .join("cache")
            .join(format!("{stem}-{build}.txt")),
    )
}

/// What `locate` found, cached per Discord build. The cached answer is used
/// only if `verify` still accepts it.
pub(crate) fn cached<T>(
    pe: &Pe,
    stem: &str,
    locate: impl FnOnce() -> Result<T, String>,
    verify: impl FnOnce(&T) -> bool,
    parse: impl FnOnce(&str) -> Option<T>,
    format: impl FnOnce(&T) -> String,
) -> Result<T, String> {
    let file = cache_file(pe, stem);
    if let Some(found) = file
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .as_deref()
        .and_then(parse)
    {
        if verify(&found) {
            return Ok(found);
        }
    }
    let found = locate()?;
    if let Some(path) = &file {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format(&found));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_while_anyone_holds_it() {
        static ON: AtomicBool = AtomicBool::new(false);
        let s = Switch::new(&ON);
        assert_eq!(s.set("a", true), Some(true));
        assert_eq!(s.set("b", true), None, "already on");
        assert_eq!(s.set("a", false), None, "b still has it on");
        assert!(ON.load(Ordering::SeqCst));
        assert_eq!(s.set("b", false), Some(false));
        assert_eq!(s.set("b", false), None);
        assert!(!ON.load(Ordering::SeqCst));
    }
}
