//! plain text clipboard for cinder's text boxes inside discord. contents never get logged

use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};

const CF_UNICODETEXT: u32 = 13;
/// more than any of my boxes can use
const MAX_CHARS: usize = 64 * 1024;

/// another program can hold it for a moment
fn open() -> bool {
    for _ in 0..5 {
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

pub(crate) fn get() -> Option<String> {
    if !open() {
        return None;
    }
    let text = unsafe {
        let h = GetClipboardData(CF_UNICODETEXT);
        let p = if h.is_null() {
            std::ptr::null()
        } else {
            GlobalLock(h) as *const u16
        };
        if p.is_null() {
            None
        } else {
            let units = (GlobalSize(h) / 2).min(MAX_CHARS);
            let all = std::slice::from_raw_parts(p, units);
            let end = all.iter().position(|&c| c == 0).unwrap_or(units);
            let s = String::from_utf16_lossy(&all[..end]);
            GlobalUnlock(h);
            Some(s)
        }
    };
    unsafe { CloseClipboard() };
    text
}

pub(crate) fn set(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    if !open() {
        return false;
    }
    let mut done = false;
    unsafe {
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
        if !h.is_null() {
            let p = GlobalLock(h) as *mut u16;
            if p.is_null() {
                GlobalFree(h);
            } else {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                GlobalUnlock(h);
                // the clipboard owns it from here, unless that failed
                done = !SetClipboardData(CF_UNICODETEXT, h).is_null();
                if !done {
                    GlobalFree(h);
                }
            }
        }
        CloseClipboard();
    }
    done
}
