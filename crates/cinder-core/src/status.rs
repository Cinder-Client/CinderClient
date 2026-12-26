//! own status: switched with discord's own code, the way its status menu does it
//!
//! the menu's items (status-0 .. status-3) run
//! discord_desktop_app_api::nav::status::pick_status(view index, view version, &workspace,
//! status, label, expiry, app), which starts the task that saves it. status 0 online,
//! 1 idle, 2 dnd, 3 invisible. expiry 0xff = until changed. label is the status's name
//! from the helper the menu calls right before. the view id only says what to redraw, so
//! the workspace's own goes in
//!
//! finding it: task name -> its one loader -> one spawner -> pick_status -> the menu's
//! dispatcher, whose call right before pick_status is the label helper. pick_status has
//! to start with read all's pair and client helpers and the label helper has to know
//! "STATUS_ONLINE", or nothing gets called
//!
//! runs on discord's ui thread through read all's window hook

use crate::message_log::channels::{decode, loaders};
use crate::read_all::{self, callers, calls_in_order, only};
use cinder_locator::{unwind::FunctionTable, Pe};
use iced_x86::Register;
use std::sync::OnceLock;

const TASK: &[u8] = b"discord_desktop_app_api::nav::status::pick_status::{{closure}}";
const ONLINE: &[u8] = b"STATUS_ONLINE";
const UNTIL_CHANGED: u32 = 0xff;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Online,
    Idle,
    Dnd,
    Invisible,
}

impl Status {
    pub(crate) fn parse(s: &str) -> Option<Status> {
        match s {
            "online" => Some(Status::Online),
            "idle" => Some(Status::Idle),
            "dnd" => Some(Status::Dnd),
            "invisible" => Some(Status::Invisible),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Status::Online => "online",
            Status::Idle => "idle",
            Status::Dnd => "dnd",
            Status::Invisible => "invisible",
        }
    }

