//! plugins: folders in %LocalAppData%\Cinder\plugins with plugin.json + a wasm component
//!
//! one thread runs all of them. every few secs (and on settings changes) it starts
//! what got switched on, stops what got switched off, restarts what changed, fires
//! timers and hands out events. a changed plugin setting is an event, not a restart. a plugin that traps / hangs / won't start stays
//! failed until it's toggled or its files change

mod runtime;
mod storage;

use crate::catalog::{self, PluginEntry};
use crate::plugin_settings;
use crate::settings::Settings;
use runtime::{Loaded, Runtime};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const SYNC_EVERY: Duration = Duration::from_secs(3);
/// wasm runs on this stack
const STACK: usize = 16 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Off,
    Starting,
    Running,
    Failed(String),
}

static STATUS: Mutex<BTreeMap<String, Status>> = Mutex::new(BTreeMap::new());
static TX: OnceLock<Sender<Msg>> = OnceLock::new();

enum Msg {
    Sync,
    Event(String, String),
    /// for one plugin only, listed in its events or not
    To(String, String, String),
    /// the same, dropped if the plugin was restarted since it asked
    Answer(String, u64, &'static str, String),
    Voice(crate::voice::News),
    Data(crate::discord_data::world::News),
    Restart(String),
}

pub fn status(id: &str) -> Status {
    STATUS
        .lock()
        .ok()
        .and_then(|s| s.get(id).cloned())
        .unwrap_or(Status::Off)
}

fn set_status(id: &str, s: Status) {
    if let Ok(mut m) = STATUS.lock() {
        if s == Status::Off {
            m.remove(id);
        } else {
            m.insert(id.to_string(), s);
        }
    }
}

pub fn sync() {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::Sync);
    }
}

/// also retries one that failed
pub fn restart(id: &str) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::Restart(id.to_string()));
    }
}

pub fn emit(name: &str, data: &str) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::Event(name.to_string(), data.to_string()));
    }
}

pub(crate) fn emit_to(id: &str, name: &str, data: &str) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::To(id.to_string(), name.to_string(), data.to_string()));
    }
}

/// `run` = which start of the plugin asked
fn emit_answer(id: &str, run: u64, name: &'static str, data: String) {
    #[cfg(test)]
    tests::answered(id, &data);
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::Answer(id.to_string(), run, name, data));
    }
}

pub(crate) fn emit_voice(news: crate::voice::News) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::Voice(news));
    }
}

pub(crate) fn emit_data(news: crate::discord_data::world::News) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::Data(news));
    }
}

const VOICE_JOINED: &str = "cinder.voice-joined";
const VOICE_CHANGED: &str = "cinder.voice-changed";
const VOICE_LEFT: &str = "cinder.voice-left";
const VOICE: [&str; 3] = [VOICE_JOINED, VOICE_CHANGED, VOICE_LEFT];

fn listens(events: &[String], name: &str) -> bool {
    events.iter().any(|e| e == "*" || e == name)
}

fn wants_voice(events: &[String]) -> bool {
    VOICE.iter().any(|v| listens(events, v))
}

/// the ones switched on and in working order, for what has to be ready before they start
fn switched_on() -> Vec<PluginEntry> {
    let on = Settings::load().enabled_plugins;
    if on.is_empty() {
        return Vec::new();
    }
    crate::paths::plugins_dir()
        .map(|d| catalog::scan_plugins(&d))
        .unwrap_or_default()
        .into_iter()
        .filter(|e| on.contains(&e.id) && e.problems.is_empty())
        .collect()
}

pub(crate) fn any_wants_voice() -> bool {
    switched_on().iter().any(|e| wants_voice(&e.events))
}

/// what a plugin imports is in its wasm as plain text
fn imports(e: &PluginEntry, any_of: &[&str]) -> bool {
    std::fs::read(&e.main).is_ok_and(|b| {
        any_of
            .iter()
            .any(|i| memchr::memmem::find(&b, format!("cinder:plugin/{i}@").as_bytes()).is_some())
    })
}

pub(crate) fn any_uses_top_bar() -> bool {
    switched_on()
        .iter()
        .any(|e| imports(e, &["top-bar", "buttons"]))
}

/// listed by name, "*" alone doesn't count
fn wants_data(events: &[String]) -> bool {
    events
        .iter()
        .any(|e| crate::discord_data::EVENTS.contains(&e.as_str()))
}

