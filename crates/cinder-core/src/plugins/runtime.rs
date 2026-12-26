//! runs one plugin: a wasm component in its own wasmtime store
//!
//! sandbox: only the cinder host interface + empty wasi (no files, env or network,
//! js-style runtimes just need wasi to boot). stdout/stderr go to the log
//! limits: memory cap + a time budget per call (epoch interruption) so a stuck loop
//! gets killed instead of hanging the plugin thread
//! failures come back as errors and the caller stops the plugin. nothing in a
//! plugin can reach discord's threads

use super::storage::Storage;
use crate::catalog::{PluginEntry, CLIPBOARD};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap};
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    world: "plugin",
    path: "../cinder-plugin-api/wit",
});

use crate::discord_data::{self, world, world::World};
pub use cinder::plugin::host::Level;
use cinder::plugin::discord::LinkCleaning;
use cinder::plugin::host::NoticeKind;

use cinder::plugin::data;

const TICK: Duration = Duration::from_millis(10);
/// time budgets: setup + start (runtimes boot slow), each event/timer, stop
pub const START_BUDGET: Duration = Duration::from_secs(5);
pub const CALL_BUDGET: Duration = Duration::from_millis(250);
pub const STOP_BUDGET: Duration = Duration::from_secs(1);
const MAX_MEMORY: usize = 128 << 20;
const MIN_TIMER: Duration = Duration::from_millis(50);
const MAX_TIMERS: usize = 32;
/// over this per minute gets counted, not written
const LOG_LINES_PER_MINUTE: u32 = 120;
const MAX_LOG_LINE: usize = 2000;
const NOTIFICATIONS_PER_MINUTE: usize = 5;
const NOTICES_PER_MINUTE: usize = 6;
const SPOKEN_PER_MINUTE: usize = 30;
const STATUSES_PER_MINUTE: usize = 6;
const REQUESTS_PER_MINUTE: usize = 60;
const LINKS_PER_MINUTE: usize = 3;
const MAX_COPIED: usize = 64 * 1024;
const OUTPUT_CAPACITY: usize = 64 * 1024;

pub type LogSink = Arc<dyn Fn(&str, Level, &str) + Send + Sync>;

pub fn log_to_cinder() -> LogSink {
    Arc::new(|id, level, msg| match level {
        Level::Debug => log::debug!("plugin[{id}]: {msg}"),
        Level::Info => log::info!("plugin[{id}]: {msg}"),
        Level::Warn => log::warn!("plugin[{id}]: {msg}"),
        Level::Error => log::error!("plugin[{id}]: {msg}"),
    })
}

pub struct Runtime {
    engine: Engine,
    linker: Linker<State>,
}

