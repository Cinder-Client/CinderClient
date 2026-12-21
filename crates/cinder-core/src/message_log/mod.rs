//! message logger: keeps deleted and edited messages
//!
//! gateway events go to handlers listed in a {event name, handler} table, each handler
//! gets the event json (ptr/len at +0x10/+0x18 of its 3rd arg). while the logger is on,
//! cinder copies the json of a few events and lets discord's handler run as normal
//! (observing hook, every reg + stack arg untouched):
//! - MESSAGE_CREATE: remembered (memory only)
//! - MESSAGE_UPDATE: old text goes into the edit history
//! - MESSAGE_DELETE / _BULK: the remembered message moves into the log as deleted
//! - READY, GUILD_*, CHANNEL_*, THREAD_*: channel and server names
//!
//! finding it: the gateway records sit near a MESSAGE_CREATE record (that name only
//! shows up in the gateway tables), read by name. both copies of the table must agree
//! a payload that isn't readable or doesn't look like json turns that hook off and
//! logs it. message text never goes in cinder's log file

pub(crate) mod channels;
pub(crate) mod store;

use crate::switch::{self, Switch};
use cinder_locator::{unwind::FunctionTable, Pe};
use retour::RawDetour;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
pub use store::Entry;
use store::{Kind, Store};

/// (event, kind, required)
const EVENTS: &[(&str, Kind, bool)] = &[
    ("MESSAGE_CREATE", Kind::Create, true),
    ("MESSAGE_UPDATE", Kind::Update, true),
    ("MESSAGE_DELETE", Kind::Delete, true),
    ("MESSAGE_DELETE_BULK", Kind::Delete, true),
    ("READY", Kind::Ready, false),
    ("GUILD_CREATE", Kind::Guild, false),
    ("GUILD_UPDATE", Kind::Guild, false),
    ("CHANNEL_CREATE", Kind::Channel, false),
    ("CHANNEL_UPDATE", Kind::Channel, false),
    ("THREAD_CREATE", Kind::Channel, false),
    ("THREAD_LIST_SYNC", Kind::Threads, false),
    // frequent events, just a chance on discord's thread to pull messages removed
    // from the log out of the chat (take_out_of_chat)
    ("PRESENCE_UPDATE", Kind::Tick, false),
    ("TYPING_START", Kind::Tick, false),
    ("MESSAGE_ACK", Kind::Tick, false),
    // friend list changes, for relations
    ("RELATIONSHIP_ADD", Kind::Relationship, false),
    ("RELATIONSHIP_REMOVE", Kind::Relationship, false),
    ("RELATIONSHIP_UPDATE", Kind::Relationship, false),
    // for the call timer
    ("VOICE_STATE_UPDATE", Kind::Voice, false),
    ("VOICE_STATE_UPDATE_BATCH", Kind::Voice, false),
    ("VOICE_SERVER_UPDATE", Kind::VoiceServer, false),
];
const ANCHOR: &str = "MESSAGE_CREATE";
/// name ptr, name len, handler
const RECORD: usize = 24;
/// the other gateway records are within ~2KB in 2.0.101321
const WINDOW: u32 = 0x4000;
/// one per distinct handler + the requests behind own deletes and relationship changes
const SLOTS: usize = 24;
/// more request builders on the relationships route than this and i don't guess
const MAX_RELATION_REQUESTS: usize = 6;
/// READY can be tens of MB
const MAX_PAYLOAD: usize = 64 << 20;
/// over this gets dropped
const QUEUE: usize = 1024;
const SAVE_EVERY: Duration = Duration::from_secs(2);

// locate

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub name: String,
    pub handler: u32,
    pub record: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    pub events: Vec<Found>,
    pub channels: Option<channels::ChannelLookup>,
    pub keep: Option<channels::Keep>,
    pub local_delete: Option<u32>,
    /// request builders on /users/@me/relationships/{id}
    pub local_relations: Vec<u32>,
}

fn kind_of(name: &str) -> Option<Kind> {
    EVENTS.iter().find(|e| e.0 == name).map(|e| e.1)
}

fn record<'a>(
    pe: &Pe<'a>,
    blob: &[u8],
    i: usize,
    ptr_base: u64,
    text: (u32, u32),
) -> Option<(&'a [u8], u32)> {
    let word = |k: usize| {
        blob.get(i + 8 * k..i + 8 * k + 8)
            .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    };
    let (p, l, h) = (word(0)?, word(1)?, word(2)?);
    if !(1..=64).contains(&l) {
        return None;
    }
    let h = u32::try_from(h.checked_sub(ptr_base)?).ok()?;
    if !(text.0..text.1).contains(&h) {
        return None;
    }
    let name = pe.read_rva(u32::try_from(p.checked_sub(ptr_base)?).ok()?, l as usize)?;
    name.iter()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
        .then_some((name, h))
}

pub(crate) fn locate(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let (tva, code) = switch::text(pe)?;
    let text = (tva, tva + code.len() as u32);
    let rdata = pe.section_by_name(".rdata").ok_or("no .rdata section")?;
    let blob = pe.section_bytes(rdata).ok_or("can't read .rdata")?;
    let rva = |i: usize| rdata.virtual_address + i as u32;

    // every record for an event cinder reads. the gateway ones sit near a MESSAGE_CREATE
    // record (the right-click menu's MESSAGE_DELETE action is in a table far away)
    let mut wanted: Vec<(String, u32, u32)> = Vec::new();
    let mut anchors: Vec<u32> = Vec::new();
    for i in (0..blob.len().saturating_sub(RECORD)).step_by(8) {
        let Some((name, handler)) = record(pe, blob, i, ptr_base, text) else {
            continue;
        };
        let Ok(name) = std::str::from_utf8(name) else {
            continue;
        };
        if name == ANCHOR {
            anchors.push(rva(i));
        }
        if kind_of(name).is_some() {
            wanted.push((name.to_string(), handler, rva(i)));
        }
    }
    if anchors.is_empty() {
        return Err("Discord's gateway event table isn't in this build".into());
    }
    let mut by_name: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for (name, handler, at) in wanted {
        if !anchors.iter().any(|&a| a.abs_diff(at) <= WINDOW) {
            continue;
        }
        match by_name.get(&name) {
            Some(&(h, _)) if h != handler => {
                return Err(format!(
                    "Discord's event tables disagree about {name}; refusing to guess"
                ))
            }
            Some(_) => {}
            None => {
                by_name.insert(name, (handler, at));
            }
        }
    }
    let mut events = Vec::new();
    for &(name, _, required) in EVENTS {
        match by_name.get(name) {
            Some(&(handler, record)) => {
                if ft.function_start(handler) != Some(handler) {
                    return Err(format!("{name}'s handler doesn't start a function"));
                }
                events.push(Found {
                    name: name.to_string(),
                    handler,
                    record,
                });
            }
            None if required => return Err(format!("no handler for {name} in this build")),
            None => {}
        }
    }
    // a friend or voice event sharing a handler with something else isn't worth breaking
    // the logger
    for kind in [Kind::Relationship, Kind::Voice, Kind::VoiceServer] {
        let others: BTreeSet<u32> = events
            .iter()
            .filter(|f| kind_of(&f.name) != Some(kind))
            .map(|f| f.handler)
            .collect();
        events.retain(|f| {
            let shared = kind_of(&f.name) == Some(kind) && others.contains(&f.handler);
            if shared {
                log::warn!("message log: {} shares a handler, not watched", f.name);
            }
            !shared
        });
    }
    hooks_for(&events)?;
    let channels = create_handler(&events).and_then(|h| match channels::locate(pe, h) {
        Ok(c) => Some(c),
        Err(e) => {
            log::warn!("message log: channel names: {e}");
            None
        }
    });
    let keep = handler_of(&events, "MESSAGE_DELETE").and_then(|h| match channels::keep(pe, h) {
        Ok(k) => Some(k),
        Err(e) => {
            log::warn!("message log: deleted messages can't stay in the chat: {e}");
            None
        }
    });
    let local_delete = match channels::local_delete(pe, ptr_base) {
        Ok(f) => Some(f),
        Err(e) => {
            log::warn!("message log: can't tell your own deletes apart: {e}");
            None
        }
    };
    let local_relations = match channels::relationship_requests(pe) {
        Ok(v) if v.len() <= MAX_RELATION_REQUESTS => v,
        Ok(v) => {
            log::warn!(
                "message log: {} requests use the relationships route; refusing to guess",
                v.len()
            );
            Vec::new()
        }
        Err(e) => {
            log::warn!("message log: can't tell my own friend changes apart: {e}");
            Vec::new()
        }
    };
    Ok(Located {
        events,
        channels,
        keep,
        local_delete,
        local_relations,
    })
}