pub(crate) fn any_uses_data() -> bool {
    switched_on()
        .iter()
        .any(|e| wants_data(&e.events) || imports(e, &["data"]))
}

pub fn start() {
    let (tx, rx) = std::sync::mpsc::channel();
    if TX.set(tx).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("cinder-plugins".into())
        .stack_size(STACK)
        .spawn(move || {
            if crate::breaker::guard("plugins.thread", || run(rx)).is_err() {
                log::error!(
                    "plugins: the plugin thread failed; plugins are off until Discord restarts"
                );
            }
        });
    if let Err(e) = spawned {
        log::error!("plugins: couldn't start the plugin thread: {e}");
    }
}

struct Running {
    plugin: Loaded,
    stamp: Stamp,
    events: Vec<String>,
    /// start of the call it was told about
    voice: Option<u64>,
}

/// if any of this changes the plugin restarts
#[derive(Clone, PartialEq, Eq, Debug)]
struct Stamp {
    files: Vec<(u64, Option<SystemTime>)>,
    granted: BTreeSet<String>,
}

fn stamp(entry: &PluginEntry, granted: &BTreeSet<String>) -> Stamp {
    let folder = entry.main.parent().map(|p| p.join("plugin.json"));
    let files = [Some(entry.main.clone()), folder]
        .into_iter()
        .flatten()
        .map(|p| {
            std::fs::metadata(p)
                .map(|m| (m.len(), m.modified().ok()))
                .unwrap_or((0, None))
        })
        .collect();
    Stamp {
        files,
        granted: granted.clone(),
    }
}

