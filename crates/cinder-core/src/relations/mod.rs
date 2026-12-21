//! relations manager: a windows notification when someone unfriends me, live or while
//! i was offline
//!
//! - list: READY's friend list, kept current by RELATIONSHIP_* (message log hooks pass
//!   both on). saved per account in relations\<account id>.json, ids + names + avatar
//!   hashes only
//! - offline: on READY, friends in the saved list that aren't there anymore
//! - live: RELATIONSHIP_REMOVE for a friend, unless it was me. my own unfriends and
//!   blocks go through discord's /users/@me/relationships/{id} requests, those get
//!   hooked and the ids in them noted
//! - toast: avatar from discord's cdn, click opens the profile (discord://-/users/id)
//!
//! only counts get logged

pub(crate) mod model;
pub(crate) mod toast;

use crate::switch::Switch;
use model::{Friend, Removal, Snapshot, Watch};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static ON: AtomicBool = AtomicBool::new(false);
static HOLDERS: Switch = Switch::new(&ON);
static SENDER: OnceLock<Option<SyncSender<Msg>>> = OnceLock::new();
static NOTIFY: OnceLock<Option<SyncSender<Job>>> = OnceLock::new();
const QUEUE: usize = 256;
/// a list change gets saved after this
const SAVE_AFTER: Duration = Duration::from_secs(2);
/// most toasts for one start, the rest go in one summary
const MAX_TOASTS: usize = 4;
const KEEP_REMOVALS: usize = 100;

enum Msg {
    Ready(Vec<u8>),
    Change(String, Vec<u8>),
    On(bool),
    Test,
}

enum Job {
    Removed { friend: Friend, offline: bool },
    More(usize),
    Test(Option<u64>),
}

// my own requests

/// (ids in it, when)
static LOCAL: Mutex<Vec<(Vec<u64>, Instant)>> = Mutex::new(Vec::new());
/// a request naming the id this recently makes a removal mine
const LOCAL_IDS_FOR: Duration = Duration::from_secs(60);
/// any request this recently does too, in case the id sits where i don't look
const LOCAL_ANY_FOR: Duration = Duration::from_secs(10);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// snowflakes after 2015 are above 2^48, user space pointers below 2^47
fn snowflake(v: u64) -> bool {
    (1u64 << 48..1u64 << 63).contains(&v)
}

/// a relationship request of mine is being built: note the ids in its args and in the
/// first words they point at. discord's thread, keep it short
///
/// # Safety
/// the args are only read after the memory is checked readable
pub(crate) unsafe fn note_local(args: [*const u8; 3]) {
    const WORDS: usize = 32;
    let mut ids = Vec::new();
    for a in args {
        if snowflake(a as u64) {
            ids.push(a as u64);
        } else if crate::message_log::readable(a, WORDS * 8) {
            for i in 0..WORDS {
                let v = std::ptr::read_unaligned((a as *const u64).add(i));
                if snowflake(v) && !ids.contains(&v) {
                    ids.push(v);
                }
            }
        }
    }
    let mut local = lock(&LOCAL);
    local.retain(|(_, t)| t.elapsed() < LOCAL_IDS_FOR);
    if local.len() < 256 {
        local.push((ids, Instant::now()));
    }
}

fn mine(id: u64) -> bool {
    lock(&LOCAL).iter().any(|(ids, t)| {
        let age = t.elapsed();
        age < LOCAL_ANY_FOR || (age < LOCAL_IDS_FOR && ids.contains(&id))
    })
}

// events in, from the message log hooks on discord's thread

fn sender() -> Option<&'static SyncSender<Msg>> {
    SENDER
        .get_or_init(|| {
            let (tx, rx) = sync_channel(QUEUE);
            match std::thread::Builder::new()
                .name("cinder-relations".into())
                .spawn(move || worker(rx))
            {
                Ok(_) => Some(tx),
                Err(e) => {
                    log::warn!("relations: can't start ({e})");
                    None
                }
            }
        })
        .as_ref()
}

pub(crate) fn on_ready(json: &[u8]) {
    if let Some(tx) = sender() {
        let _ = tx.try_send(Msg::Ready(json.to_vec()));
    }
}

