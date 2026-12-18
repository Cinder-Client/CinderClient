//! Suspend/resume every other thread in this process while a hook is written.
//!
//! RAII: [`ThreadFreeze::all_other_threads`] suspends every thread except the
//! caller; dropping it resumes them. Keep the frozen window tiny and never
//! allocate, log, or take a lock inside it — a suspended thread may hold that
//! lock.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
    THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME,
};

pub struct ThreadFreeze {
    handles: Vec<HANDLE>,
}

/// Spare room for threads that start between counting and suspending.
const SPARE_SLOTS: usize = 64;

impl ThreadFreeze {
    pub fn all_other_threads() -> ThreadFreeze {
        let pid = unsafe { GetCurrentProcessId() };
        let me = unsafe { GetCurrentThreadId() };

        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return ThreadFreeze {
                handles: Vec::new(),
            };
        }

        // Allocate *before* suspending anything: once one thread is suspended,
        // it may hold the heap lock, and growing the Vec would then wait on it
        // forever (a hang of the whole app). The snapshot is fixed, so counting
        // first gives the exact need; the spare slots are belt and braces.
        let mine = for_each_thread(
            snap,
            |e| e.th32OwnerProcessID == pid && e.th32ThreadID != me,
            |_| {},
        );
        let mut handles: Vec<HANDLE> = Vec::with_capacity(mine + SPARE_SLOTS);

        for_each_thread(
            snap,
            |e| e.th32OwnerProcessID == pid && e.th32ThreadID != me,
            |e| {
                if handles.len() == handles.capacity() {
                    return; // never reallocate while threads are suspended
                }
                let h = unsafe {
                    OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT,
                        0,
                        e.th32ThreadID,
                    )
                };
                if h.is_null() {
                    return;
                }
                // SuspendThread returns the previous suspend count; -1 on error.
                if unsafe { SuspendThread(h) } != u32::MAX {
                    handles.push(h); // within capacity: no allocation
                } else {
                    unsafe { CloseHandle(h) };
                }
            },
        );
        unsafe { CloseHandle(snap) };
        ThreadFreeze { handles }
    }

    /// Is a frozen thread about to run an instruction in `lo..hi`? Patching
    /// code there would make it resume in the middle of the new bytes. A
    /// thread whose position can't be read counts as inside. Doesn't allocate.
    pub fn any_in(&self, lo: usize, hi: usize) -> bool {
        use windows_sys::Win32::System::Diagnostics::Debug::{GetThreadContext, CONTEXT};
        /// CONTEXT_CONTROL for x64 (CONTEXT_AMD64 | 0x1): rip, rsp and friends.
        const CONTEXT_CONTROL: u32 = 0x0010_0001;
        self.handles.iter().any(|&h| {
            let mut ctx: CONTEXT = unsafe { std::mem::zeroed() };
            ctx.ContextFlags = CONTEXT_CONTROL;
            if unsafe { GetThreadContext(h, &mut ctx) } == 0 {
                return true;
            }
            (lo..hi).contains(&(ctx.Rip as usize))
        })
    }
}

/// Walk a thread snapshot, calling `f` for entries `keep` accepts. Returns how
/// many were accepted. Doesn't allocate.
fn for_each_thread(
    snap: HANDLE,
    keep: impl Fn(&THREADENTRY32) -> bool,
    mut f: impl FnMut(&THREADENTRY32),
) -> usize {
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut n = 0;
    let mut ok = unsafe { Thread32First(snap, &mut entry) };
    while ok != 0 {
        if keep(&entry) {
            n += 1;
            f(&entry);
        }
        ok = unsafe { Thread32Next(snap, &mut entry) };
    }
    n
}

impl Drop for ThreadFreeze {
    fn drop(&mut self) {
        for &h in &self.handles {
            unsafe {
                ResumeThread(h);
                CloseHandle(h);
            }
        }
    }
}

/// Turn on `hooks` (detour, address it patches), all or nothing, with every
/// other thread suspended outside the bytes being replaced: for code Discord
/// may be running right now. Tries for about a tenth of a second.
pub fn enable_when_clear(hooks: &[(&retour::RawDetour, usize)]) -> Result<(), String> {
    /// More than any detour writes.
    const PATCH: usize = 16;
    for _ in 0..50 {
        let freeze = ThreadFreeze::all_other_threads();
        if hooks.iter().any(|&(_, at)| freeze.any_in(at, at + PATCH)) {
            drop(freeze);
            std::thread::sleep(std::time::Duration::from_millis(2));
            continue;
        }
        let mut failed = None;
        for (i, (d, _)) in hooks.iter().enumerate() {
            if unsafe { d.enable() }.is_err() {
                failed = Some(i);
                for (done, _) in &hooks[..i] {
                    let _ = unsafe { done.disable() };
                }
                break;
            }
        }
        drop(freeze);
        return match failed {
            Some(i) => Err(format!("can't enable hook {i}")),
            None => Ok(()),
        };
    }
    Err("a thread kept running the code to be hooked".into())
}
