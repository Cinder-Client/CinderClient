//! winrt without the windows crate: combase loaded at runtime, strings, waiting for
//! async results. objects get called through com.rs

use crate::com::{self, Com, Obj};
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows_sys::core::{GUID, HRESULT};

type RoInitializeFn = unsafe extern "system" fn(u32) -> HRESULT;
pub(crate) type RoActivateInstanceFn = unsafe extern "system" fn(*mut c_void, *mut Obj) -> HRESULT;
pub(crate) type RoGetActivationFactoryFn =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut Obj) -> HRESULT;
type WindowsCreateStringFn =
    unsafe extern "system" fn(*const u16, u32, *mut *mut c_void) -> HRESULT;
type WindowsDeleteStringFn = unsafe extern "system" fn(*mut c_void) -> HRESULT;
type WindowsGetStringRawBufferFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> *const u16;

pub(crate) struct Combase {
    init: RoInitializeFn,
    pub activate: RoActivateInstanceFn,
    pub factory: RoGetActivationFactoryFn,
    create_string: WindowsCreateStringFn,
    delete_string: WindowsDeleteStringFn,
    string_buffer: WindowsGetStringRawBufferFn,
}

pub(crate) fn combase() -> Result<&'static Combase, String> {
    static C: OnceLock<Result<Combase, String>> = OnceLock::new();
    C.get_or_init(|| {
        let f = |name: &[u8]| com::proc_address("combase.dll", name);
        unsafe {
            Ok(Combase {
                init: std::mem::transmute::<usize, RoInitializeFn>(f(b"RoInitialize\0")?),
                activate: std::mem::transmute::<usize, RoActivateInstanceFn>(f(
                    b"RoActivateInstance\0",
                )?),
                factory: std::mem::transmute::<usize, RoGetActivationFactoryFn>(f(
                    b"RoGetActivationFactory\0",
                )?),
                create_string: std::mem::transmute::<usize, WindowsCreateStringFn>(f(
                    b"WindowsCreateString\0",
                )?),
                delete_string: std::mem::transmute::<usize, WindowsDeleteStringFn>(f(
                    b"WindowsDeleteString\0",
                )?),
                string_buffer: std::mem::transmute::<usize, WindowsGetStringRawBufferFn>(f(
                    b"WindowsGetStringRawBuffer\0",
                )?),
            })
        }
    })
    .as_ref()
    .map_err(|e| e.clone())
}

pub(crate) struct HString<'a>(pub *mut c_void, &'a Combase);

impl<'a> HString<'a> {
    pub fn new(c: &'a Combase, s: &str) -> Result<Self, String> {
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut h = std::ptr::null_mut();
        let hr = unsafe { (c.create_string)(w.as_ptr(), w.len() as u32, &mut h) };
        check(hr, "WindowsCreateString")?;
        Ok(HString(h, c))
    }
}

impl Drop for HString<'_> {
    fn drop(&mut self) {
        unsafe { (self.1.delete_string)(self.0) };
    }
}

pub(crate) fn check(hr: HRESULT, what: &str) -> Result<(), String> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(format!("{what} failed ({:#010x})", hr as u32))
    }
}

pub(crate) fn out(o: Obj, what: &str) -> Result<Com, String> {
    if o.is_null() {
        Err(format!("{what} returned nothing"))
    } else {
        Ok(Com(o))
    }
}

/// once per thread that uses winrt. already initialised either way is fine
pub(crate) fn init_thread() -> Result<(), String> {
    let c = combase()?;
    // RO_INIT_MULTITHREADED
    let hr = unsafe { (c.init)(1) };
    // RPC_E_CHANGED_MODE: thread already set up single threaded, still usable
    if hr >= 0 || hr as u32 == 0x8001_0106 {
        Ok(())
    } else {
        check(hr, "RoInitialize")
    }
}

/// a string out of the getter in `slot`
///
/// # Safety
/// `obj` is a live winrt object with a string getter in that slot
pub(crate) unsafe fn string(obj: Obj, slot: usize) -> Result<String, String> {
    let c = combase()?;
    let get: unsafe extern "system" fn(Obj, *mut *mut c_void) -> HRESULT = com::method(obj, slot);
    let mut h = std::ptr::null_mut();
    check(get(obj, &mut h), "reading a string")?;
    let h = HString(h, c);
    let mut len = 0u32;
    let p = (c.string_buffer)(h.0, &mut len);
    if p.is_null() || len == 0 {
        return Ok(String::new());
    }
    let text = std::slice::from_raw_parts(p, len as usize);
    Ok(String::from_utf16_lossy(text))
}

/// an object out of the getter (or call without args) in `slot`
///
/// # Safety
/// `obj` is a live winrt object, `slot` takes nothing but the out pointer
pub(crate) unsafe fn object(obj: Obj, slot: usize, what: &str) -> Result<Com, String> {
    let get: unsafe extern "system" fn(Obj, *mut Obj) -> HRESULT = com::method(obj, slot);
    let mut o: Obj = std::ptr::null_mut();
    check(get(obj, &mut o), what)?;
    out(o, what)
}

/// a number out of the getter in `slot`
///
/// # Safety
/// `obj` is a live winrt object and the getter in `slot` writes a T
pub(crate) unsafe fn value<T: Copy + Default>(obj: Obj, slot: usize) -> Result<T, String> {
    let get: unsafe extern "system" fn(Obj, *mut T) -> HRESULT = com::method(obj, slot);
    let mut v = T::default();
    check(get(obj, &mut v), "reading a value")?;
    Ok(v)
}

const IID_ASYNC_INFO: GUID = GUID::from_u128(0x00000036_0000_0000_c000_000000000046);
const STATUS: usize = 7;
const GET_RESULTS: usize = 8;

/// waits for an IAsyncOperation and takes its object. never on discord's threads
///
/// # Safety
/// `op` is a live IAsyncOperation whose result is an object
pub(crate) unsafe fn wait(op: &Com, most: Duration, what: &str) -> Result<Com, String> {
    let info = com::query(op.0, &IID_ASYNC_INFO).ok_or("no IAsyncInfo")?;
    let t0 = Instant::now();
    loop {
        match value::<i32>(info.0, STATUS)? {
            0 if t0.elapsed() < most => std::thread::sleep(Duration::from_millis(3)),
            0 => return Err(format!("{what} took too long")),
            1 => return object(op.0, GET_RESULTS, what),
            _ => return Err(format!("{what} failed")),
        }
    }
}