fn handler_of(events: &[Found], name: &str) -> Option<u32> {
    events.iter().find(|f| f.name == name).map(|f| f.handler)
}

fn create_handler(events: &[Found]) -> Option<u32> {
    handler_of(events, "MESSAGE_CREATE")
}

fn hooks_for(events: &[Found]) -> Result<Vec<(u32, Kind)>, String> {
    let mut by_handler: BTreeMap<u32, Kind> = BTreeMap::new();
    for f in events {
        let kind = kind_of(&f.name).ok_or("unknown event")?;
        match by_handler.insert(f.handler, kind) {
            Some(k) if k != kind => {
                return Err(format!(
                    "{} shares a handler with a different kind of event",
                    f.name
                ))
            }
            _ => {}
        }
    }
    if by_handler.len() > SLOTS {
        return Err("more event handlers than Cinder has hooks for".into());
    }
    Ok(by_handler.into_iter().collect())
}

fn verify(pe: &Pe, ptr_base: u64, l: &Located) -> bool {
    let (Ok((tva, code)), Some(ft)) = (switch::text(pe), FunctionTable::new(pe)) else {
        return false;
    };
    let text = (tva, tva + code.len() as u32);
    let Some(rdata) = pe.section_by_name(".rdata") else {
        return false;
    };
    let Some(blob) = pe.section_bytes(rdata) else {
        return false;
    };
    let required = EVENTS
        .iter()
        .filter(|e| e.2)
        .all(|e| l.events.iter().any(|f| f.name == e.0));
    let channels_ok = match (&l.channels, create_handler(&l.events)) {
        (None, _) => true,
        (Some(c), Some(h)) => channels::channel_lookup(pe, h, c.kind).is_ok_and(|(map, f, e)| {
            map == c.map && e == c.index && channels::same_code(pe, f, c.lookup)
        }),
        (Some(_), None) => false,
    };
    let keep_ok = match (&l.keep, handler_of(&l.events, "MESSAGE_DELETE")) {
        (None, _) => true,
        (Some(k), Some(h)) => channels::keep(pe, h).is_ok_and(|now| now == *k),
        (Some(_), None) => false,
    };
    let local_ok = l
        .local_delete
        .is_none_or(|f| ft.function_start(f) == Some(f) && channels::loads_route(pe, f));
    let relations_ok = l.local_relations.len() <= MAX_RELATION_REQUESTS
        && l.local_relations
            .iter()
            .all(|&f| ft.function_start(f) == Some(f) && channels::loads_relationship_route(pe, f));
    required
        && relations_ok
        && channels_ok
        && keep_ok
        && local_ok
        && hooks_for(&l.events).is_ok()
        && l.events.iter().all(|f| {
            let i = f.record.wrapping_sub(rdata.virtual_address) as usize;
            record(pe, blob, i, ptr_base, text) == Some((f.name.as_bytes(), f.handler))
                && ft.function_start(f.handler) == Some(f.handler)
        })
}

/// bump on format changes so old files get redone
const CACHE_VERSION: &str = "v7";

fn format(l: &Located) -> String {
    let mut out = format!("{CACHE_VERSION}\n");
    for f in &l.events {
        out.push_str(&format!("{} {:x} {:x}\n", f.name, f.handler, f.record));
    }
    if let Some(c) = &l.channels {
        out.push_str(&format!(
            "@channels {:x} {:x} {:x} {:x}",
            c.map, c.lookup, c.name, c.kind
        ));
        if let Some(e) = c.index {
            out.push_str(&format!(" {:x} {:x} {:x}", e.ptr, e.len, e.stride));
        }
        out.push('\n');
    }
    if let Some(k) = &l.keep {
        out.push_str(&format!("@keep {:x}\n", k.ok));
    }
    if let Some(f) = l.local_delete {
        out.push_str(&format!("@localdelete {f:x}\n"));
    }
    if !l.local_relations.is_empty() {
        out.push_str("@localrelations");
        for f in &l.local_relations {
            out.push_str(&format!(" {f:x}"));
        }
        out.push('\n');
    }
    out
}

