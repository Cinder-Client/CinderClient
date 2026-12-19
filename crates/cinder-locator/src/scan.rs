//! string search + rip-relative xref scan

use crate::pe::{Pe, Section};
use iced_x86::{Decoder, DecoderOptions, Instruction, OpKind, Register};

#[derive(Clone, Debug)]
pub struct FoundString {
    pub rva: u32,
    pub section: String,
}

/// every hit of `needle` in the given sections
/// rust literals aren't nul terminated and get pooled, so uniqueness is checked at the xref level
pub fn find_bytes(pe: &Pe, needle: &[u8], sections: &[&str]) -> Vec<FoundString> {
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    for name in sections {
        let Some(sec) = pe.section_by_name(name) else {
            continue;
        };
        let Some(bytes) = pe.section_bytes(sec) else {
            continue;
        };
        let mut i = 0usize;
        while let Some(pos) = memfind(&bytes[i..], needle) {
            let at = i + pos;
            out.push(FoundString {
                rva: sec.virtual_address + at as u32,
                section: sec.name.clone(),
            });
            i = at + 1;
        }
    }
    out
}

/// memchr search, .rdata is ~185MB and this runs during startup
fn memfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    memchr::memmem::find(hay, needle)
}

#[derive(Clone, Debug)]
pub struct Xref {
    pub insn_rva: u32,
    pub target_rva: u32,
    pub mnemonic: String,
}

/// every rip-relative ref in `code` whose target passes `want`
/// one linear decode, a few seconds on phoenix's .text so cache it
pub fn scan_xrefs<F>(pe: &Pe, code: &Section, mut want: F) -> Vec<Xref>
where
    F: FnMut(u32) -> bool,
{
    let mut out = Vec::new();
    let Some(bytes) = pe.section_bytes(code) else {
        return out;
    };
    let base_va = pe.image_base + code.virtual_address as u64;
    let mut decoder = Decoder::with_ip(64, bytes, base_va, DecoderOptions::NONE);
    let mut insn = Instruction::default();
    while decoder.can_decode() {
        decoder.decode_out(&mut insn);
        if insn.is_invalid() {
            continue;
        }
        if !uses_rip_relative(&insn) {
            continue;
        }
        let target_va = insn.ip_rel_memory_address();
        if target_va < pe.image_base {
            continue;
        }
        let target_rva = (target_va - pe.image_base) as u32;
        if want(target_rva) {
            out.push(Xref {
                insn_rva: (insn.ip() - pe.image_base) as u32,
                target_rva,
                mnemonic: format!("{:?}", insn.mnemonic()).to_lowercase(),
            });
        }
    }
    out
}

fn uses_rip_relative(insn: &Instruction) -> bool {
    for i in 0..insn.op_count() {
        if insn.op_kind(i) == OpKind::Memory && insn.memory_base() == Register::RIP {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::memfind;

    #[test]
    fn memfind_basic() {
        assert_eq!(memfind(b"hello gateway world", b"gateway"), Some(6));
        assert_eq!(memfind(b"abc", b"xyz"), None);
        assert_eq!(memfind(b"aaab", b"aab"), Some(1));
        assert_eq!(memfind(b"", b"x"), None);
    }
}
