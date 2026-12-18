//! Function-start resolution via the `.pdata` exception directory.
//!
//! x64 Windows requires a `RUNTIME_FUNCTION` for (almost) every non-leaf
//! function: a 12-byte `{ begin_rva, end_rva, unwind_info_rva }` record, sorted
//! by `begin_rva`. Phoenix ships ~1.9M of them. Given any code RVA we binary
//! search for the record covering it; if that record's unwind info is *chained*
//! (`UNW_FLAG_CHAININFO`) we follow the chain to the primary record, whose
//! `begin_rva` is the real function entry — the address we hook.

use crate::pe::{dir, Pe};

const UNW_FLAG_CHAININFO: u8 = 0x4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeFunction {
    pub begin_rva: u32,
    pub end_rva: u32,
    pub unwind_rva: u32,
}

/// Parsed, sorted view over `.pdata`.
pub struct FunctionTable<'a> {
    pe: &'a Pe<'a>,
    table_rva: u32,
    count: usize,
}

impl<'a> FunctionTable<'a> {
    pub fn new(pe: &'a Pe<'a>) -> Option<Self> {
        let d = *pe.data_dirs.get(dir::EXCEPTION)?;
        if d.rva == 0 || d.size == 0 {
            return None;
        }
        Some(FunctionTable {
            pe,
            table_rva: d.rva,
            count: d.size as usize / 12,
        })
    }

    pub fn len(&self) -> usize {
        self.count
    }
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn entry(&self, i: usize) -> Option<RuntimeFunction> {
        let b = self.pe.read_rva(self.table_rva + (i * 12) as u32, 12)?;
        Some(RuntimeFunction {
            begin_rva: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            end_rva: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            unwind_rva: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
        })
    }

    /// The `RUNTIME_FUNCTION` whose `[begin, end)` range covers `rva`.
    fn covering(&self, rva: u32) -> Option<RuntimeFunction> {
        let (mut lo, mut hi) = (0usize, self.count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let e = self.entry(mid)?;
            if rva < e.begin_rva {
                hi = mid;
            } else if rva >= e.end_rva {
                lo = mid + 1;
            } else {
                return Some(e);
            }
        }
        None
    }

    /// Resolve `rva` to the entry RVA of the function that contains it,
    /// following chained unwind info to the primary record.
    pub fn function_start(&self, rva: u32) -> Option<u32> {
        let mut cur = self.covering(rva)?;
        for _ in 0..16 {
            // bounded: guard against a malformed chain cycle
            match self.chained_parent(cur.unwind_rva) {
                Some(parent) => cur = parent,
                None => return Some(cur.begin_rva),
            }
        }
        Some(cur.begin_rva)
    }

    /// If the UNWIND_INFO at `unwind_rva` has `UNW_FLAG_CHAININFO`, decode the
    /// trailing `RUNTIME_FUNCTION` that points at the parent.
    fn chained_parent(&self, unwind_rva: u32) -> Option<RuntimeFunction> {
        let hdr = self.pe.read_rva(unwind_rva, 4)?;
        let ver_flags = hdr[0];
        let flags = ver_flags >> 3;
        if flags & UNW_FLAG_CHAININFO == 0 {
            return None;
        }
        let code_count = hdr[2] as u32;
        // UNWIND_CODE array is code_count u16s, padded to an even count.
        let padded = code_count + (code_count & 1);
        let chain_off = unwind_rva + 4 + padded * 2;
        let b = self.pe.read_rva(chain_off, 12)?;
        Some(RuntimeFunction {
            begin_rva: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            end_rva: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            unwind_rva: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
        })
    }
}
