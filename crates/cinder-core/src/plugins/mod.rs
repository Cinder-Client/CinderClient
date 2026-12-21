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
                    id,
                    Running {
                        plugin,
                        stamp: st,
                        events: entry.events,
                    },
                );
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
        .filter(|(_, r)| r.events.iter().any(|e| e == "*" || e == name))
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        let Some(r) = running.get_mut(&id) else {
            continue;
        };
        if let Err(e) = r.plugin.event(name, data) {
            fail(running, &id, &format!("event {name}"), e);
        }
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
