//! what plugins can ask about discord: servers, people, voice channels, friends, and the
//! open channel
//!
//! gateway.rs hands over events, a thread of its own puts them into the world. what the
//! events don't have (names and channels of servers discord had saved already) is read
//! from discord's memory a bit at a time, on discord's thread at its next events
//!
//! only gathered while a plugin uses it. memory only: nothing from here goes to disk or
//! into the log, that one just gets numbers and the names of fields

pub(crate) mod world;

use crate::gateway::{self, ChannelFields, StoredChannel};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use world::World;

pub(crate) const WATCHED: &[&str] = &[
    "READY",
    "READY_SUPPLEMENTAL",
    "RESUMED",
    "INITIAL_GUILD",
    "GUILD_CREATE",
    "GUILD_UPDATE",
    "GUILD_DELETE",
    "GUILD_ROLE_CREATE",
    "GUILD_ROLE_UPDATE",
    "GUILD_ROLE_DELETE",
    "GUILD_MEMBER_ADD",
    "GUILD_MEMBER_UPDATE",
    "GUILD_MEMBER_REMOVE",
    "GUILD_MEMBERS_CHUNK",
    "GUILD_MEMBER_LIST_UPDATE",
    "PASSIVE_UPDATE_V1",
    "PASSIVE_UPDATE_V2",
    "CHANNEL_CREATE",
    "CHANNEL_UPDATE",
    "CHANNEL_DELETE",
    "PRESENCE_UPDATE",
    "PRESENCES_REPLACE",
    "RELATIONSHIP_ADD",
    "RELATIONSHIP_UPDATE",
    "RELATIONSHIP_REMOVE",
    "USER_UPDATE",
    "SESSIONS_REPLACE",
    "VOICE_STATE_UPDATE",
    "VOICE_STATE_UPDATE_BATCH",
];

const QUEUE: usize = 8192;
/// channels read per event, so discord doesn't notice
const CHANNELS_AT_ONCE: usize = 1500;
/// reading discord's memory again: at most this often
const FILL_AGAIN: Duration = Duration::from_secs(10);
/// an open channel nothing has a name for gets told without one after this
const NAME_WAIT: Duration = Duration::from_secs(3);

