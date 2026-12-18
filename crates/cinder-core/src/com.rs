//! Calling COM objects (Direct3D, DXGI, DirectComposition) through their
//! vtables, without the `windows` crate.
//!
//! Method slots are Microsoft's published interface layouts (checked against
//! the Windows SDK headers), not offsets into Discord.

use std::ffi::c_void;
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub(crate) type Obj = *mut c_void;

const QUERY_INTERFACE: usize = 0;
const ADD_REF: usize = 1;
const RELEASE: usize = 2;

/// The COM method at `slot` of `obj`'s vtable, as `F`.
///
/// # Safety
/// `obj` must be a live COM object whose vtable has `slot`, and `F` must be
/// that method's signature.
pub(crate) unsafe fn method<F: Copy>(obj: Obj, slot: usize) -> F {
    let vtbl = *(obj as *const *const usize);
    std::mem::transmute_copy(&*vtbl.add(slot))
}

/// # Safety
/// `obj` is null or a live COM object we hold a reference to.
pub(crate) unsafe fn release(obj: Obj) {
    if !obj.is_null() {
        method::<unsafe extern "system" fn(Obj) -> u32>(obj, RELEASE)(obj);
    }
}

/// # Safety
/// `obj` is a live COM object.
pub(crate) unsafe fn add_ref(obj: Obj) {
    method::<unsafe extern "system" fn(Obj) -> u32>(obj, ADD_REF)(obj);
}

/// # Safety
/// `obj` is a live COM object.
pub(crate) unsafe fn query(obj: Obj, iid: &GUID) -> Option<Com> {
    let qi: unsafe extern "system" fn(Obj, *const GUID, *mut Obj) -> HRESULT =
        method(obj, QUERY_INTERFACE);
    let mut out: Obj = std::ptr::null_mut();
    (qi(obj, iid, &mut out) >= 0 && !out.is_null()).then_some(Com(out))
}

/// One reference to a COM object, released when dropped.
pub(crate) struct Com(pub Obj);

impl Com {
    /// Take a new reference to `obj`.
    ///
    /// # Safety
    /// `obj` is a live COM object.
    pub unsafe fn add(obj: Obj) -> Com {
        add_ref(obj);
        Com(obj)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { release(self.0) }
    }
}

// Direct3D 11 devices and their resources, DXGI swap chains and
// DirectComposition objects are free-threaded: a reference may move between
// threads (and is released wherever it drops). Using one from two threads at
// once is still up to the caller.
unsafe impl Send for Com {}

/// A function exported by a system DLL (loaded if it isn't yet).
pub(crate) fn proc_address(dll: &str, name: &[u8]) -> Result<usize, String> {
    let wide: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    if module.is_null() {
        return Err(format!("can't load {dll}"));
    }
    unsafe { GetProcAddress(module, name.as_ptr()) }
        .map(|f| f as usize)
        .ok_or_else(|| {
            format!(
                "{dll} has no {}",
                String::from_utf8_lossy(&name[..name.len() - 1])
            )
        })
}

/// An `HRESULT` as a `Result`.
pub(crate) fn check(hr: HRESULT, what: &str) -> Result<(), String> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(format!("{what} failed ({:#010x})", hr as u32))
    }
}

/// A raw `*mut c_void` out-parameter turned into a [`Com`].
pub(crate) fn out(hr: HRESULT, obj: Obj, what: &str) -> Result<Com, String> {
    check(hr, what)?;
    if obj.is_null() {
        return Err(format!("{what} returned nothing"));
    }
    Ok(Com(obj))
}
