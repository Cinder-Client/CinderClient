//! Minimal, hand-rolled PE64 parser.
//!
//! The same code parses two very different backings:
//!
//! * **On-disk** (`Backing::File`): the bytes are the file as stored, so a
//!   section's bytes live at its `raw_pointer`. Used by `cinder-analyze`.
//! * **Mapped** (`Backing::Mapped`): the bytes are an image already loaded by
//!   the Windows loader, so a section's bytes live at its `virtual_address`
//!   (RVA) and relocations have been applied. Used by `cinder-core` against the
//!   live process.
//!
//! Everything downstream (string search, xref scan, unwind walk) addresses the
//! image by **RVA**, and [`Pe::read_rva`] hides which backing is in use.

use crate::LocatorError;

/// Which coordinate system the backing bytes use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backing {
    /// Raw file: section bytes are at `raw_pointer`.
    File,
    /// Loaded image: section bytes are at `virtual_address` (RVA).
    Mapped,
}

#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    pub virtual_address: u32,
    pub virtual_size: u32,
    pub raw_pointer: u32,
    pub raw_size: u32,
    pub characteristics: u32,
}

impl Section {
    pub const MEM_EXECUTE: u32 = 0x2000_0000;
    pub const MEM_READ: u32 = 0x4000_0000;
    pub const MEM_WRITE: u32 = 0x8000_0000;

    pub fn is_executable(&self) -> bool {
        self.characteristics & Self::MEM_EXECUTE != 0
    }
    pub fn is_writable(&self) -> bool {
        self.characteristics & Self::MEM_WRITE != 0
    }
    /// Length of valid bytes for this section in whichever backing we hold.
    fn span_in(&self, backing: Backing) -> u32 {
        match backing {
            // On disk a section can have more raw bytes than virtual (padding);
            // reads are clamped to the smaller meaningful extent.
            Backing::File => self.raw_size.min(self.virtual_size.max(self.raw_size)),
            Backing::Mapped => self.virtual_size,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DataDir {
    pub rva: u32,
    pub size: u32,
}

/// Indices into the optional-header data directory.
pub mod dir {
    pub const EXPORT: usize = 0;
    pub const IMPORT: usize = 1;
    pub const EXCEPTION: usize = 3; // .pdata (RUNTIME_FUNCTION[])
    pub const DEBUG: usize = 6;
}

pub struct Pe<'a> {
    data: &'a [u8],
    backing: Backing,
    pub image_base: u64,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub entry_point: u32,
    pub coff_timestamp: u32,
    pub sections: Vec<Section>,
    pub data_dirs: Vec<DataDir>,
}

fn rd_u16(b: &[u8], o: usize) -> Result<u16, LocatorError> {
    b.get(o..o + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or(LocatorError::Truncated)
}
fn rd_u32(b: &[u8], o: usize) -> Result<u32, LocatorError> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or(LocatorError::Truncated)
}
fn rd_u64(b: &[u8], o: usize) -> Result<u64, LocatorError> {
    b.get(o..o + 8)
        .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
        .ok_or(LocatorError::Truncated)
}

impl<'a> Pe<'a> {
    pub fn parse(data: &'a [u8], backing: Backing) -> Result<Self, LocatorError> {
        if data.len() < 0x40 || &data[0..2] != b"MZ" {
            return Err(LocatorError::NotPe);
        }
        let e_lfanew = rd_u32(data, 0x3c)? as usize;
        if data.get(e_lfanew..e_lfanew + 4) != Some(b"PE\0\0") {
            return Err(LocatorError::NotPe);
        }
        let coff = e_lfanew + 4;
        let machine = rd_u16(data, coff)?;
        if machine != 0x8664 {
            return Err(LocatorError::UnsupportedMachine(machine));
        }
        let num_sections = rd_u16(data, coff + 2)? as usize;
        let timestamp = rd_u32(data, coff + 4)?;
        let opt_size = rd_u16(data, coff + 16)? as usize;
        let opt = coff + 20;
        let magic = rd_u16(data, opt)?;
        if magic != 0x20b {
            return Err(LocatorError::NotPe32Plus);
        }
        let entry_point = rd_u32(data, opt + 16)?;
        let image_base = rd_u64(data, opt + 24)?;
        let size_of_image = rd_u32(data, opt + 56)?;
        let size_of_headers = rd_u32(data, opt + 60)?;
        let num_dirs = rd_u32(data, opt + 108)? as usize;

        let mut data_dirs = Vec::with_capacity(num_dirs);
        for i in 0..num_dirs {
            let b = opt + 112 + i * 8;
            data_dirs.push(DataDir {
                rva: rd_u32(data, b)?,
                size: rd_u32(data, b + 4)?,
            });
        }

        let sec_off = opt + opt_size;
        let mut sections = Vec::with_capacity(num_sections);
        for i in 0..num_sections {
            let b = sec_off + i * 40;
            let raw_name = data.get(b..b + 8).ok_or(LocatorError::Truncated)?;
            let name = String::from_utf8_lossy(raw_name)
                .trim_end_matches('\0')
                .to_string();
            sections.push(Section {
                name,
                virtual_size: rd_u32(data, b + 8)?,
                virtual_address: rd_u32(data, b + 12)?,
                raw_size: rd_u32(data, b + 16)?,
                raw_pointer: rd_u32(data, b + 20)?,
                characteristics: rd_u32(data, b + 36)?,
            });
        }

        Ok(Pe {
            data,
            backing,
            image_base,
            size_of_image,
            size_of_headers,
            entry_point,
            coff_timestamp: timestamp,
            sections,
            data_dirs,
        })
    }

    pub fn backing(&self) -> Backing {
        self.backing
    }

    pub fn section_by_name(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    pub fn section_containing_rva(&self, rva: u32) -> Option<&Section> {
        self.sections.iter().find(|s| {
            rva >= s.virtual_address && rva < s.virtual_address + s.virtual_size.max(s.raw_size)
        })
    }

    /// Translate an RVA to an offset in the backing byte slice, if it is
    /// readable there.
    fn rva_to_offset(&self, rva: u32) -> Option<usize> {
        if let Some(s) = self.section_containing_rva(rva) {
            let delta = rva - s.virtual_address;
            return match self.backing {
                Backing::File => {
                    if delta < s.raw_size {
                        Some((s.raw_pointer + delta) as usize)
                    } else {
                        None // in the virtual-only tail (e.g. .bss): not backed on disk
                    }
                }
                Backing::Mapped => Some(rva as usize),
            };
        }
        // Headers: RVA == file offset == mapped offset.
        if rva < self.size_of_headers {
            return Some(rva as usize);
        }
        None
    }

    /// Read `len` bytes at `rva`, or `None` if any byte is not backed.
    pub fn read_rva(&self, rva: u32, len: usize) -> Option<&'a [u8]> {
        let off = self.rva_to_offset(rva)?;
        // Ensure the whole span stays inside the same section's backed extent.
        if let Some(s) = self.section_containing_rva(rva) {
            let delta = rva - s.virtual_address;
            let avail = s.span_in(self.backing).saturating_sub(delta) as usize;
            if len > avail {
                return None;
            }
        }
        self.data.get(off..off + len)
    }

    /// Whole backed slice for a section, addressed in its backing.
    pub fn section_bytes(&self, s: &Section) -> Option<&'a [u8]> {
        let (start, len) = match self.backing {
            Backing::File => (s.raw_pointer as usize, s.raw_size as usize),
            Backing::Mapped => (
                s.virtual_address as usize,
                s.virtual_size.max(s.raw_size) as usize,
            ),
        };
        self.data.get(start..start + len)
    }

    /// Read a NUL-terminated UTF-8(ish) C string at `rva`, capped at `max`.
    pub fn read_cstr(&self, rva: u32, max: usize) -> Option<&'a [u8]> {
        let bytes = self.read_rva(rva, 1.min(max))?;
        let _ = bytes;
        // We don't know the length up front; probe growing windows cheaply by
        // reading the section tail once.
        let s = self.section_containing_rva(rva)?;
        let delta = (rva - s.virtual_address) as usize;
        let tail_len = (s.span_in(self.backing) as usize).saturating_sub(delta);
        let off = self.rva_to_offset(rva)?;
        let tail = self.data.get(off..off + tail_len.min(max))?;
        let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
        Some(&tail[..end])
    }