enum Msg {
    Event(&'static str, Arc<[u8]>),
    Unreadable(&'static str),
    Opened(u64),
    /// from discord's memory, true = the last part
    Channels(Vec<StoredChannel>, bool),
    Names(Vec<(u64, String)>),
    Fill,
}

static TX: OnceLock<SyncSender<Msg>> = OnceLock::new();
static WANTED: AtomicBool = AtomicBool::new(false);
/// messages only go by while a plugin allowed to read them listens
static MESSAGES_WANTED: AtomicBool = AtomicBool::new(false);
const MESSAGE_CREATE: &str = "MESSAGE_CREATE";
static WORLD: Mutex<Option<World>> = Mutex::new(None);
static FIELDS: OnceLock<ChannelFields> = OnceLock::new();
static DROPPED: AtomicU64 = AtomicU64::new(0);
const IDLE: usize = usize::MAX;
/// the next channel to read, IDLE = nothing to do
static FILL_FROM: AtomicUsize = AtomicUsize::new(IDLE);
/// servers to ask discord the names of
static NAMELESS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static NAMELESS_ANY: AtomicBool = AtomicBool::new(false);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn with<R>(f: impl FnOnce(&mut World) -> R) -> R {
    f(lock(&WORLD).get_or_insert_with(World::default))
}

fn send(m: Msg) {
    if let Some(tx) = TX.get() {
        if tx.try_send(m).is_err() {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

// discord's thread

/// the name if it's one to pass on. READY always is, others use it too
pub(crate) fn watched(name: &str) -> Option<&'static str> {
    if name == MESSAGE_CREATE {
        let on = WANTED.load(Ordering::Relaxed) && MESSAGES_WANTED.load(Ordering::Relaxed);
        return on.then_some(MESSAGE_CREATE);
    }
    let known = WATCHED.iter().copied().find(|w| *w == name)?;
    (known == "READY" || WANTED.load(Ordering::Relaxed)).then_some(known)
}

pub(crate) fn on_event(name: &'static str, json: Arc<[u8]>) {
    if WANTED.load(Ordering::Relaxed) {
        send(Msg::Event(name, json));
    }
}

pub(crate) fn unreadable(name: &'static str) {
    send(Msg::Unreadable(name));
}

/// 0 = none
pub(crate) fn opened(channel: u64) {
    if WANTED.load(Ordering::Relaxed) {
        send(Msg::Opened(channel));
    }
}

/// reads a bit more of discord's memory if something's missing
///
/// # Safety
/// `state` = dispatch's, inside its call
pub(crate) unsafe fn on_discords_thread(state: *const u8) {
    if NAMELESS_ANY.swap(false, Ordering::SeqCst) {
        let ids = std::mem::take(&mut *lock(&NAMELESS));
        let names: Vec<(u64, String)> = ids
            .into_iter()
            .filter_map(|i| gateway::guild_name(state, i).map(|n| (i, n)))
            .collect();
        send(Msg::Names(names));
    }
    let from = FILL_FROM.load(Ordering::SeqCst);
    if from == IDLE {
        return;
    }
    let Some(f) = FIELDS.get() else { return };
    let (channels, next) = gateway::stored_channels(f, state, from, CHANNELS_AT_ONCE);
    FILL_FROM.store(next.unwrap_or(IDLE), Ordering::SeqCst);
    send(Msg::Channels(channels, next.is_none()));
}

// the thread

pub(crate) fn start() -> Result<(), String> {
    if TX.get().is_some() {
        return Ok(());
    }
    let (tx, rx) = sync_channel(QUEUE);
    std::thread::Builder::new()
        .name("cinder-discord-data".into())
        .spawn(move || {
            if crate::breaker::guard("discord_data.thread", || run(rx)).is_err() {
                log::error!("discord data: stopped; plugins get nothing new until a restart");
            }
        })
        .map_err(|e| format!("can't start the thread for it: {e}"))?;
    let _ = TX.set(tx);
    Ok(())
}

/// from now on events get kept
/// a plugin allowed to read messages listens for them
pub(crate) fn want_messages() {
    MESSAGES_WANTED.store(true, Ordering::SeqCst);
}

/// discord is the window in front, so it shows what's open itself
fn discord_in_front() -> bool {
    #[cfg(test)]
    return false;
    #[cfg(not(test))]
    {
        let d = crate::overlay::main_hwnd();
        !d.is_null() && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } == d
    }
}

pub(crate) fn want() {
    if !WANTED.swap(true, Ordering::SeqCst) {
        send(Msg::Fill);
        send(Msg::Opened(gateway::open_channel()));
    }
}

fn find_fields() {
    if FIELDS.get().is_some() {
        return;
    }
    let found = crate::message_log::channel_entries()
        .and_then(|(map, entries, module)| {
            let pe = module.parse().map_err(|e| format!("{e}"))?;
            gateway::channel_fields(&pe, map, entries)
        });
    match found {
        Ok(f) => {
            let _ = FIELDS.set(f);
        }
        Err(e) => log::warn!("discord data: names only come from events: {e}"),
    }
}

#[derive(Default)]
struct Worker {
    seen: BTreeSet<&'static str>,
    filled: Option<Instant>,
    /// told once the open channel's name is known, or after a while
    place_by: Option<Instant>,
    told: Option<world::News>,
}

impl Worker {
    fn fill(&mut self) {
        find_fields();
        if FIELDS.get().is_some()
            && FILL_FROM.load(Ordering::SeqCst) == IDLE
            && self.filled.is_none_or(|t| t.elapsed() >= FILL_AGAIN)
        {
            self.filled = Some(Instant::now());
            FILL_FROM.store(0, Ordering::SeqCst);
        }
    }

    fn ask_names(&self) {
        let missing = with(|w| w.nameless());
        if !missing.is_empty() && gateway::sees_the_open_channel() {
            *lock(&NAMELESS) = missing;
            NAMELESS_ANY.store(true, Ordering::SeqCst);
        }
    }

    /// the open channel, once its name is there or it took too long
    fn tell_place(&mut self) {
        let Some(by) = self.place_by else { return };
        let (lost, news) = with(|w| (w.lost(), w.place_news()));
        if lost && Instant::now() < by {
            return;
        }
        self.place_by = None;
        if self.told.as_ref() != Some(&news) {
            self.told = Some(news.clone());
            crate::plugins::emit_data(news);
        }
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Event(name, json) => {
                if self.seen.insert(name) {
                    log::info!("discord data: first {name}: {}", shape(&json));
                }
                let news = with(|w| w.event(name, &json));
                for mut n in news {
                    if n.event == world::MESSAGE && !discord_in_front() {
                        n.data["seen"] = false.into();
                    }
                    crate::plugins::emit_data(n);
                }
                if ["READY", "RESUMED", "INITIAL_GUILD"].contains(&name) {
                    let (gaps, c) = with(|w| (w.gaps(), w.counts()));
                    log::info!("discord data: after {name}: {c:?}");
                    if gaps {
                        self.filled = None;
                        self.fill();
                    }
                    self.ask_names();
                }
            }
            Msg::Unreadable(name) => {
                if self.seen.insert(name) {
                    log::warn!("discord data: {name} came without data Cinder can read");
                }
            }
            Msg::Opened(c) => {
                let lost = with(|w| {
                    w.open((c != 0).then_some(c));
                    w.lost()
                });
                self.place_by = Some(Instant::now() + NAME_WAIT);
                if lost {
                    self.fill();
                }
            }
            Msg::Channels(channels, last) => {
                with(|w| w.stored(channels));
                if last {
                    log::info!(
                        "discord data: with Discord's own list: {:?}",
                        with(|w| w.counts())
                    );
                    self.ask_names();
                }
            }
            Msg::Names(names) => with(|w| w.named(names)),
            Msg::Fill => self.fill(),
        }
        self.tell_place();
    }
}

fn run(rx: Receiver<Msg>) {
    let mut w = Worker::default();
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(m) => w.handle(m),
            Err(RecvTimeoutError::Timeout) => w.tell_place(),
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let dropped = DROPPED.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            log::warn!("discord data: {dropped} event(s) missed, too many at once");
        }
    }
}