impl Runtime {
    pub fn new() -> Result<Runtime, String> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.epoch_interruption(true);
        let engine = Engine::new(&config)
            .map_err(|e| format!("can't start the WebAssembly engine: {e:#}"))?;
        start_ticker(&engine);
        let mut linker = Linker::<State>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| format!("can't set up WASI: {e:#}"))?;
        Plugin::add_to_linker::<State, HasSelf<State>>(&mut linker, |s| s)
            .map_err(|e| format!("can't set up the plugin interface: {e:#}"))?;
        Ok(Runtime { engine, linker })
    }

    /// compile + instantiate, start isn't called yet
    pub fn load(
        &self,
        entry: &PluginEntry,
        granted: BTreeSet<String>,
        storage: Storage,
        sink: LogSink,
    ) -> Result<Loaded, String> {
        let bytes = std::fs::read(&entry.main)
            .map_err(|e| format!("can't read {}: {e}", entry.main.display()))?;
        let mut p = self.load_bytes(&entry.id, &bytes, granted, storage, sink)?;
        p.store.data_mut().name = entry.name.clone();
        Ok(p)
    }

    pub fn load_bytes(
        &self,
        id: &str,
        bytes: &[u8],
        granted: BTreeSet<String>,
        storage: Storage,
        sink: LogSink,
    ) -> Result<Loaded, String> {
        let component = Component::new(&self.engine, bytes)
            .map_err(|e| format!("not a WebAssembly component Cinder can run: {e:#}"))?;
        let stdout = Output::default();
        let stderr = Output::default();
        let wasi = WasiCtx::builder()
            .stdout(stdout.clone())
            .stderr(stderr.clone())
            .allow_tcp(false)
            .allow_udp(false)
            .allow_ip_name_lookup(false)
            .build();
        let state = State {
            id: id.to_string(),
            name: id.to_string(),
            run: RUNS.fetch_add(1, Ordering::Relaxed),
            notified: Recent::default(),
            noticed: Recent::default(),
            spoken: Recent::default(),
            statuses: Recent::default(),
            requested: Recent::default(),
            opened: Recent::default(),
            busy: Default::default(),
            wasi,
            table: ResourceTable::new(),
            limits: StoreLimitsBuilder::new()
                .memory_size(MAX_MEMORY)
                .instances(64)
                .tables(64)
                .memories(16)
                .build(),
            storage,
            granted,
            timers: BTreeMap::new(),
            settings: BTreeMap::new(),
            sink,
            log_window: (Instant::now(), 0, 0),
            stdout,
            stderr,
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limits);
        store.set_epoch_deadline(ticks(START_BUDGET));
        let result = Plugin::instantiate(&mut store, &component, &self.linker);
        store.data_mut().flush_output();
        let bindings = result.map_err(|e| describe(&e, START_BUDGET))?;
        Ok(Loaded { store, bindings })
    }
}

fn ticks(d: Duration) -> u64 {
    (d.as_millis() / TICK.as_millis()).max(1) as u64
}

/// one thread per engine bumping its epoch every tick (tests make more than one engine)
fn start_ticker(engine: &Engine) {
    static TICKER: OnceLock<std::sync::Mutex<Vec<wasmtime::EngineWeak>>> = OnceLock::new();
    let mut first = false;
    let list = TICKER.get_or_init(|| {
        first = true;
        std::sync::Mutex::new(Vec::new())
    });
    if let Ok(mut l) = list.lock() {
        l.push(engine.weak());
    }
    if first {
        let _ = std::thread::Builder::new()
            .name("cinder-plugin-clock".into())
            .spawn(move || loop {
                std::thread::sleep(TICK);
                if let Ok(mut l) = list.lock() {
                    l.retain(|w| match w.upgrade() {
                        Some(e) => {
                            e.increment_epoch();
                            true
                        }
                        None => false,
                    });
                }
            });
    }
}

fn describe(e: &wasmtime::Error, budget: Duration) -> String {
    if e.downcast_ref::<Trap>() == Some(&Trap::Interrupt) {
        format!("it took longer than {} ms", budget.as_millis())
    } else {
        format!("{e:#}")
    }
}

pub struct Loaded {
    store: Store<State>,
    bindings: Plugin,
}

impl Loaded {
    pub fn start(&mut self) -> Result<(), String> {
        match self.call(START_BUDGET, |b, s| b.call_start(s))? {
            Ok(()) => Ok(()),
            Err(msg) => Err(format!("it didn't start: {msg}")),
        }
    }

    pub fn event(&mut self, name: &str, data: &str) -> Result<(), String> {
        self.call(CALL_BUDGET, |b, s| b.call_on_event(s, name, data))
    }

    pub fn timer(&mut self, id: u32) -> Result<(), String> {
        self.call(CALL_BUDGET, |b, s| b.call_on_timer(s, id))
    }

    pub fn stop(&mut self) -> Result<(), String> {
        self.call(STOP_BUDGET, |b, s| b.call_stop(s))
    }

    fn call<R>(
        &mut self,
        budget: Duration,
        f: impl FnOnce(&Plugin, &mut Store<State>) -> wasmtime::Result<R>,
    ) -> Result<R, String> {
        self.store.set_epoch_deadline(ticks(budget));
        let r = f(&self.bindings, &mut self.store);
        self.store.data_mut().flush_output();
        r.map_err(|e| describe(&e, budget))
    }