fn parse(s: &str) -> Option<Located> {
    let mut lines = s.lines().filter(|l| !l.trim().is_empty());
    if lines.next()?.trim() != CACHE_VERSION {
        return None;
    }
    let lines: Vec<&str> = lines.collect();
    let hex = |w: Option<&str>| w.and_then(|w| u32::from_str_radix(w, 16).ok());
    let mut channels = None;
    let mut keep = None;
    let mut local_delete = None;
    let mut local_relations = Vec::new();
    for l in &lines {
        let mut w = l.split_whitespace();
        match w.next() {
            Some("@channels") => {
                let (map, lookup, name, kind) = (
                    hex(w.next())?,
                    hex(w.next())?,
                    hex(w.next())?,
                    hex(w.next())?,
                );
                let index = match w.next() {
                    None => None,
                    first => Some(channels::Entries {
                        ptr: hex(first)?,
                        len: hex(w.next())?,
                        stride: hex(w.next())?,
                    }),
                };
                channels = Some(channels::ChannelLookup {
                    map,
                    lookup,
                    name,
                    kind,
                    index,
                });
            }
            Some("@keep") => {
                keep = Some(channels::Keep {
                    ok: u64::from_str_radix(w.next()?, 16).ok()?,
                });
            }
            Some("@localdelete") => local_delete = Some(hex(w.next())?),
            Some("@localrelations") => {
                local_relations = w.map(|x| hex(Some(x))).collect::<Option<Vec<_>>>()?;
            }
            _ => {}
        }
    }
    let events = lines
        .iter()
        .filter(|l| !l.starts_with('@'))
        .map(|l| {
            let mut w = l.split_whitespace();
            let name = w.next()?.to_string();
            kind_of(&name)?;
            Some(Found {
                name,
                handler: u32::from_str_radix(w.next()?, 16).ok()?,
                record: u32::from_str_radix(w.next()?, 16).ok()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    (!events.is_empty()).then_some(Located {
        events,
        channels,
        keep,
        local_delete,
        local_relations,
    })
}

pub(crate) fn locate_cached(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    switch::cached(
        pe,
        "message-log",
        || locate(pe, ptr_base),
        |l| verify(pe, ptr_base, l),
        parse,
        format,
    )
}

// hooks

static ORIGINAL: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
static SLOT_KIND: [AtomicU8; SLOTS] = [const { AtomicU8::new(u8::MAX) }; SLOTS];
/// payloads weren't what cinder expects, they pass straight on
static SLOT_OFF: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];
static ON: AtomicBool = AtomicBool::new(false);
static HOLDERS: Switch = Switch::new(&ON);
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
/// kind, json, and for messages the channel name from discord's store
type Event = (Kind, Vec<u8>, Option<String>);
static SENDER: OnceLock<SyncSender<Event>> = OnceLock::new();
/// (module base, lookup, hook slot of the handler it was found in)
static CHANNELS: OnceLock<(usize, channels::ChannelLookup, usize)> = OnceLock::new();
static KEEP: OnceLock<KeepSlots> = OnceLock::new();
/// read by the hook stub
static OK_RESULT: AtomicU64 = AtomicU64::new(0);
/// deleted messages stay in chat in red (on unless unticked)
static IN_CHAT: AtomicBool = AtomicBool::new(true);

#[derive(Debug, Clone, Copy)]
struct KeepSlots {
    ok: u64,
    delete: usize,
    update: usize,
}
static DROPPED: AtomicU64 = AtomicU64::new(0);
/// friend list events are hooked
static RELATIONSHIPS: AtomicBool = AtomicBool::new(false);
/// voice events are hooked
static VOICE: AtomicBool = AtomicBool::new(false);

const KINDS: [Kind; 13] = [
    Kind::Create,
    Kind::Update,
    Kind::Delete,
    Kind::Ready,
    Kind::Guild,
    Kind::Channel,
    Kind::Threads,
    Kind::Tick,
    Kind::LocalDelete,
    Kind::Relationship,
    Kind::LocalRelation,
    Kind::Voice,
    Kind::VoiceServer,
];

fn kind_code(k: Kind) -> u8 {
    KINDS.iter().position(|x| *x == k).unwrap_or(0) as u8
}

/// # Safety
/// only queries the address space, never dereferences `p`
pub(crate) unsafe fn readable(p: *const u8, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READ,
        PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY,
        PAGE_READWRITE, PAGE_WRITECOPY,
    };
    if p.is_null() || len == 0 {
        return false;
    }
    let Some(end) = (p as usize).checked_add(len) else {
        return false;
    };
    let mut at = p as usize;
    while at < end {
        let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        let got = VirtualQuery(
            at as *const core::ffi::c_void,
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        );
        if got == 0 || mbi.State != MEM_COMMIT {
            return false;
        }
        let prot = mbi.Protect;
        let reads = PAGE_READONLY
            | PAGE_READWRITE
            | PAGE_WRITECOPY
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY;
        if prot & (PAGE_GUARD | PAGE_NOACCESS) != 0 || prot & reads == 0 {
            return false;
        }
        at = mbi.BaseAddress as usize + mbi.RegionSize;
    }
    true
}

fn switch_off(slot: usize, why: &str) {
    if !SLOT_OFF[slot].swap(true, Ordering::SeqCst) {
        log::warn!("message log: hook {slot}: {why}; it passes events straight on now");
    }
}

/// # Safety
/// `payload` is the handler's 3rd arg, only read after the memory is checked
unsafe fn payload_json<'a>(payload: *const u8) -> Result<&'a [u8], &'static str> {
    if !readable(payload, 0x20) {
        return Err("its event isn't readable memory");
    }
    let ptr = std::ptr::read_unaligned(payload.add(0x10) as *const *const u8);
    let len = std::ptr::read_unaligned(payload.add(0x18) as *const usize);
    if !(2..=MAX_PAYLOAD).contains(&len) || !readable(ptr, len) {
        return Err("its event data isn't readable memory");
    }
    let json = std::slice::from_raw_parts(ptr, len);
    match json.iter().find(|c| !c.is_ascii_whitespace()) {
        Some(b'{') => Ok(json),
        _ => Err("its event data isn't JSON"),
    }
}

/// the event name next to the json (+0x00/+0x08). call after payload_json said ok
///
/// # Safety
/// `payload` was checked readable for 0x20 bytes
unsafe fn payload_name<'a>(payload: *const u8) -> Option<&'a str> {
    let ptr = std::ptr::read_unaligned(payload as *const *const u8);
    let len = std::ptr::read_unaligned(payload.add(8) as *const usize);
    if !(1..=64).contains(&len) || !readable(ptr, len) {
        return None;
    }
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len))
        .ok()
        .filter(|s| s.bytes().all(|c| c.is_ascii_uppercase() || c == b'_'))
}

fn names_only(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Ready | Kind::Guild | Kind::Channel | Kind::Threads
    )
}

/// # Safety
/// `state` is the handler's 2nd arg, runs on discord's thread before the handler
unsafe fn channel_name(slot: usize, json: &[u8], state: *const u8) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Ids {
        channel_id: String,
    }
    let &(base, ref lookup, create) = CHANNELS.get()?;
    if slot != create {
        return None;
    }
    let id: u64 = serde_json::from_slice::<Ids>(json)
        .ok()?
        .channel_id
        .parse()
        .ok()?;
    channels::name_of(base, lookup, state, id)
}

#[repr(C)]
struct Payload {
    name: *const u8,
    name_len: usize,
    json: *const u8,
    json_len: usize,
}

/// calls discord's handler past the hook (so cinder doesn't see its own event) with a
/// made-up event. true if it returned "Ok"
///
/// # Safety
/// discord's thread inside a handler call, with that call's `state` and `extra` (2nd and 4th args)
unsafe fn call_handler(
    slot: usize,
    name: &str,
    json: &[u8],
    state: *const u8,
    extra: *const u8,
    ok: u64,
) -> bool {
    let f = ORIGINAL[slot].load(Ordering::SeqCst);
    if f == 0 {
        return false;
    }
    let p = Payload {
        name: name.as_ptr(),
        name_len: name.len(),
        json: json.as_ptr(),
        json_len: json.len(),
    };
    // room for whatever the handler writes back
    let mut result = [0u64; 64];
    let f: extern "win64" fn(*mut u64, *const u8, *const Payload, *const u8) -> *mut u64 =
        std::mem::transmute(f);
    f(result.as_mut_ptr(), state, &p, extra);
    result[0] == ok
}

