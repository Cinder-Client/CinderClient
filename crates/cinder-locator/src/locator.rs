//! High-level structural locators.
//!
//! A locator names *what* we want and *how* to anchor it structurally, never
//! where it is. Resolution must be **unambiguous**: if a locator resolves to
//! zero or to more than one function it is a miss, and the circuit breaker in
//! `cinder-core` disables only that feature. We never "pick the first".

use crate::pe::Pe;
use crate::scan::{find_bytes, scan_xrefs};
use crate::unwind::FunctionTable;
use crate::LocatorError;

/// How a locator is anchored to durable structure in the binary.
#[derive(Clone, Debug)]
pub enum Anchor {
    /// The unique function whose body contains a RIP-relative reference to the
    /// given byte string (a pooled Rust string literal, a panic message, a
    /// type name, …). All matching string occurrences are considered together;
    /// the union of referencing functions must be exactly one.
    StringXref {
        needle: Vec<u8>,
        data_sections: Vec<String>,
        code_section: String,
    },
}

#[derive(Clone, Debug)]
pub struct Locator {
    pub name: String,
    pub anchor: Anchor,
}

/// A successfully resolved locator.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub name: String,
    /// RVA of the function entry (hook target).
    pub function_rva: u32,
    /// Human-readable description for the log/cache.
    pub detail: String,
}

impl Locator {
    pub fn string_xref(name: &str, needle: impl Into<Vec<u8>>) -> Self {
        Locator {
            name: name.to_string(),
            anchor: Anchor::StringXref {
                needle: needle.into(),
                data_sections: vec![".rdata".into()],
                code_section: ".text".into(),
            },
        }
    }

    pub fn resolve(&self, pe: &Pe) -> Result<Resolved, LocatorError> {
        match &self.anchor {
            Anchor::StringXref {
                needle,
                data_sections,
                code_section,
            } => self.resolve_string_xref(pe, needle, data_sections, code_section),
        }
    }

    fn resolve_string_xref(
        &self,
        pe: &Pe,
        needle: &[u8],
        data_sections: &[String],
        code_section: &str,
    ) -> Result<Resolved, LocatorError> {
        let secs: Vec<&str> = data_sections.iter().map(String::as_str).collect();
        let hits = find_bytes(pe, needle, &secs);
        if hits.is_empty() {
            return Err(LocatorError::StringNotFound(preview(needle)));
        }
        let target_rvas: Vec<u32> = hits.iter().map(|h| h.rva).collect();

        let code = pe
            .section_by_name(code_section)
            .ok_or_else(|| LocatorError::MissingSection(code_section.to_string()))?
            .clone();
        let xrefs = scan_xrefs(pe, &code, |t| target_rvas.contains(&t));
        if xrefs.is_empty() {
            return Err(LocatorError::NoXref(preview(needle)));
        }

        let ft = FunctionTable::new(pe).ok_or(LocatorError::NoExceptionTable)?;
        let mut fns: Vec<u32> = xrefs
            .iter()
            .filter_map(|x| ft.function_start(x.insn_rva))
            .collect();
        fns.sort_unstable();
        fns.dedup();

        match fns.len() {
            0 => Err(LocatorError::NoXref(preview(needle))),
            1 => Ok(Resolved {
                name: self.name.clone(),
                function_rva: fns[0],
                detail: format!(
                    "string {:?} ({} occ) <- {} xref(s) -> fn @ +0x{:x}",
                    preview(needle),
                    hits.len(),
                    xrefs.len(),
                    fns[0]
                ),
            }),
            n => Err(LocatorError::Ambiguous {
                name: self.name.clone(),
                count: n,
            }),
        }
    }
}

fn preview(b: &[u8]) -> String {
    let s: String = b
        .iter()
        .take(48)
        .map(|&c| {
            if (0x20..0x7f).contains(&c) {
                c as char
            } else {
                '.'
            }
        })
        .collect();
    if b.len() > 48 {
        format!("{s}…")
    } else {
        s
    }
}