fn run(rx: Receiver<Msg>) {
    let rt = match Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            log::error!("plugins: {e}");
            return;
        }
    };
    // find what plugins can patch before any of them asks
    crate::typing::warm_up();
    crate::hidden_channels::warm_up();
    crate::message_log::warm_up();
    crate::uploads::warm_up();
    crate::read_all::warm_up();
    crate::anchors::warm_up();
    crate::gateway::warm_up();
    log::info!("plugins: ready (plugin API {})", catalog::PLUGIN_API);
    let mut running: BTreeMap<String, Running> = BTreeMap::new();
    // failed plugins aren't retried until toggled or their files change
    let mut failed: BTreeMap<String, Stamp> = BTreeMap::new();
    let mut last_sync: Option<Instant> = None;
    loop {
        let next_sync = last_sync.map_or(Instant::now(), |t| t + SYNC_EVERY);
        let next_timer = running.values().filter_map(|r| r.plugin.next_timer()).min();
        let wake = next_timer.map_or(next_sync, |t| t.min(next_sync));
        match rx.recv_timeout(wake.saturating_duration_since(Instant::now())) {
            Ok(Msg::Sync) => last_sync = None,
            Ok(Msg::Event(name, data)) => dispatch(&mut running, &name, &data),
            Ok(Msg::To(id, name, data)) => send(&mut running, &id, &name, &data),
            Ok(Msg::Answer(id, run, name, data)) => {
                if running.get(&id).is_some_and(|r| r.plugin.run() == run) {
                    send(&mut running, &id, name, &data);
                }
            }
            Ok(Msg::Voice(news)) => {
                let ids: Vec<String> = running.keys().cloned().collect();
                for id in ids {
                    tell_voice(&mut running, &id, &news);
                }
            }
            Ok(Msg::Data(news)) => {
                let ids: Vec<String> = running.keys().cloned().collect();
                for id in ids {
                    tell_data(&mut running, &id, &news);
                }
            }
            Ok(Msg::Restart(id)) => {
                if let Some(mut r) = running.remove(&id) {
                    if let Err(e) = r.plugin.stop() {
                        log::warn!("plugins: {id} didn't stop cleanly: {e}");
                    }
                    log::info!("plugins: stopped {id} to restart it");
                    undo_changes(&id);
                    set_status(&id, Status::Off);
                }
                failed.remove(&id);
                last_sync = None;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if last_sync.is_none_or(|t| t.elapsed() >= SYNC_EVERY) {
            last_sync = Some(Instant::now());
            sync_with_settings(&rt, &mut running, &mut failed);
            crate::voice::check();
        }
        fire_timers(&mut running);
    }
}

fn sync_with_settings(
    rt: &Runtime,
    running: &mut BTreeMap<String, Running>,
    failed: &mut BTreeMap<String, Stamp>,
) {
    let settings = Settings::load();
    let entries = crate::paths::plugins_dir()
        .map(|d| catalog::scan_plugins(&d))
        .unwrap_or_default();
    let mut wanted: BTreeMap<String, (PluginEntry, Stamp)> = BTreeMap::new();
    for e in entries {
        if !settings.enabled_plugins.contains(&e.id) {
            continue;
        }
        if !e.problems.is_empty() {
            set_status(&e.id, Status::Failed(e.problems.join("; ")));
            continue;
        }
        // granted = asked for in plugin.json and allowed in settings
        let allowed = settings
            .plugin_permissions
            .get(&e.id)
            .cloned()
            .unwrap_or_default();
        let granted: BTreeSet<String> = e
            .permissions
            .iter()
            .filter(|p| allowed.contains(*p))
            .cloned()
            .collect();
        let st = stamp(&e, &granted);
        wanted.insert(e.id.clone(), (e, st));
    }

    let stale: Vec<String> = running
        .iter()
        .filter(|(id, r)| wanted.get(*id).is_none_or(|(_, st)| *st != r.stamp))
        .map(|(id, _)| id.clone())
        .collect();
    for id in stale {
        if let Some(mut r) = running.remove(&id) {
            if let Err(e) = r.plugin.stop() {
                log::warn!("plugins: {id} didn't stop cleanly: {e}");
            }
            log::info!("plugins: stopped {id}");
            undo_changes(&id);
            set_status(&id, Status::Off);
        }
    }
    failed.retain(|id, st| wanted.get(id).is_some_and(|(_, now)| now == st));
    let known: BTreeSet<&String> = wanted.keys().collect();
    if let Ok(mut m) = STATUS.lock() {
        m.retain(|id, s| {
            known.contains(id)
                || (matches!(s, Status::Failed(_)) && settings.enabled_plugins.contains(id))
        });
    }

    for (id, (entry, st)) in wanted {
        let values = plugin_settings::values(&entry.settings, settings.plugin_settings.get(&id));
        if running.contains_key(&id) {
            settings_changed(running, &id, values);
            continue;
        }
        if failed.contains_key(&id) {
            continue;
        }
        set_status(&id, Status::Starting);
        let t0 = Instant::now();
        let storage = storage::Storage::open(
            crate::paths::plugin_data_dir().map(|d| d.join(format!("{id}.json"))),
        );
        let started = rt
            .load(
                &entry,
                st.granted.clone(),
                storage,
                runtime::log_to_cinder(),
            )
            .and_then(|mut p| {
                p.set_settings(values);
                if wants_voice(&entry.events) {
                    let named = entry.events.iter().any(|e| VOICE.contains(&e.as_str()));
                    match crate::voice::listen() {
                        // for "*" it's just one of many
                        Err(e) if !named => log::warn!("plugins: {id} gets no voice events: {e}"),
                        r => r?,
                    }
                }
                if wants_data(&entry.events) {
                    let messages = crate::discord_data::world::MESSAGES;
                    if listens(&entry.events, crate::discord_data::world::MESSAGE)
                        && st.granted.contains(messages)
                    {
                        crate::discord_data::want_messages();
                    }
                    crate::discord_data::open()?;
                }
                if st.granted.contains(crate::catalog::STATUS) {
                    crate::status::prepare();
                }
                p.start().map(|()| p)
            });
        match started {
            Ok(plugin) => {
                log::info!(
                    "plugins: started {} ({id}) in {} ms",
                    entry.name,
                    t0.elapsed().as_millis()
                );
                set_status(&id, Status::Running);
                running.insert(
                    id.clone(),
                    Running {
                        plugin,
                        stamp: st,
                        events: entry.events,
                        voice: None,
                    },
                );
                if let Some(news) = crate::voice::current() {
                    tell_voice(running, &id, &news);
                }
                for news in crate::discord_data::news_so_far() {
                    tell_data(running, &id, &news);
                }
            }
            Err(e) => {
                log::warn!("plugins: {id} failed to start: {e}");
                undo_changes(&id);
                set_status(&id, Status::Failed(e));
                failed.insert(id, st);
            }
        }
    }
}

/// whatever a stopped plugin turned on in discord goes off with it
fn undo_changes(id: &str) {
    crate::typing::release(id);
    crate::hidden_channels::release(id);
    crate::message_log::release(id);
    crate::uploads::release(id);
    crate::read_all::release(id);
    crate::relations::release(id);
    crate::sounds::release(id);
    crate::spotify::release(id);
    crate::voice::release(id);
    crate::top_bar::release(id);
    crate::icon_buttons::release(id);
    crate::links::release(id);
    crate::plugin_page::release(id);
}

/// hands a running plugin its new values, one event per changed setting
fn settings_changed(
    running: &mut BTreeMap<String, Running>,
    id: &str,
    values: BTreeMap<String, serde_json::Value>,
) {
    let Some(r) = running.get_mut(id) else {
        return;
    };
    let changed = r.plugin.set_settings(values);
    for key in changed {
        let Some(r) = running.get_mut(id) else {
            return;
        };
        let Some(v) = r.plugin.setting(&key) else {
            continue;
        };
        let data = plugin_settings::changed_event(&key, &v);
        if let Err(e) = r.plugin.event(plugin_settings::CHANGED_EVENT, &data) {
            fail(running, id, "settings change", e);
            return;
        }
    }
}

fn fail(running: &mut BTreeMap<String, Running>, id: &str, what: &str, e: String) {
    log::warn!("plugins: {id} failed in {what}: {e}; stopped");
    running.remove(id);
    undo_changes(id);
    set_status(id, Status::Failed(format!("{what}: {e}")));
}

fn dispatch(running: &mut BTreeMap<String, Running>, name: &str, data: &str) {
    let ids: Vec<String> = running
        .iter()
        .filter(|(_, r)| listens(&r.events, name))
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        send(running, &id, name, data);
    }
}