/// a delete about to reach discord: messages cinder knows get shown again in red
/// (handing discord's own MESSAGE_UPDATE handler the changed message), the rest get
/// deleted normally. true = skip discord's delete handler
///
/// # Safety
/// same as call_handler
unsafe fn keep_in_chat(json: &[u8], state: *const u8, extra: *const u8) -> bool {
    let Some(k) = KEEP.get().copied() else {
        return false;
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(json) else {
        return false;
    };
    let snowflake = |x: &serde_json::Value| x.as_str().and_then(|s| s.parse::<u64>().ok());
    let (ids, bulk): (Vec<u64>, bool) = match v["ids"].as_array() {
        Some(a) => (a.iter().filter_map(snowflake).collect(), true),
        None => (snowflake(&v["id"]).into_iter().collect(), false),
    };
    // own deletes go through as usual
    let yours = recent_local_deletes();
    let known: Vec<(u64, Vec<u8>)> = with(|s| {
        ids.iter()
            .filter(|id| !yours.contains(id))
            .filter_map(|&id| s.store.raw(id).map(|r| (id, r.clone())))
            .collect()
    });
    let mut kept = Vec::new();
    for (id, raw) in known {
        let Some(update) = store::red_update(&raw) else {
            continue;
        };
        if call_handler(k.update, "MESSAGE_UPDATE", &update, state, extra, k.ok) {
            kept.push(id);
            if let Ok(m) = serde_json::from_slice::<serde_json::Value>(&raw) {
                if let Some(channel) = snowflake(&m["channel_id"]) {
                    let place = (channel, snowflake(&m["guild_id"]));
                    lock(&IN_CHAT_NOW).insert(id, place);
                }
            }
        }
    }
    if kept.is_empty() {
        return false;
    }
    with(|s| kept.iter().for_each(|&id| s.store.drop_raw(id)));
    let rest: Vec<u64> = ids.into_iter().filter(|id| !kept.contains(id)).collect();
    if bulk && !rest.is_empty() {
        // ones cinder didn't know still get deleted by discord's handler
        let mut trimmed = v.clone();
        trimmed["ids"] = serde_json::Value::Array(
            rest.iter()
                .map(|id| serde_json::Value::String(id.to_string()))
                .collect(),
        );
        if let Ok(j) = serde_json::to_vec(&trimmed) {
            call_handler(k.delete, "MESSAGE_DELETE_BULK", &j, state, extra, k.ok);
        }
    }
    true
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// id -> (channel, server)
static IN_CHAT_NOW: Mutex<BTreeMap<u64, (u64, Option<u64>)>> = Mutex::new(BTreeMap::new());
/// removed from the log, to pull out of the chat at discord's next event
static TAKE_OUT: Mutex<Vec<(u64, u64, Option<u64>)>> = Mutex::new(Vec::new());
static TAKE_OUT_ANY: AtomicBool = AtomicBool::new(false);
static LOCAL: Mutex<Vec<(u64, Instant)>> = Mutex::new(Vec::new());
const LOCAL_FOR: Duration = Duration::from_secs(120);

/// the request behind an own delete is running: note the ids in it. snowflakes
/// (above 2^56) can't be mistaken for pointers (below 2^48)
///
/// # Safety
/// `request` is its 2nd arg, only read after it's checked readable
unsafe fn note_local_delete(request: *const u8) {
    const WORDS: usize = 32;
    if !readable(request, WORDS * 8) {
        return;
    }
    let ids: Vec<u64> = (0..WORDS)
        .map(|i| std::ptr::read_unaligned((request as *const u64).add(i)))
        .filter(|v| (1u64 << 56..1u64 << 63).contains(v))
        .collect();
    if ids.is_empty() {
        return;
    }
    {
        let mut local = lock(&LOCAL);
        local.retain(|(_, t)| t.elapsed() < LOCAL_FOR);
        for &id in &ids {
            if !local.iter().any(|(x, _)| *x == id) && local.len() < 512 {
                local.push((id, Instant::now()));
            }
        }
    }
    // deleting a message shown in red: the servers don't have it anymore so no
    // MESSAGE_DELETE comes back, take it out of the chat here
    take_out(ids);
}

fn recent_local_deletes() -> Vec<u64> {
    let mut local = lock(&LOCAL);
    local.retain(|(_, t)| t.elapsed() < LOCAL_FOR);
    local.iter().map(|(id, _)| *id).collect()
}

/// discord's own delete handler gets a MESSAGE_DELETE for each
///
/// # Safety
/// same as call_handler
unsafe fn take_out_of_chat(state: *const u8, extra: *const u8) {
    if !TAKE_OUT_ANY.swap(false, Ordering::SeqCst) {
        return;
    }
    let Some(k) = KEEP.get().copied() else {
        return;
    };
    let pending = std::mem::take(&mut *lock(&TAKE_OUT));
    for (id, channel, guild) in pending {
        let mut v = serde_json::json!({ "id": id.to_string(), "channel_id": channel.to_string() });
        if let Some(g) = guild {
            v["guild_id"] = g.to_string().into();
        }
        if let Ok(j) = serde_json::to_vec(&v) {
            call_handler(k.delete, "MESSAGE_DELETE", &j, state, extra, k.ok);
        }
    }
}

#[cfg(test)]
static TEST_SKIP: AtomicUsize = AtomicUsize::new(usize::MAX);

/// every hook calls this before discord's handler (payload, state, 4th arg)
/// non-zero = skip the handler, it got dealt with here
extern "win64" fn observe(
    slot: u64,
    payload: *const u8,
    state: *const u8,
    extra: *const u8,
) -> u64 {
    let skip = std::panic::catch_unwind(|| {
        let slot = slot as usize;
        #[cfg(test)]
        if TEST_SKIP.load(Ordering::SeqCst) == slot {
            return true;
        }
        if slot >= SLOTS || SLOT_OFF[slot].load(Ordering::Relaxed) {
            return false;
        }
        let Some(&kind) = KINDS.get(SLOT_KIND[slot].load(Ordering::Relaxed) as usize) else {
            return false;
        };
        if kind == Kind::LocalDelete {
            // not a gateway handler, its 2nd arg is the request
            unsafe { note_local_delete(state) };
            return false;
        }
        if kind == Kind::LocalRelation {
            unsafe { crate::relations::note_local([state, payload, extra]) };
            return false;
        }
        unsafe { take_out_of_chat(state, extra) };
        unsafe { crate::read_all::on_gateway_event(state) };
        if kind == Kind::Tick {
            return false;
        }
        if matches!(kind, Kind::Voice | Kind::VoiceServer) {
            match unsafe { payload_json(payload) } {
                Ok(json) if kind == Kind::Voice => crate::voice::on_state(json),
                Ok(json) => crate::voice::on_server(json),
                Err(why) => switch_off(slot, why),
            }
            return false;
        }
        if kind == Kind::Relationship {
            match unsafe { payload_json(payload).map(|j| (payload_name(payload), j)) } {
                Ok((Some(name), json)) => crate::relations::on_change(name, json),
                Ok((None, _)) => switch_off(slot, "its event has no readable name"),
                Err(why) => switch_off(slot, why),
            }
            return false;
        }
        // the gateway hook hands it over
        if kind == Kind::Ready && crate::gateway::installed() {
            return false;
        }
        // message events only while on, names whenever the hooks are in (so READY gets seen)
        let on = ON.load(Ordering::Relaxed);
        if !on && !names_only(kind) {
            return false;
        }
        match unsafe { payload_json(payload) } {
            Ok(json) => {
                if kind == Kind::Ready {
                    crate::relations::on_ready(json);
                }
                let name = match kind {
                    Kind::Create => unsafe { channel_name(slot, json, state) },
                    _ => None,
                };
                if let Some(tx) = SENDER.get() {
                    if tx.try_send((kind, json.to_vec(), name)).is_err() {
                        DROPPED.fetch_add(1, Ordering::Relaxed);
                    }
                }
                let keep = on
                    && kind == Kind::Delete
                    && IN_CHAT.load(Ordering::Relaxed)
                    && KEEP.get().is_some_and(|k| k.delete == slot);
                keep && unsafe { keep_in_chat(json, state, extra) }
            }
            Err(why) => {
                switch_off(slot, why);
                false
            }
        }
    });
    matches!(skip, Ok(true)) as u64
}

// one hook per slot: save arg regs, tell observe (slot, payload = r8, state = rdx,
// extra = r9), restore, jump into discord's handler. if observe dealt with it the
// handler is skipped: result slot (rcx) gets "Ok" and the hook returns it
// frame 0x88: [0,0x20) shadow, 0x20..0x40 rcx/rdx/r8/r9, 0x40..0x80 xmm0-3
macro_rules! hook {
    ($name:literal, $slot:literal, $off:literal) => {
        std::arch::global_asm!(
            ".text",
            concat!(".globl ", $name),
            ".p2align 4",
            concat!($name, ":"),
            concat!(".seh_proc ", $name),
            "sub rsp, 0x88",
            ".seh_stackalloc 0x88",
            ".seh_endprologue",
            "mov [rsp + 0x20], rcx",
            "mov [rsp + 0x28], rdx",
            "mov [rsp + 0x30], r8",
            "mov [rsp + 0x38], r9",
            "movaps [rsp + 0x40], xmm0",
            "movaps [rsp + 0x50], xmm1",
            "movaps [rsp + 0x60], xmm2",
            "movaps [rsp + 0x70], xmm3",
            "mov rdx, [rsp + 0x30]",
            "mov r8, [rsp + 0x28]",
            "mov r9, [rsp + 0x38]",
            concat!("mov ecx, ", $slot),
            "call {observe}",
            "test rax, rax",
            "jnz 3f",
            "mov rcx, [rsp + 0x20]",
            "mov rdx, [rsp + 0x28]",
            "mov r8, [rsp + 0x30]",
            "mov r9, [rsp + 0x38]",
            "movaps xmm0, [rsp + 0x40]",
            "movaps xmm1, [rsp + 0x50]",
            "movaps xmm2, [rsp + 0x60]",
            "movaps xmm3, [rsp + 0x70]",
            "add rsp, 0x88",
            concat!("jmp qword ptr [rip + {orig} + ", $off, "]"),
            "3:",
            "mov rcx, [rsp + 0x20]",
            "mov rax, [rip + {ok}]",
            "mov [rcx], rax",
            "mov rax, rcx",
            "add rsp, 0x88",
            "ret",
            ".seh_endproc",
            observe = sym observe,
            orig = sym ORIGINAL,
            ok = sym OK_RESULT,
        );
    };
}

hook!("cinder_msglog_hook_0", "0", "0");
hook!("cinder_msglog_hook_1", "1", "8");
hook!("cinder_msglog_hook_2", "2", "16");
hook!("cinder_msglog_hook_3", "3", "24");
hook!("cinder_msglog_hook_4", "4", "32");
hook!("cinder_msglog_hook_5", "5", "40");
hook!("cinder_msglog_hook_6", "6", "48");
hook!("cinder_msglog_hook_7", "7", "56");
hook!("cinder_msglog_hook_8", "8", "64");
hook!("cinder_msglog_hook_9", "9", "72");
hook!("cinder_msglog_hook_10", "10", "80");
hook!("cinder_msglog_hook_11", "11", "88");
hook!("cinder_msglog_hook_12", "12", "96");
hook!("cinder_msglog_hook_13", "13", "104");
hook!("cinder_msglog_hook_14", "14", "112");
hook!("cinder_msglog_hook_15", "15", "120");
hook!("cinder_msglog_hook_16", "16", "128");
hook!("cinder_msglog_hook_17", "17", "136");
hook!("cinder_msglog_hook_18", "18", "144");
hook!("cinder_msglog_hook_19", "19", "152");
hook!("cinder_msglog_hook_20", "20", "160");
hook!("cinder_msglog_hook_21", "21", "168");
hook!("cinder_msglog_hook_22", "22", "176");
hook!("cinder_msglog_hook_23", "23", "184");

unsafe extern "win64" {
    fn cinder_msglog_hook_0();
    fn cinder_msglog_hook_1();
    fn cinder_msglog_hook_2();
    fn cinder_msglog_hook_3();
    fn cinder_msglog_hook_4();
    fn cinder_msglog_hook_5();
    fn cinder_msglog_hook_6();
    fn cinder_msglog_hook_7();
    fn cinder_msglog_hook_8();
    fn cinder_msglog_hook_9();
    fn cinder_msglog_hook_10();
    fn cinder_msglog_hook_11();
    fn cinder_msglog_hook_12();
    fn cinder_msglog_hook_13();
    fn cinder_msglog_hook_14();
    fn cinder_msglog_hook_15();
    fn cinder_msglog_hook_16();
    fn cinder_msglog_hook_17();
    fn cinder_msglog_hook_18();
    fn cinder_msglog_hook_19();
    fn cinder_msglog_hook_20();
    fn cinder_msglog_hook_21();
    fn cinder_msglog_hook_22();
    fn cinder_msglog_hook_23();
}

fn hook_address(slot: usize) -> *const () {
    let all: [unsafe extern "win64" fn(); SLOTS] = [
        cinder_msglog_hook_0,
        cinder_msglog_hook_1,
        cinder_msglog_hook_2,
        cinder_msglog_hook_3,
        cinder_msglog_hook_4,
        cinder_msglog_hook_5,
        cinder_msglog_hook_6,
        cinder_msglog_hook_7,
        cinder_msglog_hook_8,
        cinder_msglog_hook_9,
        cinder_msglog_hook_10,
        cinder_msglog_hook_11,
        cinder_msglog_hook_12,
        cinder_msglog_hook_13,
        cinder_msglog_hook_14,
        cinder_msglog_hook_15,
        cinder_msglog_hook_16,
        cinder_msglog_hook_17,
        cinder_msglog_hook_18,
        cinder_msglog_hook_19,
        cinder_msglog_hook_20,
        cinder_msglog_hook_21,
        cinder_msglog_hook_22,
        cinder_msglog_hook_23,
    ];
    all[slot] as *const ()
}

// store

struct Shared {
    store: Store,
    /// None until settings are read
    on_disk: Option<bool>,
    saved: Option<Instant>,
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

fn log_file() -> Option<PathBuf> {
    crate::paths::root().map(|r| r.join("message-log.json"))
}

/// reads the saved log first if it's kept on disk
fn with<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    let mut guard = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let shared = guard.get_or_insert_with(|| Shared {
        store: Store::default(),
        on_disk: None,
        saved: None,
    });
    if shared.on_disk.is_none() {
        let on = crate::settings::Settings::load().message_log_on_disk;
        shared.on_disk = Some(on);
        if on {
            if let Some(path) = log_file() {
                shared.store.load(store::load_from(&path));
            }
        }
    }
    f(shared)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn save_now(shared: &mut Shared) {
    if shared.on_disk != Some(true) || !shared.store.dirty {
        return;
    }
    let Some(path) = log_file() else { return };
    match store::save_to(&path, &shared.store.entries()) {
        Ok(()) => shared.store.dirty = false,
        Err(e) => log::warn!("message log: can't save: {e}"),
    }
    shared.saved = Some(Instant::now());
}

fn worker(rx: Receiver<Event>) {
    let mut bad = 0u64;
    loop {
        match rx.recv_timeout(SAVE_EVERY) {
            Ok((kind, json, channel)) => {
                if kind == Kind::Ready {
                    crate::voice::on_ready(&json);
                }
                with(|s| {
                    if s.store
                        .ingest(kind, &json, now_ms(), channel.as_deref())
                        .is_err()
                    {
                        bad += 1;
                        if bad.is_power_of_two() {
                            log::warn!("message log: {bad} event(s) couldn't be read");
                        }
                    }
                });
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
        with(|s| {
            if s.saved.is_none_or(|t| t.elapsed() >= SAVE_EVERY) {
                save_now(s);
            }
        });
    }
}

fn install() -> Result<(), String> {
    INSTALLED
        .get_or_init(|| {
            let module =
                crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
            let pe = module
                .parse()
                .map_err(|e| format!("can't read Discord's image: {e}"))?;
            let t0 = Instant::now();
            let l = locate_cached(&pe, module.base as u64)?;
            let mut hooks = hooks_for(&l.events)?;
            if let Some(f) = l.local_delete {
                if hooks.len() < SLOTS {
                    hooks.push((f, Kind::LocalDelete));
                }
            }
            for &f in &l.local_relations {
                if hooks.len() < SLOTS && !hooks.iter().any(|&(h, _)| h == f) {
                    hooks.push((f, Kind::LocalRelation));
                }
            }
            RELATIONSHIPS.store(
                hooks.iter().any(|&(_, k)| k == Kind::Relationship),
                Ordering::SeqCst,
            );
            VOICE.store(
                hooks.iter().any(|&(_, k)| k == Kind::Voice),
                Ordering::SeqCst,
            );
            let (tx, rx) = sync_channel(QUEUE);
            std::thread::Builder::new()
                .name("cinder-message-log".into())
                .spawn(move || worker(rx))
                .map_err(|e| format!("can't start the message log: {e}"))?;
            let _ = SENDER.set(tx);
            let mut detours: Vec<(&'static RawDetour, usize)> = Vec::new();
            for (slot, &(handler, kind)) in hooks.iter().enumerate() {
                let target = module.base as usize + handler as usize;
                let d = unsafe { RawDetour::new(target as *const (), hook_address(slot)) }
                    .map_err(|e| format!("can't build the message-log hook: {e}"))?;
                let d: &'static RawDetour = Box::leak(Box::new(d));
                ORIGINAL[slot].store(d.trampoline() as *const () as usize, Ordering::SeqCst);
                SLOT_KIND[slot].store(kind_code(kind), Ordering::SeqCst);
                detours.push((d, target));
            }
            if let (Some(c), Some(h)) = (l.channels, create_handler(&l.events)) {
                if let Some(slot) = hooks.iter().position(|&(handler, _)| handler == h) {
                    let _ = CHANNELS.set((module.base as usize, c, slot));
                }
            }
            let slot_of = |name: &str| {
                handler_of(&l.events, name)
                    .and_then(|h| hooks.iter().position(|&(handler, _)| handler == h))
            };
            if let (Some(k), Some(delete), Some(update)) =
                (l.keep, slot_of("MESSAGE_DELETE"), slot_of("MESSAGE_UPDATE"))
            {
                OK_RESULT.store(k.ok, Ordering::SeqCst);
                let _ = KEEP.set(KeepSlots {
                    ok: k.ok,
                    delete,
                    update,
                });
            }
            IN_CHAT.store(
                !crate::settings::Settings::load().message_log_hide_in_chat,
                Ordering::SeqCst,
            );
            crate::threads::enable_when_clear(&detours)
                .map_err(|e| format!("message-log hooks: {e}"))?;
            if CHANNELS.get().is_some() {
                log::info!("message log: channel names come from Discord's channel store");
            }
            if KEEP.get().is_some() {
                log::info!("message log: deleted messages can stay in the chat, in red");
            }
            log::info!(
                "message log: watching {} gateway events through {} handler(s) ({} ms)",
                l.events.len(),
                hooks.len(),
                t0.elapsed().as_millis()
            );
            Ok(())
        })
        .clone()
}

/// READY from the gateway hook, its handler never gets it
pub(crate) fn on_ready(json: &[u8]) {
    if let Some(tx) = SENDER.get() {
        if tx.try_send((Kind::Ready, json.to_vec(), None)).is_err() {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// where discord keeps its channels: offset of the map in the handlers' state, its layout
pub(crate) fn channel_entries() -> Result<(u32, channels::Entries, crate::image::MainModule), String>
{
    let module = crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
    let pe = module
        .parse()
        .map_err(|e| format!("can't read Discord's image: {e}"))?;
    let c = locate_cached(&pe, module.base as u64)?
        .channels
        .ok_or("Discord's channel list wasn't found")?;
    let entries = match c.index {
        Some(e) => e,
        None => channels::entries_of(&pe, &c)?,
    };
    Ok((c.map, entries, module))
}

/// for others that need discord's events (read all). messages only get logged while on
pub(crate) fn install_hooks() -> Result<(), String> {
    install()
}

pub(crate) fn relationships_hooked() -> bool {
    RELATIONSHIPS.load(Ordering::SeqCst)
}

pub(crate) fn voice_hooked() -> bool {
    VOICE.load(Ordering::SeqCst)
}

/// logger was on when discord last closed (plugins don't get stopped then)
fn marker() -> Option<PathBuf> {
    crate::paths::root().map(|r| r.join("message-log.on"))
}

pub(crate) fn armed_at_startup() -> bool {
    marker().is_some_and(|m| m.exists())
}

/// at startup before discord connects, if the logger was on last time, so READY's
/// names get seen. only names until a plugin turns it on
pub(crate) fn arm_at_startup() {
    let wanted = armed_at_startup()
        || crate::relations::armed_at_startup()
        || crate::voice::armed_at_startup();
    if !wanted {
        return;
    }
    match install() {
        Ok(()) => log::info!("message log: hooks in early, for server and channel names"),
        Err(e) => log::warn!("message log: {e}"),
    }
}

pub(crate) fn warm_up() {
    let Some(module) = crate::image::MainModule::current() else {
        return;
    };
    let Ok(pe) = module.parse() else { return };
    if let Err(e) = locate_cached(&pe, module.base as u64) {
        log::warn!("message log: {e}");
    }
}

pub(crate) fn set_on(by: &str, on: bool) -> Result<(), String> {
    if on {
        install().map_err(|e| format!("can't log messages in this version of Discord: {e}"))?;
    }
    if let Some(now) = HOLDERS.set(by, on) {
        if let Some(m) = marker() {
            let _ = if now {
                std::fs::write(&m, b"on")
            } else {
                std::fs::remove_file(&m)
            };
        }
        if !now {
            // stop remembering messages, the log stays until cleared
            with(|s| s.store.forget_mirror());
        }
        log::info!("message log: {}", if now { "on" } else { "off" });
    }
    Ok(())
}

pub(crate) fn release(by: &str) {
    let _ = set_on(by, false);
}

// for the ui

pub(crate) fn capturing() -> bool {
    ON.load(Ordering::Relaxed)
}

pub(crate) fn held_by(id: &str) -> bool {
    HOLDERS.holds(id)
}

pub(crate) fn entries_since(generation: u64) -> Option<(u64, Vec<Entry>)> {
    with(|s| (s.store.generation != generation).then(|| (s.store.generation, s.store.entries())))
}

fn take_out(ids: impl IntoIterator<Item = u64>) {
    let mut shown = lock(&IN_CHAT_NOW);
    let mut out = lock(&TAKE_OUT);
    for id in ids {
        if let Some((channel, guild)) = shown.remove(&id) {
            out.push((id, channel, guild));
        }
    }
    if !out.is_empty() {
        TAKE_OUT_ANY.store(true, Ordering::SeqCst);
    }
}

pub(crate) fn remove(id: u64) {
    with(|s| {
        s.store.remove(id);
        save_now(s);
    });
    take_out([id]);
}

pub(crate) fn clear() {
    with(|s| {
        s.store.clear_log();
        save_now(s);
    });
    let all: Vec<u64> = lock(&IN_CHAT_NOW).keys().copied().collect();
    take_out(all);
}

/// on = saved now, off = the saved copy gets deleted
pub(crate) fn set_on_disk(on: bool) {
    with(|s| {
        s.on_disk = Some(on);
        if on {
            s.store.dirty = true;
            save_now(s);
        } else if let Some(path) = log_file() {
            let _ = std::fs::remove_file(path);
        }
    });
}

pub(crate) fn set_in_chat(on: bool) {
    IN_CHAT.store(on, Ordering::SeqCst);
}

pub(crate) fn can_keep_in_chat() -> bool {
    KEEP.get().is_some()
}

/// remembered right now, dropped so far
pub(crate) fn stats() -> (usize, u64) {
    (
        with(|s| s.store.mirror_len()),
        DROPPED.load(Ordering::Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_round_trip_and_hooks() {
        let l = Located {
            channels: None,
            keep: None,
            local_delete: None,
            local_relations: Vec::new(),
            events: vec![
                Found {
                    name: "MESSAGE_CREATE".into(),
                    handler: 0xc740220,
                    record: 0x153e1d30,
                },
                Found {
                    name: "MESSAGE_DELETE".into(),
                    handler: 0xc7463e0,
                    record: 0x153e1d48,
                },
                Found {
                    name: "MESSAGE_DELETE_BULK".into(),
                    handler: 0xc7463e0,
                    record: 0x153e1d60,
                },
                Found {
                    name: "MESSAGE_UPDATE".into(),
                    handler: 0xc74a300,
                    record: 0x153e1d78,
                },
            ],
        };
        assert_eq!(parse(&format(&l)), Some(l.clone()));
        let with = Located {
            channels: Some(channels::ChannelLookup {
                map: 0x3690,
                lookup: 0xd87f950,
                name: 0x60,
                kind: 0xbc,
                index: None,
            }),
            ..l.clone()
        };
        assert_eq!(parse(&format(&with)), Some(with.clone()));
        let indexed = Located {
            channels: Some(channels::ChannelLookup {
                map: 0x3af0,
                lookup: 0xca97870,
                name: 0x60,
                kind: 0xbc,
                index: Some(channels::Entries {
                    ptr: 0x28,
                    len: 0x30,
                    stride: 0xc0,
                }),
            }),
            ..l.clone()
        };
        assert_eq!(parse(&format(&indexed)), Some(indexed.clone()));
        let kept = Located {
            keep: Some(channels::Keep {
                ok: 0xFFFF_FFFF_FFFF_FFFE,
            }),
            local_delete: Some(0x6ce06bb),
            local_relations: vec![0xd5b21b0, 0xd64772d],
            ..with
        };
        assert_eq!(parse(&format(&kept)), Some(kept));
        assert_eq!(parse("v4\nNOT_AN_EVENT 1 2"), None);
        assert_eq!(
            parse("v2\nMESSAGE_CREATE 1 2"),
            None,
            "older cache versions are redone"
        );
        assert_eq!(
            parse("MESSAGE_CREATE 1 2"),
            None,
            "old cache files are redone"
        );
        let hooks = hooks_for(&l.events).unwrap();
        assert_eq!(hooks.len(), 3, "DELETE and BULK share a handler");
        let mut bad = l.clone();
        bad.events[3].handler = 0xc740220; // UPDATE on CREATE's handler
        assert!(hooks_for(&bad.events).is_err());
    }

    static SKIPPED_RAN: AtomicUsize = AtomicUsize::new(0);

    /// stand-in for a handler with a result slot (its 1st arg)
    #[inline(never)]
    extern "win64" fn with_result(
        out: *mut u64,
        _state: u64,
        _p: *const Payload,
        _x: u64,
    ) -> *mut u64 {
        SKIPPED_RAN.fetch_add(1, Ordering::SeqCst);
        unsafe { *out = 7 };
        out
    }

    /// when observe deals with it the handler doesn't run, the slot gets "Ok"
    #[test]
    fn a_skipped_handler_returns_ok() {
        let slot = 10;
        OK_RESULT.store(0xFFFF_FFFF_FFFF_FFFE, Ordering::SeqCst);
        let d = unsafe { RawDetour::new(with_result as *const (), hook_address(slot)) }.unwrap();
        ORIGINAL[slot].store(d.trampoline() as *const () as usize, Ordering::SeqCst);
        unsafe { d.enable() }.unwrap();
        let f: extern "win64" fn(*mut u64, u64, *const Payload, u64) -> *mut u64 =
            std::hint::black_box(with_result);
        let p = Payload {
            name: std::ptr::null(),
            name_len: 0,
            json: std::ptr::null(),
            json_len: 0,
        };
        let mut out = 0u64;
        TEST_SKIP.store(slot, Ordering::SeqCst);
        let got = f(&mut out, 0, &p, 0);
        TEST_SKIP.store(usize::MAX, Ordering::SeqCst);
        assert_eq!((out, got), (0xFFFF_FFFF_FFFF_FFFE, &mut out as *mut u64));
        assert_eq!(SKIPPED_RAN.load(Ordering::SeqCst), 0, "skipped");
        // not skipped: handler runs as usual
        let got = f(&mut out, 0, &p, 0);
        assert_eq!((out, got), (7, &mut out as *mut u64));
        assert_eq!(SKIPPED_RAN.load(Ordering::SeqCst), 1);
        unsafe { d.disable() }.unwrap();
    }

    /// the delete request has the id among pointers and small numbers, only snowflakes
    /// get noted and only for a while
    #[test]
    fn your_deletes_are_noted_from_the_request() {
        let mut request = [0u64; 32];
        request[0] = 0x0000_01f3_2a00_1000; // a pointer
        request[1] = 3; // a small number
        request[2] = 1_456_789_012_345_678_901; // a message id
        request[5] = 1_200_000_000_000_000_007; // a channel id
        unsafe { note_local_delete(request.as_ptr() as *const u8) };
        let yours = recent_local_deletes();
        assert!(yours.contains(&1_456_789_012_345_678_901));
        assert!(yours.contains(&1_200_000_000_000_000_007));
        assert!(!yours.contains(&0x0000_01f3_2a00_1000) && !yours.contains(&3));
        unsafe { note_local_delete(std::ptr::null()) }; // unreadable: ignored
    }

    /// deleting a red message takes it out of the chat, other deletes queue nothing
    #[test]
    fn deleting_a_red_message_takes_it_out_of_the_chat() {
        lock(&IN_CHAT_NOW).insert(1_456_000_000_000_000_042, (10, None));
        let mut request = [0u64; 32];
        request[3] = 1_456_000_000_000_000_042;
        request[4] = 1_456_000_000_000_000_043; // not shown
        unsafe { note_local_delete(request.as_ptr() as *const u8) };
        let queued = std::mem::take(&mut *lock(&TAKE_OUT));
        assert!(queued.contains(&(1_456_000_000_000_000_042, 10, None)));
        assert!(!queued.iter().any(|q| q.0 == 1_456_000_000_000_000_043));
    }

    #[test]
    fn removing_queues_shown_messages() {
        lock(&IN_CHAT_NOW).insert(77, (10, Some(1)));
        take_out([77, 78]);
        assert!(TAKE_OUT_ANY.load(Ordering::SeqCst));
        let queued = std::mem::take(&mut *lock(&TAKE_OUT));
        assert!(queued.contains(&(77, 10, Some(1))));
        assert!(!queued.iter().any(|q| q.0 == 78), "78 wasn't shown");
        assert!(!lock(&IN_CHAT_NOW).contains_key(&77));
    }

    #[test]
    fn readable_memory() {
        let v = [1u8; 64];
        assert!(unsafe { readable(v.as_ptr(), v.len()) });
        assert!(!unsafe { readable(std::ptr::null(), 8) });
        assert!(!unsafe { readable(8 as *const u8, 8) });
    }

    #[test]
    fn payloads_are_checked() {
        let json = br#" {"id":"1"}"#;
        let p = Payload {
            name: std::ptr::null(),
            name_len: 0,
            json: json.as_ptr(),
            json_len: json.len(),
        };
        let got = unsafe { payload_json(&p as *const Payload as *const u8) }.unwrap();
        assert_eq!(got, json);
        let etf = [0x83u8, 0x74, 0, 0];
        let p = Payload {
            name: std::ptr::null(),
            name_len: 0,
            json: etf.as_ptr(),
            json_len: etf.len(),
        };
        assert!(unsafe { payload_json(&p as *const Payload as *const u8) }.is_err());
        let p = Payload {
            name: std::ptr::null(),
            name_len: 0,
            json: 16 as *const u8,
            json_len: 100,
        };
        assert!(unsafe { payload_json(&p as *const Payload as *const u8) }.is_err());
    }

    static SEEN: AtomicUsize = AtomicUsize::new(0);

    /// stand-in handler: 4 register + 2 stack args
    #[inline(never)]
    extern "win64" fn handler(
        a: u64,
        b: u64,
        payload: *const Payload,
        d: u64,
        e: u64,
        f: u64,
    ) -> u64 {
        SEEN.fetch_add(1, Ordering::SeqCst);
        a + b + unsafe { (*payload).json_len } as u64 + d + e + f
    }

    /// every arg passes through and the payload reaches the worker queue as the slot's kind
    #[test]
    fn the_hook_observes_and_passes_everything_through() {
        let (tx, rx) = sync_channel::<Event>(8);
        let _ = SENDER.set(tx);
        let slot = 11;
        SLOT_KIND[slot].store(kind_code(Kind::Delete), Ordering::SeqCst);
        let d = unsafe { RawDetour::new(handler as *const (), hook_address(slot)) }.unwrap();
        ORIGINAL[slot].store(d.trampoline() as *const () as usize, Ordering::SeqCst);
        unsafe { d.enable() }.unwrap();
        let f: extern "win64" fn(u64, u64, *const Payload, u64, u64, u64) -> u64 =
            std::hint::black_box(handler);
        let json = br#"{"id":"5"}"#;
        let p = Payload {
            name: std::ptr::null(),
            name_len: 0,
            json: json.as_ptr(),
            json_len: json.len(),
        };
        ON.store(true, Ordering::SeqCst);
        assert_eq!(f(1, 2, &p, 4, 5, 6), 1 + 2 + 10 + 4 + 5 + 6);
        ON.store(false, Ordering::SeqCst);
        assert_eq!(
            f(1, 2, &p, 4, 5, 6),
            28,
            "off: nothing copied, still called"
        );
        unsafe { d.disable() }.unwrap();
        assert_eq!(SEEN.load(Ordering::SeqCst), 2);
        // only the test's own sender exists if this is the first set
        if let Ok((kind, got, channel)) = rx.try_recv() {
            assert_eq!(channel, None, "only MESSAGE_CREATE reads channel names");
            assert!(!names_only(kind));
            assert_eq!(kind, Kind::Delete);
            assert_eq!(got, json);
            assert!(rx.try_recv().is_err(), "nothing copied while off");
        }
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_event_table() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let base = pe.image_base;
        let t0 = Instant::now();
        let l = locate(&pe, base).unwrap();
        for f in &l.events {
            println!(
                "{:20} handler {:#x} record {:#x}",
                f.name, f.handler, f.record
            );
        }
        println!("({} ms)", t0.elapsed().as_millis());
        assert!(verify(&pe, base, &l));
        // 9 message + name handlers, 3 frequent events (presence, typing, read acks)
        // and the friend events
        let hooks = hooks_for(&l.events).unwrap();
        assert!(
            hooks.iter().any(|h| h.1 == Kind::Relationship),
            "friend events"
        );
        assert!(hooks.len() >= 13, "{} hooks", hooks.len());
        for k in [Kind::Voice, Kind::VoiceServer] {
            assert!(hooks.iter().any(|h| h.1 == k), "{k:?}");
        }
        assert!(
            hooks.len() + l.local_relations.len() < SLOTS,
            "room for all"
        );
        assert!(!l.local_relations.is_empty(), "my own friend changes");
        println!("relationship requests {:x?}", l.local_relations);
        assert!(l.channels.is_some(), "channel names");
        assert!(l.keep.is_some(), "deleted messages in the chat");
        assert!(l.local_delete.is_some(), "your own deletes");
    }
}
