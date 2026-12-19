//! custom sounds: swaps the mp3s phoenix plays for built in or imported ones
//!
//! phoenix keeps its sounds in static {name, data} records (table.rs). a swap points a
//! record's data half at my own buffer, turning it off points it back. buffers are
//! never freed since discord might still be reading one. at startup this runs in
//! DllMain off the cache so the swap is in before discord loads anything

mod import;
mod preview;
mod synth;
mod table;

pub(crate) use import::Imported;
pub(crate) use synth::Use;

use crate::settings::Settings;
use crate::switch::{self, Switch};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

pub(crate) struct Slot {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub kind: Use,
    /// every variant discord has for it (soundpacks, seasonal ones)
    names: &'static [&'static str],
}

const fn slot(
    id: &'static str,
    label: &'static str,
    group: &'static str,
    kind: Use,
    names: &'static [&'static str],
) -> Slot {
    Slot {
        id,
        label,
        group,
        kind,
        names,
    }
}

pub(crate) const GROUPS: &[&str] = &[
    "Notifications",
    "Calls",
    "Voice",
    "Streams and camera",
    "Other",
];

pub(crate) const SLOTS: &[Slot] = &[
    slot(
        "message",
        "New message",
        "Notifications",
        Use::Alert,
        &[
            "message1",
            "asmr_message1",
            "bit_message1",
            "bop_message1",
            "ducky_message1",
            "halloween_message1",
            "lofi_message1",
        ],
    ),
    slot(
        "mention",
        "Mention",
        "Notifications",
        Use::Alert,
        &["mention2", "mention3"],
    ),
    slot(
        "message-other",
        "Other alerts",
        "Notifications",
        Use::Alert,
        &["message2", "message3"],
    ),
    slot(
        "ringtone",
        "Incoming call (ringtone)",
        "Calls",
        Use::Ring,
        &[
            "call_ringing",
            "call_ringing_beat",
            "call_ringing_snow_halation",
            "winter_call_ringing",
            "halloween_call_ringing",
        ],
    ),
    slot(
        "calling",
        "Outgoing call",
        "Calls",
        Use::Ring,
        &[
            "call_calling",
            "winter_call_calling",
            "halloween_call_calling",
        ],
    ),
    slot(
        "disconnect",
        "Disconnect",
        "Calls",
        Use::Short,
        &["disconnect", "winter_disconnect", "halloween_disconnect"],
    ),
    slot(
        "reconnect",
        "Reconnect",
        "Calls",
        Use::Short,
        &["reconnect"],
    ),
    slot(
        "user-join",
        "Someone joins",
        "Voice",
        Use::Short,
        &["user_join", "winter_user_join", "halloween_user_join"],
    ),
    slot(
        "user-leave",
        "Someone leaves",
        "Voice",
        Use::Short,
        &["user_leave", "winter_user_leave", "halloween_user_leave"],
    ),
    slot(
        "user-moved",
        "Moved to a channel",
        "Voice",
        Use::Short,
        &["user_moved"],
    ),
    slot(
        "mute",
        "Mute",
        "Voice",
        Use::Short,
        &["mute", "winter_mute", "halloween_mute"],
    ),
    slot(
        "unmute",
        "Unmute",
        "Voice",
        Use::Short,
        &["unmute", "winter_unmute", "halloween_unmute"],
    ),
    slot(
        "deafen",
        "Deafen",
        "Voice",
        Use::Short,
        &["deafen", "winter_deafen", "halloween_deafen"],
    ),
    slot(
        "undeafen",
        "Undeafen",
        "Voice",
        Use::Short,
        &["undeafen", "winter_undeafen", "halloween_undeafen"],
    ),
    slot(
        "ptt-start",
        "Push to talk on",
        "Voice",
        Use::Short,
        &["ptt_start"],
    ),
    slot(
        "ptt-stop",
        "Push to talk off",
        "Voice",
        Use::Short,
        &["ptt_stop"],
    ),
    slot(
        "stream-started",
        "Stream started",
        "Streams and camera",
        Use::Short,
        &["stream_started"],
    ),
    slot(
        "stream-ended",
        "Stream ended",
        "Streams and camera",
        Use::Short,
        &["stream_ended"],
    ),
    slot(
        "stream-join",
        "Viewer joins a stream",
        "Streams and camera",
        Use::Short,
        &["stream_user_joined"],
    ),
    slot(
        "stream-leave",
        "Viewer leaves a stream",
        "Streams and camera",
        Use::Short,
        &["stream_user_left"],
    ),
    slot(
        "camera-on",
        "Camera on",
        "Streams and camera",
        Use::Short,
        &["camera_on"],
    ),
    slot(
        "camera-off",
        "Camera off",
        "Streams and camera",
        Use::Short,
        &["camera_off"],
    ),
    slot(
        "activity-start",
        "Activity starts",
        "Other",
        Use::Short,
        &["activity_launch", "activity_user_join"],
    ),
    slot(
        "activity-end",
        "Activity ends",
        "Other",
        Use::Short,
        &["activity_end", "activity_user_left"],
    ),
    slot(
        "clip-save",
        "Clip saved",
        "Other",
        Use::Short,
        &["clip_save"],
    ),
    slot(
        "clip-error",
        "Clip failed",
        "Other",
        Use::Short,
        &["clip_error"],
    ),
    slot("success", "Success", "Other", Use::Short, &["success"]),
    slot(
        "stage-waiting",
        "Waiting on a stage",
        "Other",
        Use::Short,
        &["stage_waiting"],
    ),
];