/// the fields an event has, never what's in them. ids used as names are left out
fn shape(json: &[u8]) -> String {
    let v: Value = serde_json::from_slice(json).unwrap_or_default();
    let (what, v) = match &v {
        Value::Array(a) => ("a list of ", a.first().cloned().unwrap_or_default()),
        _ => ("", v),
    };
    let Some(o) = v.as_object() else {
        return format!("{what}{} bytes, no fields", json.len());
    };
    let plain = |k: &str| {
        (1..=40).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    };
    let mut out = Vec::new();
    for (k, v) in o.iter().filter(|(k, _)| plain(k)) {
        let inner = match v {
            Value::Array(a) => a.first().and_then(Value::as_object),
            Value::Object(o) => Some(o),
            _ => None,
        };
        let inner: Vec<&str> = inner
            .into_iter()
            .flat_map(|o| o.keys())
            .map(String::as_str)
            .filter(|k| plain(k))
            .collect();
        out.push(if inner.is_empty() {
            k.clone()
        } else {
            format!("{k}({})", inner.join(" "))
        });
    }
    format!("{what}{}", out.join(", "))
}

// for plugins

/// finds what's needed. an error if this discord build isn't understood
pub(crate) fn open() -> Result<(), String> {
    #[cfg(test)]
    if tests::PRETEND.with(|p| p.get()) {
        return Ok(());
    }
    gateway::install()
        .map_err(|e| format!("can't read Discord's data in this version of Discord: {e}"))?;
    want();
    Ok(())
}

pub(crate) fn ready() -> bool {
    with(|w| w.started())
}

/// `f` once discord's startup data went by
pub(crate) fn read<R>(f: impl FnOnce(&World) -> R) -> Result<R, String> {
    open()?;
    with(|w| {
        if w.started() {
            Ok(f(w))
        } else {
            Err("Discord's data isn't there yet, wait for cinder.data-ready (restart Discord if it never comes)".into())
        }
    })
}

pub(crate) fn place() -> Result<Option<world::Place>, String> {
    open()?;
    #[cfg(not(test))]
    if !gateway::sees_the_open_channel() {
        return Err("can't tell which channel is open in this version of Discord".into());
    }
    Ok(with(|w| w.place()))
}

/// for a plugin that just started
pub(crate) fn news_so_far() -> Vec<world::News> {
    with(|w| w.so_far())
}

/// needed by these events
pub(crate) const EVENTS: [&str; 6] = [
    world::READY,
    world::FRIEND_STATUS,
    world::VOICE_JOINED,
    world::VOICE_LEFT,
    world::PLACE_CHANGED,
    world::MESSAGE,
];

/// at startup before discord connects, so its first events get seen
pub(crate) fn arm_at_startup() {
    let wanted = crate::plugins::any_uses_data();
    let ready = crate::message_log::armed_at_startup()
        || crate::relations::armed_at_startup()
        || crate::voice::armed_at_startup();
    if !wanted && !ready {
        return;
    }
    if let Err(e) = gateway::install() {
        log::warn!("gateway: {e}");
        return;
    }
    if wanted {
        want();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local!(pub(super) static PRETEND: Cell<bool> = const { Cell::new(false) });

    /// there's no discord in tests, this thread acts as if its data came in
    pub(crate) fn pretend(open: u64) {
        PRETEND.with(|p| p.set(true));
        with(|w| {
            w.event("READY", world::tests::ready().to_string().as_bytes());
            w.open(Some(open));
        });
    }

    /// one more event, as if discord sent it
    pub(crate) fn feed(name: &str, json: &str) {
        with(|w| {
            w.event(name, json.as_bytes());
        });
    }

    #[test]
    fn shapes_have_no_values_or_ids() {
        let v = serde_json::json!({
            "user": {"id": "123", "username": "secret"},
            "guilds": [{"id": "456", "properties": {}}],
            "123456789": 1,
            "token": "very secret",
            "list": ["secret"]
        });
        let s = shape(v.to_string().as_bytes());
        assert_eq!(s, "guilds(id properties), list, token, user(id username)");
        assert_eq!(shape(br#"[{"status":"idle"}]"#), "a list of status");
        assert_eq!(shape(b"5"), "1 bytes, no fields");
    }

    #[test]
    fn only_known_events_go_on() {
        assert_eq!(watched("READY"), Some("READY"));
        assert_eq!(watched("MESSAGE_CREATE"), None, "only while a plugin reads them");
        assert_eq!(watched("VOICE_SERVER_UPDATE"), None);
    }
}