pub(crate) fn on_change(name: &str, json: &[u8]) {
    if let Some(tx) = sender() {
        let _ = tx.try_send(Msg::Change(name.to_string(), json.to_vec()));
    }
}

// what the ui shows

#[derive(Debug, Clone, Default)]
pub(crate) struct Info {
    /// friends right now, None before discord's list was seen
    pub friends: Option<usize>,
    /// newest first
    pub removals: Vec<Removal>,
    pub problem: Option<String>,
}

static INFO: Mutex<Info> = Mutex::new(Info {
    friends: None,
    removals: Vec::new(),
    problem: None,
});

pub(crate) fn info() -> Info {
    lock(&INFO).clone()
}

pub(crate) fn watching() -> bool {
    ON.load(Ordering::Relaxed)
}

pub(crate) fn test_notification() {
    if let Some(tx) = sender() {
        let _ = tx.try_send(Msg::Test);
    }
}

pub(crate) fn profile_link(id: u64) -> String {
    format!("discord://-/users/{id}")
}

pub(crate) fn web_profile_link(id: u64) -> String {
    format!("https://discord.com/users/{id}")
}

// files

fn dir() -> Option<PathBuf> {
    crate::paths::root().map(|r| r.join("relations"))
}

fn list_file(me: u64) -> Option<PathBuf> {
    dir().map(|d| d.join(format!("{me}.json")))
}

fn removals_file(me: u64) -> Option<PathBuf> {
    dir().map(|d| d.join(format!("{me}-removed.json")))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    saved_at: i64,
    friends: Vec<Friend>,
}

fn load_list(me: u64) -> Option<BTreeMap<u64, Friend>> {
    let s: Saved = serde_json::from_slice(&std::fs::read(list_file(me)?).ok()?).ok()?;
    Some(s.friends.into_iter().map(|f| (f.id, f)).collect())
}

fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn save_list(s: &Snapshot) {
    let Some(path) = list_file(s.me) else { return };
    let saved = Saved {
        saved_at: now_ms(),
        friends: s.friends.values().cloned().collect(),
    };
    let r = serde_json::to_vec_pretty(&saved)
        .map_err(|e| e.to_string())
        .and_then(|b| write_atomic(&path, &b).map_err(|e| e.to_string()));
    if let Err(e) = r {
        log::warn!("relations: can't save the friend list: {e}");
    }
}