pub(crate) fn find_slot(id: &str) -> Option<&'static Slot> {
    SLOTS.iter().find(|s| s.id == id)
}

/// what a slot can be set to. stored in settings as "builtin:<id>" or "file:<name>"
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Choice {
    Builtin(&'static str),
    File(String),
}

impl Choice {
    pub(crate) fn parse(s: &str) -> Option<Choice> {
        if let Some(id) = s.strip_prefix("builtin:") {
            return synth::find(id).map(|b| Choice::Builtin(b.id));
        }
        s.strip_prefix("file:")
            .filter(|n| !n.is_empty())
            .map(|n| Choice::File(n.to_string()))
    }

    pub(crate) fn key(&self) -> String {
        match self {
            Choice::Builtin(id) => format!("builtin:{id}"),
            Choice::File(n) => format!("file:{n}"),
        }
    }

    pub(crate) fn label(&self) -> String {
        match self {
            Choice::Builtin(id) => synth::find(id).map_or(*id, |b| b.label).to_string(),
            Choice::File(n) => n.clone(),
        }
    }
}

pub(crate) fn builtins(kind: Use) -> impl Iterator<Item = Choice> {
    synth::BUILTINS
        .iter()
        .filter(move |b| b.kind == kind)
        .map(|b| Choice::Builtin(b.id))
}

pub(crate) fn other_builtins(kind: Use) -> impl Iterator<Item = Choice> {
    synth::BUILTINS
        .iter()
        .filter(move |b| b.kind != kind)
        .map(|b| Choice::Builtin(b.id))
}

pub(crate) fn imported() -> Vec<Imported> {
    import::list()
}

pub(crate) fn sounds_dir() -> Option<PathBuf> {
    import::dir()
}

/// file picker on its own thread, the result shows up in take_import
pub(crate) fn start_import() {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("cinder-sound-import".into())
        .spawn(|| {
            let r = import::pick_file().map(|p| import::import(&p));
            *lock(&IMPORT_RESULT) = r;
            BUSY.store(false, Ordering::SeqCst);
        });
}

static IMPORT_RESULT: Mutex<Option<Result<String, String>>> = Mutex::new(None);

pub(crate) fn take_import() -> Option<Result<String, String>> {
    lock(&IMPORT_RESULT).take()
}

pub(crate) fn delete_file(name: &str) -> Result<(), String> {
    import::delete(name)
}

// live state

struct State {
    /// module base + table, once found
    table: Option<(usize, table::Table)>,
    /// record rva -> discord's own (ptr, len), taken before the first swap
    originals: BTreeMap<u32, (u64, u64)>,
    /// leaked buffers by choice + file stamp
    buffers: BTreeMap<String, &'static [u8]>,
    /// swapped records right now
    swapped: usize,
    problem: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State {
    table: None,
    originals: BTreeMap::new(),
    buffers: BTreeMap::new(),
    swapped: 0,
    problem: None,
});
static ON: AtomicBool = AtomicBool::new(false);
static HOLDERS: Switch = Switch::new(&ON);
/// two abrupt ends in a row with swaps live, skipped once
static PAUSED: AtomicBool = AtomicBool::new(false);
static PENDING_W: OnceLock<Vec<u16>> = OnceLock::new();
static PENDING_DOWN: AtomicBool = AtomicBool::new(false);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn marker() -> Option<PathBuf> {
    crate::paths::root().map(|r| r.join("sounds.on"))
}

fn pending() -> Option<PathBuf> {
    crate::paths::root().map(|r| r.join("sounds-pending"))
}

/// DllMain: swaps from the cache only, a full scan waits for the plugin
pub(crate) fn apply_at_startup() {
    if !marker().is_some_and(|m| m.exists()) {
        return;
    }
    let abrupt = pending()
        .as_deref()
        .map(crate::crash_marker::abrupt_ends)
        .unwrap_or(0);
    if abrupt >= crate::crash_marker::LIMIT {
        log::warn!("sounds: Discord didn't close normally {abrupt} times in a row with custom sounds on; leaving Discord's sounds alone this time");
        PAUSED.store(true, Ordering::SeqCst);
        if let Some(p) = pending() {
            let _ = std::fs::remove_file(p);
        }
        return;
    }
    let Some(module) = crate::image::MainModule::current() else {
        return;
    };
    let Ok(pe) = module.parse() else { return };
    let base = module.base as usize;
    let Some(t) = switch::cached_only(
        &pe,
        "sounds",
        |t| table::verify(&pe, base as u64, t),
        table::parse,
    ) else {
        log::info!("sounds: no cached sound table yet, swapping once the plugin starts");
        return;
    };
    let settings = Settings::load();
    let mut st = lock(&STATE);
    st.table = Some((base, t));
    match apply_locked(&mut st, &settings.sounds, abrupt) {
        Ok(n) => log::info!("sounds: {n} of Discord's sounds swapped at startup"),
        Err(e) => log::warn!("sounds: {e}"),
    }
}

fn ensure_table(st: &mut State) -> Result<(), String> {
    if st.table.is_some() {
        return Ok(());
    }
    let module = crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
    let pe = module.parse().map_err(|e| e.to_string())?;
    let base = module.base as usize;
    let t = switch::cached(
        &pe,
        "sounds",
        || table::locate(&pe, base as u64),
        |t| table::verify(&pe, base as u64, t),
        table::parse,
        table::format,
    )?;
    st.table = Some((base, t));
    Ok(())
}

pub(crate) fn set_on(by: &str, on: bool) -> Result<(), String> {
    if on && PAUSED.swap(false, Ordering::SeqCst) {
        return Err("custom sounds were paused because Discord didn't close normally twice in a row with them on. Switch the plugin on again to retry".into());
    }
    let mut st = lock(&STATE);
    if on {
        ensure_table(&mut st)
            .map_err(|e| format!("can't find Discord's sounds in this version: {e}"))?;
    }
    if let Some(now) = HOLDERS.set(by, on) {
        if let Some(m) = marker() {
            let _ = if now {
                std::fs::write(&m, b"on")
            } else {
                std::fs::remove_file(&m)
            };
        }
        log::info!("sounds: {}", if now { "on" } else { "off" });
    }
    let choices = if ON.load(Ordering::SeqCst) {
        Settings::load().sounds
    } else {
        BTreeMap::new()
    };
    if st.table.is_some() {
        apply_locked(&mut st, &choices, 0)?;
    }
    Ok(())
}

pub(crate) fn release(by: &str) {
    let _ = set_on(by, false);
}

pub(crate) fn held_by(id: &str) -> bool {
    HOLDERS.holds(id)
}

pub(crate) fn active() -> bool {
    ON.load(Ordering::SeqCst)
}

/// settings page changed a slot
pub(crate) fn refresh(choices: &BTreeMap<String, String>) -> Result<(), String> {
    if !active() {
        return Ok(());
    }
    let mut st = lock(&STATE);
    apply_locked(&mut st, choices, 0).map(|_| ())
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Status {
    pub found: usize,
    pub swapped: usize,
    pub problem: Option<String>,
}

pub(crate) fn status() -> Status {
    let st = lock(&STATE);
    Status {
        found: st.table.as_ref().map_or(0, |(_, t)| t.len()),
        swapped: st.swapped,
        problem: st.problem.clone(),
    }
}

/// clean exit, no alloc
pub(crate) fn on_exit() {
    if PENDING_DOWN.swap(false, Ordering::SeqCst) {
        if let Some(w) = PENDING_W.get() {
            crate::crash_marker::remove(w);
        }
    }
}

/// crash marker down while anything is swapped
fn mark_pending(abrupt: u32) {
    if PENDING_DOWN.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(p) = pending() {
        let w = crate::crash_marker::put(&p, abrupt);
        let _ = PENDING_W.set(w);
    }
}

type Loader = Box<dyn FnOnce() -> Result<Vec<u8>, String>>;

fn buffer(st: &mut State, c: &Choice) -> Result<&'static [u8], String> {
    let (key, load): (String, Loader) = match c {
        Choice::Builtin(id) => {
            let b = synth::find(id).ok_or("unknown built in sound")?;
            (c.key(), Box::new(move || Ok(synth::render(b))))
        }
        Choice::File(name) => {
            let dir = import::dir().ok_or("LOCALAPPDATA isn't set")?;
            let path = import::path_of(&dir, name).ok_or("bad file name")?;
            let meta = std::fs::metadata(&path)
                .map_err(|_| format!("{name} is gone from the sounds folder"))?;
            let stamp = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let key = format!("{}:{}:{stamp}", c.key(), meta.len());
            (key, Box::new(move || load_file(&path)))
        }
    };
    if let Some(b) = st.buffers.get(&key) {
        return Ok(b);
    }
    let bytes: &'static [u8] = Box::leak(load()?.into_boxed_slice());
    st.buffers.insert(key, bytes);
    Ok(bytes)
}

/// checked again here, the folder can be edited by hand
fn load_file(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let meta = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?;
    if meta.len() as usize > import::MAX_FILE {
        return Err(format!("{name} is too big"));
    }
    let b = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
    if b.starts_with(b"RIFF") {
        import::normalise_wav(&b).map_err(|e| format!("{name}: {e}"))
    } else {
        import::check_mp3(&b).map_err(|e| format!("{name}: {e}"))?;
        Ok(b)
    }
}

/// points every record at what its slot wants, or back at discord's own
fn apply_locked(
    st: &mut State,
    choices: &BTreeMap<String, String>,
    abrupt: u32,
) -> Result<usize, String> {
    let (base, t) = st.table.clone().ok_or("Discord's sounds weren't found")?;
    let mut problems = Vec::new();
    let mut swapped = 0;
    for s in SLOTS {
        let want = match choices.get(s.id).and_then(|c| Choice::parse(c)) {
            Some(c) => match buffer(st, &c) {
                Ok(b) => Some((b.as_ptr() as u64, b.len() as u64)),
                Err(e) => {
                    problems.push(format!("{}: {e}", s.label));
                    None
                }
            },
            None => None,
        };
        for name in s.names {
            let Some(&rva) = t.get(*name) else { continue };
            let addr = base + rva as usize;
            // checked against the live image before every write
            if !record_ok(base, rva, name) {
                problems.push(format!("{name} changed under me, left alone"));
                continue;
            }
            let cur = unsafe { read_data(addr) };
            let orig = *st.originals.entry(rva).or_insert(cur);
            let next = want.unwrap_or(orig);
            if want.is_some() {
                swapped += 1;
            }
            if next != cur {
                if want.is_some() {
                    mark_pending(abrupt);
                }
                unsafe { write_data(addr, cur, next)? };
            }
        }
    }
    st.swapped = swapped;
    st.problem = (!problems.is_empty()).then(|| problems.join("\n"));
    if swapped == 0 {
        on_exit();
    }
    Ok(swapped)
}

fn record_ok(base: usize, rva: u32, name: &str) -> bool {
    let Some(module) = crate::image::MainModule::current() else {
        return false;
    };
    let Ok(pe) = module.parse() else { return false };
    table::name_of(&pe, base as u64, rva).as_deref() == Some(name)
}

/// # Safety
/// addr is a located sound record in the live image
unsafe fn read_data(addr: usize) -> (u64, u64) {
    let p = (addr + 16) as *const u64;
    (
        std::ptr::read_volatile(p),
        std::ptr::read_volatile(p.add(1)),
    )
}

/// two aligned 8 byte stores. the order keeps a reader in bounds whichever half it
/// sees first: growing moves the pointer first, shrinking the length
///
/// # Safety
/// addr is a located sound record and both buffers stay alive forever
unsafe fn write_data(addr: usize, cur: (u64, u64), next: (u64, u64)) -> Result<(), String> {
    use windows_sys::Win32::System::Memory::{
        VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, PAGE_WRITECOPY,
    };
    let region = (addr + 16) as *const core::ffi::c_void;
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    if VirtualProtect(region, 16, PAGE_READWRITE, &mut old) == 0
        && VirtualProtect(region, 16, PAGE_WRITECOPY, &mut old) == 0
    {
        return Err(format!(
            "can't make Discord's sound table writable (error {})",
            windows_sys::Win32::Foundation::GetLastError()
        ));
    }
    let ptr = (addr + 16) as *mut u64;
    let len = ptr.add(1);
    if next.1 >= cur.1 {
        std::ptr::write_volatile(ptr, next.0);
        std::ptr::write_volatile(len, next.1);
    } else {
        std::ptr::write_volatile(len, next.1);
        std::ptr::write_volatile(ptr, next.0);
    }
    let mut ignored: PAGE_PROTECTION_FLAGS = 0;
    VirtualProtect(region, 16, old, &mut ignored);
    Ok(())
}

// previews

pub(crate) fn preview(c: &Choice) -> Result<(), String> {
    match c {
        Choice::Builtin(id) => {
            let b = synth::find(id).ok_or("unknown built in sound")?;
            preview::play(preview::Clip::Wav(synth::render(b)));
        }
        Choice::File(name) => {
            let dir = import::dir().ok_or("LOCALAPPDATA isn't set")?;
            let path = import::path_of(&dir, name).ok_or("bad file name")?;
            let b = load_file(&path)?;
            preview::play(if b.starts_with(b"RIFF") {
                preview::Clip::Wav(b)
            } else {
                preview::Clip::Mp3(b)
            });
        }
    }
    Ok(())
}

/// discord's own sound for a slot, straight from its table
pub(crate) fn preview_default(slot: &str) -> Result<(), String> {
    let s = find_slot(slot).ok_or("unknown sound")?;
    let mut st = lock(&STATE);
    ensure_table(&mut st)?;
    let (base, t) = st.table.clone().ok_or("Discord's sounds weren't found")?;
    let name = s
        .names
        .iter()
        .find(|n| t.contains_key(**n))
        .ok_or("Discord has no sound for this")?;
    let rva = t[*name];
    let (ptr, len) = match st.originals.get(&rva) {
        Some(o) => *o,
        None => unsafe { read_data(base + rva as usize) },
    };
    if len == 0 || len > table::MAX_DATA {
        return Err("Discord's sound looks wrong".into());
    }
    // discord's own buffer lives in its image for the whole run
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) }.to_vec();
    drop(st);
    preview::play(preview::Clip::Mp3(bytes));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_round_trip() {
        for s in ["builtin:chime", "builtin:ring-harp", "file:my-ring.mp3"] {
            assert_eq!(Choice::parse(s).unwrap().key(), s);
        }
        assert_eq!(Choice::parse("builtin:nope"), None);
        assert_eq!(Choice::parse("file:"), None);
        assert_eq!(Choice::parse("chime"), None);
    }

    #[test]
    fn slots_are_unique_and_grouped() {
        let mut ids: Vec<_> = SLOTS.iter().map(|s| s.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), SLOTS.len());
        let mut names: Vec<_> = SLOTS.iter().flat_map(|s| s.names.iter()).collect();
        let n = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), n, "a sound is in two slots");
        assert!(SLOTS.iter().all(|s| GROUPS.contains(&s.group)));
    }

    #[test]
    fn swaps_point_records_at_buffers_and_back() {
        // a fake record in my own memory
        let mut rec = [0u64; 4];
        let orig = (0x1111u64, 50u64);
        rec[2] = orig.0;
        rec[3] = orig.1;
        let addr = rec.as_mut_ptr() as usize;
        let buf: &'static [u8] = Box::leak(vec![1u8; 80].into_boxed_slice());
        let next = (buf.as_ptr() as u64, 80);
        unsafe {
            write_data(addr, orig, next).unwrap();
            assert_eq!(read_data(addr), next);
            write_data(addr, next, orig).unwrap();
            assert_eq!(read_data(addr), orig);
        }
    }
}