    /// discord's own number for it
    fn code(self) -> u32 {
        match self {
            Status::Online => 0,
            Status::Idle => 1,
            Status::Dnd => 2,
            Status::Invisible => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Located {
    pub pick: u32,
    pub label: u32,
}

// locating

/// where read all's pair helper jumps to after getting the workspace
fn pair_tail(pe: &Pe, pair: u32) -> Option<u32> {
    decode(pe, pair, 0x20)
        .iter()
        .take(8)
        .find(|i| i.is_jmp_near())
        .and_then(|i| u32::try_from(i.near_branch_target()).ok())
}

/// a rip-relative read in `f` of a pointer to "STATUS_ONLINE"
fn knows_online(pe: &Pe, ptr_base: u64, f: u32) -> bool {
    decode(pe, f, 0x80).iter().take(32).any(|i| {
        i.memory_base() == Register::RIP
            && u32::try_from(i.ip_rel_memory_address())
                .ok()
                .and_then(|at| pe.read_rva(at, 8))
                .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
                .and_then(|p| u32::try_from(p.wrapping_sub(ptr_base)).ok())
                .and_then(|s| pe.read_rva(s, ONLINE.len()))
                == Some(ONLINE)
    })
}

fn check(
    pe: &Pe,
    ptr_base: u64,
    ft: &FunctionTable,
    ra: &read_all::Located,
    l: &Located,
) -> Result<(), String> {
    if ft.function_start(l.pick) != Some(l.pick) || ft.function_start(l.label) != Some(l.label) {
        return Err("Discord's status code isn't where it was".into());
    }
    let tail = pair_tail(pe, ra.pair).ok_or("read all's pair helper changed")?;
    let calls = calls_in_order(pe, ft, l.pick, 0x80);
    if calls.get(..2) != Some(&[tail, ra.client][..]) {
        return Err("Discord's status picker takes unexpected arguments".into());
    }
    if !knows_online(pe, ptr_base, l.label) {
        return Err("Discord's status names weren't found".into());
    }
    Ok(())
}

pub(crate) fn locate(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let ra = read_all::locate_cached(pe, ptr_base)?;
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let at = cinder_locator::scan::find_bytes(pe, TASK, &[".rdata"])
        .into_iter()
        .map(|f| f.rva)
        .collect();
    let boxer = only(loaders(pe, &ft, &at)?, "the status task")?;
    let spawner = only(callers(pe, &ft, boxer)?, "the status task's start")?;
    let pick = only(callers(pe, &ft, spawner)?, "Discord's status picker")?;
    let menu = only(callers(pe, &ft, pick)?, "the status menu")?;
    let calls = calls_in_order(pe, &ft, menu, 0x200);
    let label = calls
        .iter()
        .position(|&c| c == pick)
        .and_then(|i| i.checked_sub(1))
        .map(|i| calls[i])
        .ok_or("the status menu doesn't name the status first")?;
    let l = Located { pick, label };
    check(pe, ptr_base, &ft, &ra, &l)?;
    Ok(l)
}

fn verify(pe: &Pe, ptr_base: u64, l: &Located) -> bool {
    let Some(ft) = FunctionTable::new(pe) else {
        return false;
    };
    read_all::locate_cached(pe, ptr_base).is_ok_and(|ra| check(pe, ptr_base, &ft, &ra, l).is_ok())
}

fn format(l: &Located) -> String {
    format!("{:x} {:x}\n", l.pick, l.label)
}

fn parse(s: &str) -> Option<Located> {
    let mut w = s.split_whitespace();
    let mut hex = || u32::from_str_radix(w.next()?, 16).ok();
    Some(Located {
        pick: hex()?,
        label: hex()?,
    })
}

pub(crate) fn locate_cached(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    crate::switch::cached(
        pe,
        "status",
        || locate(pe, ptr_base),
        |l| verify(pe, ptr_base, l),
        parse,
        format,
    )
}

// switching

static FOUND: OnceLock<Result<(usize, Located), String>> = OnceLock::new();

fn found() -> Result<(usize, Located), String> {
    FOUND
        .get_or_init(|| {
            let module =
                crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
            let pe = module
                .parse()
                .map_err(|e| format!("can't read Discord's image: {e}"))?;
            let t0 = std::time::Instant::now();
            let l = locate_cached(&pe, module.base as u64)?;
            log::info!(
                "status: found Discord's status picker at +{:#x} ({} ms)",
                l.pick,
                t0.elapsed().as_millis()
            );
            Ok((module.base as usize, l))
        })
        .clone()
}

/// finds the picker and starts watching for discord's workspace, off the caller's thread,
/// so the first switch doesn't have to wait
pub(crate) fn prepare() {
    if cfg!(test) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("cinder-status".into())
        .spawn(|| {
            if let Err(e) = found().and_then(|_| read_all::install()) {
                log::warn!("status: {e}");
            }
        });
}

/// what plugins asked for in tests, nothing gets called there
pub(crate) static ASKED: std::sync::Mutex<Vec<Status>> = std::sync::Mutex::new(Vec::new());

/// asks discord to switch to `status`, like picking it in its menu
pub(crate) fn set(status: Status) -> Result<(), String> {
    if cfg!(test) {
        ASKED.lock().unwrap_or_else(|e| e.into_inner()).push(status);
        return Ok(());
    }
    let (base, l) =
        found().map_err(|e| format!("can't change status in this version of Discord: {e}"))?;
    read_all::on_ui(Box::new(move |ui| match ui {
        Ok(ui) => {
            unsafe { pick(base, l, ui, status) };
            log::info!("status: asked Discord for {}", status.name());
        }
        Err(e) => log::warn!("status: can't switch to {}: {e}", status.name()),
    }))
}

/// # Safety
/// discord's ui thread, `ui` from read all just now
unsafe fn pick(base: usize, l: Located, ui: &read_all::Ui, status: Status) {
    type Label = unsafe extern "win64" fn(*mut u64, u32) -> *mut u64;
    type Pick = unsafe extern "win64" fn(u32, u32, *const u8, u32, *mut u64, u32, u64);
    // pick_status takes the label over
    let mut label = [0u64; 5];
    let name: Label = std::mem::transmute(base + l.label as usize);
    name(label.as_mut_ptr(), status.code());
    let pick: Pick = std::mem::transmute(base + l.pick as usize);
    pick(
        ui.index,
        ui.version,
        ui.workspace,
        status.code(),
        label.as_mut_ptr(),
        UNTIL_CHANGED,
        ui.app,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_round_trip() {
        for s in [Status::Online, Status::Idle, Status::Dnd, Status::Invisible] {
            assert_eq!(Status::parse(s.name()), Some(s));
        }
        assert_eq!(Status::parse("offline"), None);
        assert_eq!(Status::Dnd.code(), 2);
        let l = Located {
            pick: 0xa11e608,
            label: 0xa11eb97,
        };
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(parse("1"), None);
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_status_picker() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let t0 = std::time::Instant::now();
        let l = locate(&pe, pe.image_base).unwrap();
        println!("{l:x?} ({} ms)", t0.elapsed().as_millis());
        assert!(verify(&pe, pe.image_base, &l));
    }
}