    #[cfg(test)]
    pub fn storage_get(&self, key: &str) -> Option<String> {
        self.store.data().storage.get(key)
    }

    /// new values, returns the ids that changed (no event sent here)
    pub fn set_settings(&mut self, values: BTreeMap<String, serde_json::Value>) -> Vec<String> {
        let old = &mut self.store.data_mut().settings;
        let changed = values
            .iter()
            .filter(|(k, v)| old.get(*k) != Some(*v))
            .map(|(k, _)| k.clone())
            .collect();
        *old = values;
        changed
    }

    pub fn run(&self) -> u64 {
        self.store.data().run
    }

    pub fn setting(&self, id: &str) -> Option<serde_json::Value> {
        self.store.data().settings.get(id).cloned()
    }

    pub fn next_timer(&self) -> Option<Instant> {
        self.store.data().timers.values().map(|t| t.due).min()
    }

    pub fn take_due(&mut self, now: Instant) -> Vec<u32> {
        let timers = &mut self.store.data_mut().timers;
        let mut due: Vec<(Instant, u32)> = timers
            .iter()
            .filter(|(_, t)| t.due <= now)
            .map(|(id, t)| (t.due, *id))
            .collect();
        due.sort();
        for (_, id) in &due {
            match timers.get(id).and_then(|t| t.every) {
                Some(every) => {
                    if let Some(t) = timers.get_mut(id) {
                        // skip missed ticks instead of firing a burst
                        t.due = (t.due + every).max(now + MIN_TIMER.min(every));
                    }
                }
                None => {
                    timers.remove(id);
                }
            }
        }
        due.into_iter().map(|(_, id)| id).collect()
    }
}

struct Timer {
    due: Instant,
    every: Option<Duration>,
}

static RUNS: AtomicU64 = AtomicU64::new(1);

/// when something happened lately, for "so many a minute"
#[derive(Default)]
struct Recent(VecDeque<Instant>);

impl Recent {
    fn check(&mut self, max: usize, what: &str) -> Result<(), String> {
        while self
            .0
            .front()
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(60))
        {
            self.0.pop_front();
        }
        if self.0.len() >= max {
            return Err(format!("a plugin can {what} a minute"));
        }
        Ok(())
    }

    fn note(&mut self) {
        self.0.push_back(Instant::now());
    }
}

pub struct State {
    id: String,
    /// from plugin.json, for notifications
    name: String,
    /// this start of it, late web answers for an earlier one get dropped
    run: u64,
    notified: Recent,
    /// in-app ones, counted apart from the windows ones
    noticed: Recent,
    spoken: Recent,
    statuses: Recent,
    requested: Recent,
    opened: Recent,
    busy: crate::web::Busy,
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
    storage: Storage,
    granted: BTreeSet<String>,
    timers: BTreeMap<u32, Timer>,
    /// own settings, id -> value
    settings: BTreeMap<String, serde_json::Value>,
    sink: LogSink,
    log_window: (Instant, u32, u32),
    stdout: Output,
    stderr: Output,
}

impl State {
    fn write_log(&mut self, level: Level, message: &str) {
        let (start, written, dropped) = &mut self.log_window;
        if start.elapsed() >= Duration::from_secs(60) {
            if *dropped > 0 {
                (self.sink)(
                    &self.id,
                    Level::Warn,
                    &format!("{dropped} log line(s) dropped (too many)"),
                );
            }
            (*start, *written, *dropped) = (Instant::now(), 0, 0);
        }
        if *written >= LOG_LINES_PER_MINUTE {
            *dropped += 1;
            return;
        }
        *written += 1;
        let mut line: String = message
            .chars()
            .filter(|c| !c.is_control() || *c == '\t')
            .collect();
        if line.len() > MAX_LOG_LINE {
            let mut end = MAX_LOG_LINE;
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
            line.push('…');
        }
        (self.sink)(&self.id, level, &line);
    }

