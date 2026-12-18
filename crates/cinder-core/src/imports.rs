//! Discord's import table: where it calls a system DLL's function from.
//!
//! The slot is found by name (DLL and function), never by offset. Replacing
//! the pointer in it routes Discord's calls to that function through Cinder,
//! leaving the DLL itself and everyone else's calls alone.

/// The import address table slot through which the module at `base` calls
/// `dll!func` (names compared without case), if it imports it by name.
///
/// # Safety
/// `base` is the start of a loaded PE image of `size` bytes.
pub(crate) unsafe fn slot(
    base: *const u8,
    size: usize,
    dll: &str,
    func: &str,
) -> Option<*mut usize> {
    let image = std::slice::from_raw_parts(base, size);
    let u16_at = |o: usize| Some(u16::from_le_bytes(image.get(o..o + 2)?.try_into().ok()?));
    let u32_at =
        |o: usize| Some(u32::from_le_bytes(image.get(o..o + 4)?.try_into().ok()?) as usize);
    let u64_at = |o: usize| Some(u64::from_le_bytes(image.get(o..o + 8)?.try_into().ok()?));
    let name_at = |o: usize| -> Option<&[u8]> {
        let rest = image.get(o..)?;
        rest.get(..rest.iter().position(|&b| b == 0)?)
    };
    let pe = u32_at(0x3c)?;
    if image.get(pe..pe + 4)? != b"PE\0\0" || u16_at(pe + 24)? != 0x20b {
        return None; // not a 64-bit image
    }
    let imports = u32_at(pe + 24 + 112 + 8)?;
    if imports == 0 {
        return None;
    }
    for d in (imports..).step_by(20) {
        let (names, dll_name, iat) = (u32_at(d)?, u32_at(d + 12)?, u32_at(d + 16)?);
        if dll_name == 0 {
            return None;
        }
        if names == 0 || !name_at(dll_name)?.eq_ignore_ascii_case(dll.as_bytes()) {
            continue;
        }
        for k in 0.. {
            let entry = u64_at(names + 8 * k)?;
            if entry == 0 {
                break;
            }
            let by_name = entry >> 63 == 0;
            if by_name && name_at(entry as usize + 2)? == func.as_bytes() {
                let at = iat + 8 * k;
                image.get(at..at + 8)?;
                return Some(base.add(at) as *mut usize);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This test binary imports `GetProcAddress` from kernel32, and the slot
    /// holds what the loader resolved.
    #[test]
    fn finds_a_resolved_import_slot() {
        let module = crate::image::MainModule::current().unwrap();
        let slot = unsafe { slot(module.base, module.size, "KERNEL32.dll", "GetProcAddress") }
            .expect("slot");
        let resolved = crate::com::proc_address("kernel32.dll", b"GetProcAddress\0").unwrap();
        let in_slot = unsafe { *slot };
        // kernel32 may forward to kernelbase; either is the real function.
        let forwarded = crate::com::proc_address("kernelbase.dll", b"GetProcAddress\0").unwrap();
        assert!(
            in_slot == resolved || in_slot == forwarded,
            "{in_slot:#x} vs {resolved:#x}/{forwarded:#x}"
        );
        assert!(
            unsafe { super::slot(module.base, module.size, "kernel32.dll", "NoSuchFunction") }
                .is_none()
        );
        assert!(
            unsafe { super::slot(module.base, module.size, "nosuch.dll", "GetProcAddress") }
                .is_none()
        );
    }
}