    /// Everything from `rva` to the end of its section, capped at `max` bytes.
    ///
    /// "End" depends on the backing: on disk it's the raw data, in a loaded
    /// image it's the virtual size, which can be *smaller* than the raw size
    /// (`.rdata` in Phoenix is). Computing that by hand is easy to get wrong,
    /// so callers that want "the rest of the section" use this.
    pub fn read_to_section_end(&self, rva: u32, max: usize) -> Option<&'a [u8]> {
        let s = self.section_containing_rva(rva)?;
        let delta = rva - s.virtual_address;
        let avail = (s.span_in(self.backing).saturating_sub(delta) as usize).min(max);
        if avail == 0 {
            return None;
        }
        self.read_rva(rva, avail)
    }

    /// A string that identifies this exact build: the CodeView (RSDS) GUID and
    /// age from the debug directory, the same pair a PDB is matched by. Cheap
    /// (a few header reads), unlike hashing `.text`. `None` if absent.
    pub fn build_id(&self) -> Option<String> {
        let d = self.data_dirs.get(dir::DEBUG)?;
        // Walk IMAGE_DEBUG_DIRECTORY entries (28 bytes) for a CodeView (type 2).
        for i in 0..(d.size as usize / 28) {
            let e = self.read_rva(d.rva + (i * 28) as u32, 28)?;
            let typ = u32::from_le_bytes([e[12], e[13], e[14], e[15]]);
            let data_rva = u32::from_le_bytes([e[20], e[21], e[22], e[23]]);
            if typ != 2 {
                continue;
            }
            let cv = self.read_rva(data_rva, 24)?;
            if &cv[..4] != b"RSDS" {
                continue;
            }
            let hex: String = cv[4..24].iter().map(|b| format!("{b:02x}")).collect();
            return Some(hex);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal but valid PE64 with one `.text` section whose bytes are
    /// at a different file offset than its RVA, so the File-backing translation
    /// is actually exercised.
    fn synthetic_pe() -> Vec<u8> {
        let mut b = vec![0u8; 0x210];
        b[0..2].copy_from_slice(b"MZ");
        let e_lfanew: u32 = 0x40;
        b[0x3c..0x40].copy_from_slice(&e_lfanew.to_le_bytes());
        b[0x40..0x44].copy_from_slice(b"PE\0\0");

        let coff = 0x44usize;
        b[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes()); // machine
        b[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes()); // num sections
        let opt_size: u16 = 0xF0;
        b[coff + 16..coff + 18].copy_from_slice(&opt_size.to_le_bytes());

        let opt = coff + 20; // 0x58
        b[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes()); // PE32+
        b[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes()); // entry
        b[opt + 24..opt + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes()); // image base
        b[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes()); // size of image
        b[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes()); // size of headers
        b[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // num data dirs

        let sec = opt + opt_size as usize; // 0x148
        b[sec..sec + 8].copy_from_slice(b".text\0\0\0");
        b[sec + 8..sec + 12].copy_from_slice(&0x10u32.to_le_bytes()); // virtual size
        b[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // virtual addr
        b[sec + 16..sec + 20].copy_from_slice(&0x10u32.to_le_bytes()); // raw size
        b[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes()); // raw ptr
        b[sec + 36..sec + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes()); // r-x code

        b[0x200..0x210].copy_from_slice(&[
            0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
        ]);
        b
    }

    #[test]
    fn parses_headers_and_sections() {
        let data = synthetic_pe();
        let pe = Pe::parse(&data, Backing::File).unwrap();
        assert_eq!(pe.image_base, 0x1_4000_0000);
        assert_eq!(pe.size_of_image, 0x2000);
        assert_eq!(pe.sections.len(), 1);
        let t = pe.section_by_name(".text").unwrap();
        assert!(t.is_executable() && !t.is_writable());
        assert_eq!(t.virtual_address, 0x1000);
    }

    #[test]
    fn file_backing_translates_rva_to_raw_offset() {
        let data = synthetic_pe();
        let pe = Pe::parse(&data, Backing::File).unwrap();
        // RVA 0x1000 lives at file offset 0x200.
        assert_eq!(pe.read_rva(0x1000, 4), Some(&[0xde, 0xad, 0xbe, 0xef][..]));
        // Header read: RVA==offset.
        assert_eq!(pe.read_rva(0, 2), Some(&b"MZ"[..]));
        // Out of bounds past the section tail is rejected, not wrapped.
        assert_eq!(pe.read_rva(0x1000, 0x20), None);
    }

    /// The synthetic PE with `.text` given these virtual/raw sizes.
    fn with_sizes(virtual_size: u32, raw_size: u32) -> Vec<u8> {
        let mut b = synthetic_pe();
        let sec = 0x148;
        b[sec + 8..sec + 12].copy_from_slice(&virtual_size.to_le_bytes());
        b[sec + 16..sec + 20].copy_from_slice(&raw_size.to_le_bytes());
        b
    }

    /// Lay a file-layout PE out the way the loader maps it (RVA == offset).
    fn mapped(file: &[u8]) -> Vec<u8> {
        let mut m = vec![0u8; 0x2000];
        m[..0x200].copy_from_slice(&file[..0x200]);
        m[0x1000..0x1010].copy_from_slice(&file[0x200..0x210]);
        m
    }

    #[test]
    fn read_to_section_end_respects_each_backing() {
        // Like Phoenix's .rdata: more raw bytes (0x10) than virtual (0x0c).
        let file = with_sizes(0x0c, 0x10);

        let pe = Pe::parse(&file, Backing::File).unwrap();
        assert_eq!(
            pe.read_to_section_end(0x1004, usize::MAX).map(<[u8]>::len),
            Some(0x0c)
        );

        let image = mapped(&file);
        let pe = Pe::parse(&image, Backing::Mapped).unwrap();
        // Reading "to the end" using the raw size overshoots a mapped image...
        assert_eq!(pe.read_rva(0x1004, 0x0c), None);
        // ...while read_to_section_end stops at the virtual size.
        let rest = pe.read_to_section_end(0x1004, usize::MAX).unwrap();
        assert_eq!(rest, &[1, 2, 3, 4, 5, 6, 7, 8]);
        // The cap applies, and an address past the section's end gives None.
        assert_eq!(pe.read_to_section_end(0x1004, 3).map(<[u8]>::len), Some(3));
        assert_eq!(pe.read_to_section_end(0x100c, usize::MAX), None);
    }

    #[test]
    fn rejects_non_pe() {
        assert!(matches!(
            Pe::parse(&[0u8; 8], Backing::File),
            Err(LocatorError::NotPe)
        ));
    }
}
