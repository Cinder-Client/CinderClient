//! Access to the live Phoenix image we are injected into.
//!
//! We hand `cinder-locator` a [`Backing::Mapped`] view over the main module's
//! address range. Only bytes inside committed sections (and the headers) are
//! ever dereferenced by the locator engine, which stays within the mapped
//! image.

use cinder_locator::pe::Backing;
use cinder_locator::Pe;
use std::ptr;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

/// The loaded main module (Phoenix's `Discord.exe`): base pointer and
/// `SizeOfImage`.
pub struct MainModule {
    pub base: *const u8,
    pub size: usize,
}

impl MainModule {
    /// Resolve the process's primary module.
    pub fn current() -> Option<MainModule> {
        // GetModuleHandleW(NULL) returns the base of the process image.
        let base = unsafe { GetModuleHandleW(ptr::null()) } as *const u8;
        if base.is_null() {
            return None;
        }
        let size = unsafe { size_of_image(base)? };
        Some(MainModule { base, size })
    }

    /// A byte slice spanning the whole mapped image.
    ///
    /// # Safety
    /// The loader maps `[base, base+SizeOfImage)` as one committed region for
    /// the lifetime of the process; the locator only reads inside sections.
    pub unsafe fn bytes<'a>(&self) -> &'a [u8] {
        std::slice::from_raw_parts(self.base, self.size)
    }

    pub fn parse(&self) -> Result<Pe<'static>, cinder_locator::LocatorError> {
        // SAFETY: see `bytes`.
        let data = unsafe { self.bytes() };
        Pe::parse(data, Backing::Mapped)
    }
}

/// Overwrite bytes in a read-only part of the image (e.g. `.rdata`), then
/// restore the page protection.
///
/// # Safety
/// `addr..addr + bytes.len()` must lie inside the main module, and nothing may
/// be relying on the old bytes concurrently (call before Phoenix's code runs).
pub unsafe fn write_readonly(addr: usize, bytes: &[u8]) -> Result<(), String> {
    use windows_sys::Win32::System::Memory::{
        VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, PAGE_WRITECOPY,
    };
    let region = addr as *const core::ffi::c_void;
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    if VirtualProtect(region, bytes.len(), PAGE_READWRITE, &mut old) == 0
        && VirtualProtect(region, bytes.len(), PAGE_WRITECOPY, &mut old) == 0
    {
        return Err(format!(
            "can't make memory writable (error {})",
            windows_sys::Win32::Foundation::GetLastError()
        ));
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
    let mut ignored: PAGE_PROTECTION_FLAGS = 0;
    VirtualProtect(region, bytes.len(), old, &mut ignored);
    Ok(())
}

/// Overwrite code at `module_base + rva`, keeping the page executable
/// throughout, then flush the instruction cache.
///
/// # Safety
/// The range must lie inside the main module's code, and no thread may be
/// executing it (call before Phoenix's code runs).
pub unsafe fn write_code(module_base: usize, rva: u32, bytes: &[u8]) -> Result<(), String> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        VirtualProtect, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let addr = module_base + rva as usize;
    let region = addr as *const core::ffi::c_void;
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    if VirtualProtect(region, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
        return Err(format!(
            "can't make code writable (error {})",
            windows_sys::Win32::Foundation::GetLastError()
        ));
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
    let mut ignored: PAGE_PROTECTION_FLAGS = 0;
    VirtualProtect(region, bytes.len(), old, &mut ignored);
    FlushInstructionCache(GetCurrentProcess(), region, bytes.len());
    Ok(())
}

/// Reserve and commit `size` read-write bytes at the first free spot past
/// `module_end` within `limit`, so that code in the module can reach it with
/// a 32-bit displacement.
pub fn alloc_near(module_end: usize, size: usize, limit: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_FREE, MEM_RESERVE,
        PAGE_READWRITE,
    };
    const GRAIN: usize = 0x10000;
    let mut addr = (module_end + GRAIN - 1) & !(GRAIN - 1);
    while addr < module_end + limit {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            VirtualQuery(
                addr as *const _,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        } == 0
        {
            return None;
        }
        let region_end = mbi.BaseAddress as usize + mbi.RegionSize;
        if mbi.State == MEM_FREE && region_end >= addr + size {
            let p = unsafe {
                VirtualAlloc(
                    addr as *const _,
                    size,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_READWRITE,
                )
            };
            if !p.is_null() {
                return Some(p as usize);
            }
        }
        addr = (region_end.max(addr + GRAIN) + GRAIN - 1) & !(GRAIN - 1);
    }
    None
}

/// Make memory from [`alloc_near`] read-only.
///
/// # Safety
/// `addr..addr + size` must be memory Cinder allocated.
pub unsafe fn protect_readonly(addr: usize, size: usize) {
    use windows_sys::Win32::System::Memory::{
        VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READONLY,
    };
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    VirtualProtect(
        addr as *const core::ffi::c_void,
        size,
        PAGE_READONLY,
        &mut old,
    );
}

/// Read `SizeOfImage` straight from the in-memory PE headers.
///
/// # Safety
/// `base` must point at a mapped PE image (the headers page is always mapped).
unsafe fn size_of_image(base: *const u8) -> Option<usize> {
    if base.read() != b'M' || base.add(1).read() != b'Z' {
        return None;
    }
    let e_lfanew = ptr::read_unaligned(base.add(0x3c) as *const u32) as usize;
    let nt = base.add(e_lfanew);
    if ptr::read_unaligned(nt as *const u32) != 0x0000_4550 {
        return None; // "PE\0\0"
    }
    let opt = nt.add(24); // skip Signature(4) + FileHeader(20)
    let magic = ptr::read_unaligned(opt as *const u16);
    if magic != 0x20b {
        return None;
    }
    let size = ptr::read_unaligned(opt.add(56) as *const u32);
    Some(size as usize)
}