fn load_removals(me: u64) -> Vec<Removal> {
    removals_file(me)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_removals(me: u64, r: &[Removal]) {
    let Some(path) = removals_file(me) else {
        return;
    };
    if let Err(e) = serde_json::to_vec_pretty(r)
        .map_err(|e| e.to_string())
        .and_then(|b| write_atomic(&path, &b).map_err(|e| e.to_string()))
    {
        log::warn!("relations: can't save who removed me: {e}");
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// worker

#[derive(Default)]
struct State {
    watch: Watch,
    /// this READY's list was compared with the saved one
    compared: bool,
    save_at: Option<Instant>,
}

impl State {
    fn me(&self) -> Option<u64> {
        self.watch.snapshot.as_ref().map(|s| s.me)
    }

    fn publish(&self) {
        lock(&INFO).friends = self.watch.friend_count();
    }

    /// compares with the saved list once per READY, while on
    fn compare(&mut self) {
        let Some(s) = self.watch.snapshot.clone() else {
            return;
        };
        if self.compared {
            return;
        }
        self.compared = true;
        match load_list(s.me) {
            Some(saved) => {
                let gone = model::gone_since(&saved, &s);
                if !gone.is_empty() {
                    log::info!(
                        "relations: {} friend(s) removed me while I was offline",
                        gone.len()
                    );
                }
                let n = gone.len();
                for (i, f) in gone.into_iter().enumerate() {
                    if i < MAX_TOASTS || n == MAX_TOASTS + 1 {
                        notify(Job::Removed {
                            friend: f.clone(),
                            offline: true,
                        });
                    }
                    record(s.me, f, true);
                }
                if n > MAX_TOASTS + 1 {
                    notify(Job::More(n - MAX_TOASTS));
                }
            }
            None => log::info!(
                "relations: watching {} friend(s) from now on",
                s.friends.len()
            ),
        }
        save_list(&s);
    }
}

fn record(me: u64, friend: Friend, offline: bool) {
    let mut info = lock(&INFO);
    info.removals.insert(
        0,
        Removal {
            friend,
            at: now_ms(),
            offline,
        },
    );
    info.removals.truncate(KEEP_REMOVALS);
    save_removals(me, &info.removals);
}

fn worker(rx: Receiver<Msg>) {
    let mut st = State::default();
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Msg::Ready(json)) => match model::parse_ready(&json) {
                Ok(s) => {
                    let changed_account = st.me() != Some(s.me);
                    if changed_account {
                        lock(&INFO).removals = load_removals(s.me);
                    }
                    st.watch.snapshot = Some(s);
                    st.compared = false;
                    lock(&INFO).problem = None;
                    st.publish();
                    if ON.load(Ordering::Relaxed) {
                        st.compare();
                    }
                }
                Err(e) => {
                    log::warn!("relations: {e}");
                    lock(&INFO).problem = Some(e);
                }
            },
            Ok(Msg::Change(name, json)) => match model::parse_change(&name, &json) {
                Ok(c) => {
                    if st.watch.apply(c, now_ms(), mine) {
                        st.publish();
                        st.save_at
                            .get_or_insert_with(|| Instant::now() + SAVE_AFTER);
                    }
                }
                Err(_) => log::warn!("relations: a {name} event couldn't be read"),
            },
            Ok(Msg::On(on)) => {
                if on {
                    st.compare();
                }
            }
            Ok(Msg::Test) => notify(Job::Test(st.me())),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
        let on = ON.load(Ordering::Relaxed);
        let gone = st.watch.due(now_ms(), mine);
        if on && !gone.is_empty() {
            if let Some(me) = st.me() {
                log::info!("relations: {} friend(s) just removed me", gone.len());
                for f in gone {
                    notify(Job::Removed {
                        friend: f.clone(),
                        offline: false,
                    });
                    record(me, f, false);
                }
            }
        }
        // the saved list only moves while on, so an off stretch still gets compared later
        if st.save_at.is_some_and(|t| Instant::now() >= t) {
            st.save_at = None;
            if on && st.compared {
                if let Some(s) = &st.watch.snapshot {
                    save_list(s);
                }
            }
        }
    }
}

// notifications, on their own thread (downloads can be slow)

fn notify(job: Job) {
    let tx = NOTIFY.get_or_init(|| {
        let (tx, rx) = sync_channel::<Job>(64);
        match std::thread::Builder::new()
            .name("cinder-notify".into())
            .spawn(move || notifier(rx))
        {
            Ok(_) => Some(tx),
            Err(e) => {
                log::warn!("relations: no notifications ({e})");
                None
            }
        }
    });
    if let Some(tx) = tx {
        let _ = tx.try_send(job);
    }
}

fn avatar(f: &Friend) -> Option<PathBuf> {
    let d = dir()?.join("avatars");
    std::fs::create_dir_all(&d).ok()?;
    let to = d.join(format!("{}.png", f.id));
    (toast::download_png(&f.avatar_url(), &to) || toast::download_png(&f.default_avatar_url(), &to))
        .then_some(to)
}

pub(crate) fn removed_toast(f: &Friend, offline: bool, image: Option<PathBuf>) -> toast::Toast {
    toast::Toast {
        title: f.display().to_string(),
        body: format!("{} has removed you from their friend list", f.handle()),
        attribution: offline.then(|| "While you were offline".to_string()),
        image,
        launch: profile_link(f.id),
        buttons: vec![
            ("View profile".into(), profile_link(f.id)),
            ("Open in browser".into(), web_profile_link(f.id)),
        ],
    }
}

fn notifier(rx: Receiver<Job>) {
    if let Err(e) = toast::init_thread() {
        log::warn!("relations: notifications unavailable: {e}");
        return;
    }
    while let Ok(job) = rx.recv() {
        let t = match job {
            Job::Removed { friend, offline } => {
                let img = avatar(&friend);
                removed_toast(&friend, offline, img)
            }
            Job::More(n) => toast::Toast {
                title: format!("{n} more people removed you"),
                body: "While you were offline. The full list is on the Relations Manager page in Cinder."
                    .into(),
                attribution: None,
                image: None,
                launch: "discord://-/channels/@me".into(),
                buttons: Vec::new(),
            },
            Job::Test(me) => {
                let f = Friend {
                    id: me.unwrap_or(0),
                    username: "wumpus".into(),
                    global_name: Some("Wumpus".into()),
                    avatar: None,
                    discriminator: None,
                };
                let img = me.and_then(|_| avatar(&f));
                let mut t = removed_toast(&f, false, img);
                t.attribution = Some("Test notification from Relations Manager".into());
                if me.is_none() {
                    t.launch = "discord://-/channels/@me".into();
                    t.buttons.clear();
                }
                t
            }
        };
        match toast::show(&t) {
            Ok(()) => {}
            Err(e) => {
                log::warn!("relations: notification not shown: {e}");
                lock(&INFO).problem = Some(format!("Notification not shown: {e}"));
            }
        }
    }
}

// switch

/// it was on when discord last closed, so the hooks go in before READY
fn marker() -> Option<PathBuf> {
    crate::paths::root().map(|r| r.join("relations.on"))
}

pub(crate) fn armed_at_startup() -> bool {
    marker().is_some_and(|m| m.exists())
}

pub(crate) fn set_on(by: &str, on: bool) -> Result<(), String> {
    if on {
        crate::message_log::install_hooks()
            .map_err(|e| format!("can't watch friends in this version of Discord: {e}"))?;
        if !crate::message_log::relationships_hooked() {
            return Err("Discord's friend list events weren't found in this version".into());
        }
    }
    if let Some(now) = HOLDERS.set(by, on) {
        if let Some(m) = marker() {
            let _ = if now {
                std::fs::write(&m, b"on")
            } else {
                std::fs::remove_file(&m)
            };
        }
        if let Some(tx) = sender() {
            let _ = tx.try_send(Msg::On(now));
        }
        if now && lock(&INFO).friends.is_none() {
            lock(&INFO).problem = Some(
                "Waiting for Discord's friend list. If this stays, restart Discord once.".into(),
            );
        }
        log::info!("relations: {}", if now { "on" } else { "off" });
    }
    Ok(())
}

pub(crate) fn release(by: &str) {
    let _ = set_on(by, false);
}

pub(crate) fn held_by(id: &str) -> bool {
    HOLDERS.holds(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snowflakes_and_pointers_dont_mix() {
        assert!(snowflake(80_351_110_224_678_912));
        assert!(snowflake(1_300_000_000_000_000_000));
        assert!(!snowflake(0x7ff7_b593_0000), "a pointer");
        assert!(!snowflake(42));
    }

    #[test]
    fn my_requests_make_removals_mine() {
        let id = 1_234_567_890_123_456_789u64;
        let words = [0u64, id, 7];
        unsafe {
            note_local([
                std::ptr::null(),
                words.as_ptr() as *const u8,
                5 as *const u8,
            ])
        };
        assert!(mine(id));
        // right after any request everything counts as mine for a bit
        assert!(mine(1));
        lock(&LOCAL).iter_mut().for_each(|(_, t)| {
            *t = Instant::now()
                .checked_sub(LOCAL_ANY_FOR + Duration::from_secs(1))
                .unwrap()
        });
        assert!(mine(id), "named in it");
        assert!(!mine(1), "not named and not recent");
        lock(&LOCAL).clear();
    }

    #[test]
    fn the_toast_reads_right() {
        let f = Friend {
            id: 2001,
            username: "ana".into(),
            global_name: Some("Ana".into()),
            avatar: None,
            discriminator: Some("0".into()),
        };
        let t = removed_toast(&f, true, None);
        assert_eq!(t.title, "Ana");
        assert_eq!(t.body, "ana has removed you from their friend list");
        assert_eq!(t.launch, "discord://-/users/2001");
        assert_eq!(t.attribution.as_deref(), Some("While you were offline"));
        assert_eq!(t.buttons[1].1, "https://discord.com/users/2001");
    }
}
