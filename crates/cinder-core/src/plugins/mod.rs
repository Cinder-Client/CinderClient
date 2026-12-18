//! Cinder's plugins: folders in `%LocalAppData%\Cinder\plugins`, each with a
//! `plugin.json` and a WebAssembly component (see `catalog` and the WIT in
//! `cinder-plugin-api/wit`).
//!
//! One thread ("cinder-plugins") runs them all. Every few seconds, and when
//! the settings change, it compares what's switched on with what's running:
//! it starts plugins that were switched on, stops ones switched off, and
//! restarts ones whose files changed. It also fires their timers and hands
//! them events. A plugin that fails (traps, takes too long, refuses to start)
//! is stopped and its error is shown on the Plugins page until it's switched
//! off and on again or its files change.

mod runtime;
mod storage;

use crate::catalog::{self, PluginEntry};
use crate::settings::Settings;
use runtime::{Loaded, Runtime};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// How often the plugins folder and settings are checked.
const SYNC_EVERY: Duration = Duration::from_secs(3);
/// The plugin thread's stack: WebAssembly runs on it.
const STACK: usize = 16 << 20;

/// What a plugin is doing, for the Plugins page.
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

/// Look at the settings and plugins folder now (e.g. after a toggle).
pub fn sync() {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::Sync);
    }
}

/// Stop plugin `id` and start it again (also retries one that failed).
pub fn restart(id: &str) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::Restart(id.to_string()));
    }
}

/// Tell the plugins that want it that `name` happened (`data` is JSON).
pub fn emit(name: &str, data: &str) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Msg::Event(name.to_string(), data.to_string()));
    }
}

/// Start the plugin thread. Once per session.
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

/// A running plugin and what it was started from.
struct Running {
    plugin: Loaded,
    stamp: Stamp,
    events: Vec<String>,
}

/// What a plugin was loaded from: if any of it changes, it's restarted.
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
    // What plugins can change in Discord, found before any of them asks.
    crate::typing::warm_up();
    crate::hidden_channels::warm_up();
    crate::message_log::warm_up();
    crate::uploads::warm_up();
    crate::read_all::warm_up();
    crate::anchors::warm_up();
    log::info!("plugins: ready (plugin API {})", catalog::PLUGIN_API);
    let mut running: BTreeMap<String, Running> = BTreeMap::new();
    // Plugins that failed, and what they failed with: not retried until
    // switched off and on, or their files change.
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

/// Start, stop and restart plugins to match the settings and the folder.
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
        // Granted = asked for in plugin.json and allowed by the user.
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

    // Stop what's switched off, gone, or changed.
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
    // Forget failures of plugins that were switched off or changed.
    failed.retain(|id, st| wanted.get(id).is_some_and(|(_, now)| now == st));
    let known: BTreeSet<&String> = wanted.keys().collect();
    if let Ok(mut m) = STATUS.lock() {
        m.retain(|id, s| {
            known.contains(id)
                || (matches!(s, Status::Failed(_)) && settings.enabled_plugins.contains(id))
        });
    }

    // Start what's switched on and not running.
    for (id, (entry, st)) in wanted {
        if running.contains_key(&id) || failed.contains_key(&id) {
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
            .and_then(|mut p| p.start().map(|()| p));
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

/// Whatever a stopped plugin switched on in Discord ends with it.
fn undo_changes(id: &str) {
    crate::typing::release(id);
    crate::hidden_channels::release(id);
    crate::message_log::release(id);
    crate::uploads::release(id);
    crate::read_all::release(id);
}

/// Stop a plugin that failed while running.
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