    /// complete lines go to the log, an unfinished one waits
    fn flush_output(&mut self) {
        for (pipe, level) in [
            (self.stdout.clone(), Level::Info),
            (self.stderr.clone(), Level::Warn),
        ] {
            for line in pipe.take_lines() {
                if !line.trim().is_empty() {
                    self.write_log(level, &line);
                }
            }
        }
    }
}

#[derive(Clone, Default)]
struct Output(Arc<std::sync::Mutex<Vec<u8>>>);

impl Output {
    fn take_lines(&self) -> Vec<String> {
        let Ok(mut buf) = self.0.lock() else {
            return Vec::new();
        };
        let Some(end) = buf.iter().rposition(|&b| b == b'\n') else {
            return Vec::new();
        };
        let done: Vec<u8> = buf.drain(..=end).collect();
        String::from_utf8_lossy(&done)
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl IsTerminal for Output {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for Output {
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(self.clone())
    }
}

impl tokio::io::AsyncWrite for Output {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if let Ok(mut buf) = self.0.lock() {
            let room = OUTPUT_CAPACITY.saturating_sub(buf.len());
            buf.extend_from_slice(&data[..data.len().min(room)]);
        }
        // accept even when full, a chatty plugin loses output not its stdout
        std::task::Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

impl cinder::plugin::discord::Host for State {
    fn hide_typing(&mut self, hidden: bool) -> Result<(), String> {
        crate::typing::set_hidden(&self.id, hidden)
    }

    fn show_hidden_channels(&mut self, show: bool) -> Result<(), String> {
        crate::hidden_channels::set_shown(&self.id, show)
    }

    fn log_messages(&mut self, on: bool) -> Result<(), String> {
        crate::message_log::set_on(&self.id, on)
    }

    fn anonymise_uploads(&mut self, on: bool) -> Result<(), String> {
        crate::uploads::set_on(&self.id, on)
    }

    fn read_all_button(&mut self, show: bool) -> Result<(), String> {
        crate::read_all::set_on(&self.id, show)
    }

    fn clean_links(&mut self, on: bool, options: LinkCleaning) -> Result<(), String> {
        let o = crate::links::Options {
            also: options.also,
            shorten_amazon: options.shorten_amazon,
            notice: options.notice,
        };
        crate::links::set_on(&self.id, &self.name, on, o)
    }

    fn set_status(&mut self, status: String) -> Result<(), String> {
        self.allowed(crate::catalog::STATUS)?;
        let s = crate::status::Status::parse(&status)
            .ok_or("the status has to be online, idle, dnd or invisible")?;
        self.statuses
            .check(STATUSES_PER_MINUTE, "change the status up to 6 times")?;
        crate::status::set(s)?;
        self.statuses.note();
        Ok(())
    }

    fn watch_friends(&mut self, on: bool) -> Result<(), String> {
        crate::relations::set_on(&self.id, on)
    }

    fn custom_sounds(&mut self, on: bool) -> Result<(), String> {
        crate::sounds::set_on(&self.id, on)
    }

    fn spotify_player(&mut self, show: bool, compact: bool) -> Result<(), String> {
        crate::spotify::set_on(&self.id, show)?;
        crate::spotify::set_compact(compact);
        Ok(())
    }

    fn call_timer(&mut self, show: bool) -> Result<(), String> {
        crate::voice::set_on(&self.id, show)
    }
}

impl cinder::plugin::top_bar::Host for State {
    fn check(&mut self) -> Result<(), String> {
        crate::top_bar::open(&self.id)
    }

    fn set_item(&mut self, id: u32, item: cinder::plugin::top_bar::Item) -> Result<(), String> {
        crate::top_bar::set(
            &self.id,
            id,
            &item.text,
            item.tooltip.as_deref(),
            item.color.as_deref(),
            item.button,
        )
    }

    fn remove_item(&mut self, id: u32) {
        crate::top_bar::remove(&self.id, id);
    }
}

impl cinder::plugin::page::Host for State {
    fn set_section(&mut self, id: u32, s: cinder::plugin::page::Section) -> Result<(), String> {
        use crate::plugin_page::{Row, Section};
        let section = Section {
            title: s.title,
            empty: s.empty,
            rows: s
                .rows
                .into_iter()
                .map(|r| Row {
                    text: r.text,
                    detail: r.detail,
                })
                .collect(),
            button: s.button,
        };
        crate::plugin_page::set(&self.id, id, section)
    }

    fn remove_section(&mut self, id: u32) {
        crate::plugin_page::remove(&self.id, id);
    }
}

impl cinder::plugin::buttons::Host for State {
    fn set_button(
        &mut self,
        id: u32,
        b: cinder::plugin::buttons::Button,
    ) -> Result<(), String> {
        use crate::icon_buttons::Place;
        let place = match b.place {
            cinder::plugin::buttons::Place::MessageBox => Place::MessageBox,
            cinder::plugin::buttons::Place::TopBar => Place::TopBar,
        };
        crate::icon_buttons::set(
            &self.id,
            id,
            place,
            &b.icon,
            b.tooltip.as_deref(),
            b.active,
        )
    }

    fn remove_button(&mut self, id: u32) {
        crate::icon_buttons::remove(&self.id, id);
    }
}

const MEMBERS_AT_ONCE: usize = 1000;

impl State {
    /// `f` with the server, if the plugin may and it's a known one
    fn server<R>(
        &self,
        permission: &str,
        id: &str,
        f: impl FnOnce(&World, u64) -> Option<R>,
    ) -> Result<R, String> {
        self.allowed(permission)?;
        let id: u64 = id.parse().map_err(|_| "that isn't a server id")?;
        discord_data::read(|w| f(w, id))?.ok_or_else(|| "the user isn't in that server".into())
    }

    fn allowed(&self, permission: &str) -> Result<(), String> {
        if self.granted.contains(permission) {
            Ok(())
        } else {
            Err(crate::web::needs(permission))
        }
    }
}

fn person(p: world::Person) -> data::Person {
    data::Person {
        id: p.id.to_string(),
        name: p.name,
        username: p.username,
        bot: p.bot,
        me: p.me,
    }
}

fn status(s: world::Status) -> data::Status {
    match s {
        world::Status::Online => data::Status::Online,
        world::Status::Idle => data::Status::Idle,
        world::Status::Dnd => data::Status::Dnd,
        world::Status::Offline => data::Status::Offline,
    }
}

impl data::Host for State {
    fn ready(&mut self) -> bool {
        discord_data::open().is_ok() && discord_data::ready()
    }

    fn current_place(&mut self) -> Result<Option<data::Place>, String> {
        self.allowed(world::PLACE)?;
        Ok(discord_data::place()?.map(|p| {
            let (server_id, server_name) = p.server.map(|(i, n)| (i.to_string(), n)).unzip();
            data::Place {
                server_id,
                server_name,
                channel_id: p.channel.to_string(),
                channel_name: p.name,
                kind: p.kind.into(),
            }
        }))
    }

    fn my_voice_channel(&mut self) -> Result<Option<data::Place>, String> {
        self.allowed(world::VOICE_MEMBERS)?;
        Ok(discord_data::read(|w| w.my_voice())?.map(|p| {
            let (server_id, server_name) = p.server.map(|(i, n)| (i.to_string(), n)).unzip();
            data::Place {
                server_id,
                server_name,
                channel_id: p.channel.to_string(),
                channel_name: p.name,
                kind: p.kind.into(),
            }
        }))
    }

    fn my_status(&mut self) -> Result<String, String> {
        self.allowed(crate::catalog::STATUS)?;
        // signed in, so offline is invisible
        Ok(discord_data::read(|w| match w.my_status() {
            None => "unknown",
            Some(world::Status::Offline) => "invisible",
            Some(s) => s.name(),
        })?
        .into())
    }

    fn servers(&mut self) -> Result<Vec<data::Server>, String> {
        self.allowed(world::SERVERS)?;
        let all = discord_data::read(|w| w.servers())?;
        Ok(all
            .into_iter()
            .map(|s| data::Server {
                id: s.id.to_string(),
                name: s.name,
                owner_id: s.owner.map(|o| o.to_string()),
                members: s.members,
                online: s.online,
                boosts: s.boosts,
                complete: s.complete,
            })
            .collect())
    }

    fn channels(&mut self, server_id: String) -> Result<Vec<data::Channel>, String> {
        let all = self.server(world::SERVERS, &server_id, |w, i| w.channels(i))?;
        Ok(all
            .into_iter()
            .map(|c| data::Channel {
                id: c.id.to_string(),
                name: c.name,
                kind: world::kind_name(c.kind).into(),
                parent_id: c.parent.map(|p| p.to_string()),
                position: c.position,
            })
            .collect())
    }

    fn roles(&mut self, server_id: String) -> Result<Vec<data::Role>, String> {
        let all = self.server(world::SERVERS, &server_id, |w, i| w.roles(i))?;
        Ok(all
            .into_iter()
            .map(|r| data::Role {
                id: r.id.to_string(),
                name: r.name,
                color: (r.color != 0).then(|| format!("#{:06x}", r.color)),
                position: r.position,
            })
            .collect())
    }

    fn members(&mut self, server_id: String, skip: u32) -> Result<Vec<data::Member>, String> {
        let all = self.server(world::SERVERS, &server_id, |w, i| {
            w.members(i, skip as usize, MEMBERS_AT_ONCE)
        })?;
        Ok(all
            .into_iter()
            .map(|m| data::Member {
                person: person(m.person),
                nickname: m.nick,
                roles: m.roles.iter().map(u64::to_string).collect(),
                status: m.status.map(status),
            })
            .collect())
    }

    fn voice_members(&mut self, server_id: String) -> Result<Vec<data::VoiceMember>, String> {
        let all = self.server(world::VOICE_MEMBERS, &server_id, |w, i| w.voice_members(i))?;
        Ok(all
            .into_iter()
            .map(|m| data::VoiceMember {
                person: person(m.person),
                channel_id: m.channel.to_string(),
                muted: m.muted,
                deafened: m.deafened,
                streaming: m.streaming,
                camera: m.camera,
            })
            .collect())
    }

    fn friends(&mut self) -> Result<Vec<data::Friend>, String> {
        self.allowed(world::FRIENDS)?;
        let all = discord_data::read(|w| w.friends())?;
        Ok(all
            .into_iter()
            .map(|(p, s)| data::Friend {
                person: person(p),
                status: s.map(status),
            })
            .collect())
    }
}

impl cinder::plugin::web::Host for State {
    fn send(&mut self, id: u32, r: cinder::plugin::web::Request) -> Result<(), String> {
        let granted = &self.granted;
        let r = crate::web::request(&r.method, &r.url, &r.headers, r.body, &|p| {
            granted.contains(p)
        })?;
        self.requested
            .check(REQUESTS_PER_MINUTE, "send up to 60 requests")?;
        let (plugin, run) = (self.id.clone(), self.run);
        crate::web::send(r, id, &self.busy, move |data| {
            super::emit_answer(&plugin, run, crate::web::RESPONSE, data)
        })?;
        self.requested.note();
        Ok(())
    }

    fn open_link(&mut self, url: String) -> Result<(), String> {
        self.opened
            .check(LINKS_PER_MINUTE, "open up to 3 links")?;
        let granted = &self.granted;
        crate::web::open_link(&url, &|p| granted.contains(p))?;
        self.opened.note();
        Ok(())
    }
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl cinder::plugin::host::Host for State {
    fn log(&mut self, level: Level, message: String) {
        self.write_log(level, &message);
    }

    fn storage_get(&mut self, key: String) -> Option<String> {
        self.storage.get(&key)
    }

    fn storage_set(&mut self, key: String, value: String) -> Result<(), String> {
        self.storage.set(key, value)
    }

    fn storage_delete(&mut self, key: String) {
        if let Err(e) = self.storage.delete(&key) {
            self.write_log(Level::Warn, &format!("storage: {e}"));
        }
    }

    fn storage_keys(&mut self) -> Vec<String> {
        self.storage.keys()
    }

    fn set_timer(&mut self, id: u32, delay_ms: u32, repeat: bool) -> Result<(), String> {
        if !self.timers.contains_key(&id) && self.timers.len() >= MAX_TIMERS {
            return Err(format!("a plugin can have up to {MAX_TIMERS} timers"));
        }
        let delay = Duration::from_millis(delay_ms as u64).max(MIN_TIMER);
        self.timers.insert(
            id,
            Timer {
                due: Instant::now() + delay,
                every: repeat.then_some(delay),
            },
        );
        Ok(())
    }

    fn clear_timer(&mut self, id: u32) {
        self.timers.remove(&id);
    }

    fn now_ms(&mut self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }

    fn has_permission(&mut self, permission: String) -> bool {
        self.granted.contains(&permission)
    }

    fn setting_get(&mut self, id: String) -> Option<String> {
        self.settings.get(&id).map(|v| v.to_string())
    }

    fn notify(&mut self, title: String, text: String) -> Result<(), String> {
        self.notified
            .check(NOTIFICATIONS_PER_MINUTE, "show up to 5 notifications")?;
        crate::notify::from_plugin(&self.name, &title, &text)?;
        self.notified.note();
        Ok(())
    }

    fn notify_link(&mut self, title: String, text: String, link: String) -> Result<(), String> {
        self.notified
            .check(NOTIFICATIONS_PER_MINUTE, "show up to 5 notifications")?;
        crate::notify::from_plugin_link(&self.name, &title, &text, &link)?;
        self.notified.note();
        Ok(())
    }

    fn speak(&mut self, text: String, speed: i8, volume: u8) -> Result<(), String> {
        self.spoken.check(SPOKEN_PER_MINUTE, "say up to 30 things")?;
        crate::speech::say(&text, speed as i32, volume as u32)?;
        self.spoken.note();
        Ok(())
    }

    fn show_notice(&mut self, title: String, text: String, kind: NoticeKind) -> Result<(), String> {
        use crate::notifications::Kind as N;
        self.noticed
            .check(NOTICES_PER_MINUTE, "show up to 6 in-app notifications")?;
        let kind = match kind {
            NoticeKind::Info => N::Info,
            NoticeKind::Success => N::Success,
            NoticeKind::Warning => N::Warning,
            NoticeKind::Error => N::Error,
        };
        crate::notifications::push(&title, &text, kind, Some(&self.name))?;
        self.noticed.note();
        Ok(())
    }

    fn fullscreen_app(&mut self) -> bool {
        crate::system::fullscreen_app()
    }

    fn utc_offset(&mut self) -> i32 {
        crate::system::utc_offset_minutes()
    }

    fn idle_seconds(&mut self) -> u32 {
        crate::system::idle_seconds()
    }

    fn screen_locked(&mut self) -> bool {
        crate::system::screen_locked()
    }

    fn apps_running(&mut self, names: Vec<String>) -> Result<Vec<String>, String> {
        self.allowed(crate::catalog::APPS)?;
        crate::system::running(&names)
    }

    fn copy_text(&mut self, text: String) -> Result<(), String> {
        if !self.granted.contains(CLIPBOARD) {
            return Err(crate::web::needs(CLIPBOARD));
        }
        if text.len() > MAX_COPIED {
            return Err("the text can be up to 64 KiB".into());
        }
        // tests leave the real one alone
        if cfg!(test) || crate::clipboard::set(&text) {
            Ok(())
        } else {
            Err("the clipboard is busy".into())
        }
    }
}