fn send(running: &mut BTreeMap<String, Running>, id: &str, name: &str, data: &str) {
    let Some(r) = running.get_mut(id) else {
        return;
    };
    if let Err(e) = r.plugin.event(name, data) {
        fail(running, id, &format!("event {name}"), e);
    }
}

/// always a join, then its leave. one that started in the middle of a call may get told
/// twice, the second one is dropped
fn tell_voice(running: &mut BTreeMap<String, Running>, id: &str, news: &crate::voice::News) {
    let Some(r) = running.get_mut(id) else {
        return;
    };
    let Some((name, data)) = voice_event(&mut r.voice, news) else {
        return;
    };
    if listens(&r.events, name) {
        send(running, id, name, &data);
    }
}

fn tell_data(
    running: &mut BTreeMap<String, Running>,
    id: &str,
    news: &crate::discord_data::world::News,
) {
    let Some(r) = running.get(id).filter(|r| listens(&r.events, news.event)) else {
        return;
    };
    if let Some(data) = data_for(&r.stamp.granted, news) {
        send(running, id, news.event, &data);
    }
}

/// what a plugin with these permissions gets of it, if anything
fn data_for(
    granted: &BTreeSet<String>,
    news: &crate::discord_data::world::News,
) -> Option<String> {
    if news.permission.is_some_and(|p| !granted.contains(p)) {
        return None;
    }
    let mut data = news.data.clone();
    if !granted.contains(crate::discord_data::world::FRIENDS) {
        if let Some(o) = data.as_object_mut() {
            o.remove("friend");
        }
    }
    Some(data.to_string())
}

fn voice_event(
    told: &mut Option<u64>,
    news: &crate::voice::News,
) -> Option<(&'static str, String)> {
    use crate::voice::News;
    match *news {
        News::Joined {
            since_ms,
            muted,
            deafened,
        } if *told != Some(since_ms) => {
            *told = Some(since_ms);
            let data = serde_json::json!({
                "since": since_ms, "muted": muted, "deafened": deafened
            });
            Some((VOICE_JOINED, data.to_string()))
        }
        News::Changed {
            since_ms,
            muted,
            deafened,
        } if *told == Some(since_ms) => {
            let data = serde_json::json!({ "muted": muted, "deafened": deafened });
            Some((VOICE_CHANGED, data.to_string()))
        }
        News::Left { since_ms, seconds } if *told == Some(since_ms) => {
            *told = None;
            Some((VOICE_LEFT, format!("{{\"seconds\":{seconds}}}")))
        }
        _ => None,
    }
}

fn fire_timers(running: &mut BTreeMap<String, Running>) {
    let now = Instant::now();
    let ids: Vec<String> = running.keys().cloned().collect();
    for id in ids {
        let due = running
            .get_mut(&id)
            .map(|r| r.plugin.take_due(now))
            .unwrap_or_default();
        for t in due {
            let Some(r) = running.get_mut(&id) else { break };
            if let Err(e) = r.plugin.timer(t) {
                fail(running, &id, &format!("timer {t}"), e);
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests;
