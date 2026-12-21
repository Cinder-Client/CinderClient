//! call timer: how long i've been in the voice channel, for the top bar
//!
//! VOICE_STATE_UPDATE comes for everyone in a server, mine is the one with this
//! client's session id (another device of mine has its own). the id is in READY, but
//! discord often resumes at startup and there's none. then it's worked out from
//! VOICE_SERVER_UPDATE, which only the client that just joined gets, right next to its
//! own voice state
//!
//! VOICE_SERVER_UPDATE has a voice token in it: only guild_id is read from it, in
//! place, the event is never copied. ids stay in memory and never get logged

use crate::switch::Switch;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PLUGIN: &str = "call-timer";
static ON: AtomicBool = AtomicBool::new(false);
static HOLDERS: Switch = Switch::new(&ON);
static CALL: Mutex<Call> = Mutex::new(Call::new());

/// my voice state and the server update come this close together
const TOGETHER: Duration = Duration::from_secs(3);
/// a new session (reconnect) has this long to rejoin the same channel
const REJOIN: Duration = Duration::from_secs(30);
const MAX_RECENT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    session: String,
    guild: Option<String>,
    channel: Option<String>,
}

#[derive(Debug, Clone)]
struct In {
    guild: Option<String>,
    channel: String,
    since: Instant,
}

#[derive(Debug)]
struct Call {
    session: Option<String>,
    now: Option<In>,
    /// session changed mid call, waiting for the rejoin
    rejoin_by: Option<Instant>,
    /// joins not known to be mine, newest last
    recent: Vec<(State, Instant)>,
    /// a server update that came before its voice state
    server: Option<(Option<String>, Instant)>,
}

impl Call {
    const fn new() -> Call {
        Call {
            session: None,
            now: None,
            rejoin_by: None,
            recent: Vec::new(),
            server: None,
        }
    }

    fn ready(&mut self, session: String, at: Instant) {
        if self.session.as_ref() != Some(&session) {
            self.rejoin_by = self.now.as_ref().map(|_| at + REJOIN);
            self.session = Some(session);
        }
    }

    fn state(&mut self, s: State, at: Instant) {
        self.recent
            .retain(|(_, t)| at.saturating_duration_since(*t) < TOGETHER);
        if self.session.as_ref() == Some(&s.session) {
            self.mine(s, at);
            return;
        }
        if s.channel.is_none() {
            return;
        }
        let expected = self.now.is_none()
            && self
                .server
                .as_ref()
                .is_some_and(|(g, t)| *g == s.guild && at.saturating_duration_since(*t) < TOGETHER);
        if expected {
            self.session = Some(s.session.clone());
            self.mine(s, at);
        } else {
            if self.recent.len() >= MAX_RECENT {
                self.recent.remove(0);
            }
            self.recent.push((s, at));
        }
    }

    fn mine(&mut self, s: State, at: Instant) {
        self.rejoin_by = None;
        self.server = None;
        let Some(channel) = s.channel else {
            self.now = None;
            return;
        };
        // mute, deafen, camera: the same channel again
        if self.now.as_ref().is_some_and(|n| n.channel == channel) {
            return;
        }
        self.now = Some(In {
            guild: s.guild,
            channel,
            since: at,
        });
    }

    fn server(&mut self, guild: Option<String>, at: Instant) {
        // already in there: the call moved to another voice server
        if self.now.as_ref().is_some_and(|n| n.guild == guild) {
            return;
        }
        let join = self
            .recent
            .iter()
            .rev()
            .find(|(s, t)| s.guild == guild && at.saturating_duration_since(*t) < TOGETHER)
            .cloned();
        match join {
            Some((s, t)) => {
                self.recent.clear();
                self.session = Some(s.session.clone());
                self.mine(s, t);
            }
            None => self.server = Some((guild, at)),
        }
    }

    fn since(&mut self, at: Instant) -> Option<Instant> {
        if self.rejoin_by.is_some_and(|t| at >= t) {
            self.rejoin_by = None;
            self.now = None;
        }
        self.now.as_ref().map(|n| n.since)
    }
}

fn id(v: &Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(str::to_string)
}

fn state_of(v: &Value, guild: Option<&String>) -> Option<State> {
    Some(State {
        session: id(v, "session_id")?,
        guild: id(v, "guild_id").or_else(|| guild.cloned()),
        channel: id(v, "channel_id"),
    })
}

/// one voice state, or a batch of them in a list
fn states(json: &[u8]) -> Vec<State> {
    let Ok(v) = serde_json::from_slice::<Value>(json) else {
        return Vec::new();
    };
    if let Some(s) = state_of(&v, None) {
        return vec![s];
    }
    let guild = id(&v, "guild_id");
    v.as_object()
        .into_iter()
        .flat_map(|o| o.values())
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|s| state_of(s, guild.as_ref()))
        .collect()
}

fn call() -> std::sync::MutexGuard<'static, Call> {
    CALL.lock().unwrap_or_else(|e| e.into_inner())
}

/// READY, on the message log's thread (it can be huge)
pub(crate) fn on_ready(json: &[u8]) {
    #[derive(serde::Deserialize)]
    struct Ready {
        session_id: Option<String>,
    }
    if let Ok(r) = serde_json::from_slice::<Ready>(json) {
        if let Some(s) = r.session_id {
            call().ready(s, Instant::now());
        }
    }
}

/// discord's thread, a few hundred bytes
pub(crate) fn on_state(json: &[u8]) {
    let now = Instant::now();
    let found = states(json);
    let mut c = call();
    let before = c.now.is_some();
    for s in found {
        c.state(s, now);
    }
    tell(before, c.now.is_some());
}

/// discord's thread. nothing but guild_id leaves the event
pub(crate) fn on_server(json: &[u8]) {
    #[derive(serde::Deserialize)]
    struct Server {
        guild_id: Option<String>,
    }
    if let Ok(s) = serde_json::from_slice::<Server>(json) {
        let mut c = call();
        let before = c.now.is_some();
        c.server(s.guild_id, Instant::now());
        tell(before, c.now.is_some());
    }
}

fn tell(before: bool, now: bool) {
    if before != now && showing() {
        log::info!(
            "call timer: {}",
            if now { "in a call" } else { "call over" }
        );
    }
}

/// while on and in a call
pub(crate) fn elapsed() -> Option<Duration> {
    if !showing() {
        return None;
    }
    let now = Instant::now();
    call().since(now).map(|t| now.saturating_duration_since(t))
}

pub(crate) fn clock(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub(crate) fn showing() -> bool {
    ON.load(Ordering::Relaxed)
}

/// hooks go in before discord connects if the timer is on, so READY gets seen
pub(crate) fn armed_at_startup() -> bool {
    crate::settings::Settings::load()
        .enabled_plugins
        .contains(PLUGIN)
}

pub(crate) fn set_on(by: &str, on: bool) -> Result<(), String> {
    if on {
        let cant = |e: String| format!("can't time calls in this version of Discord: {e}");
        crate::message_log::install_hooks().map_err(cant)?;
        if !crate::message_log::voice_hooked() {
            return Err(cant("its voice events weren't found".into()));
        }
        crate::buttons::start().map_err(cant)?;
    }
    if let Some(now) = HOLDERS.set(by, on) {
        log::info!("call timer: {}", if now { "on" } else { "off" });
    }
    Ok(())
}

pub(crate) fn release(by: &str) {
    let _ = set_on(by, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(session: &str, guild: Option<&str>, channel: Option<&str>) -> State {
        State {
            session: session.into(),
            guild: guild.map(Into::into),
            channel: channel.map(Into::into),
        }
    }

    fn sec(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn my_session_starts_and_ends_it() {
        let t = Instant::now();
        let mut c = Call::new();
        c.ready("me".into(), t);
        c.state(st("other", Some("g"), Some("a")), t);
        assert_eq!(c.since(t), None, "someone else, or my phone");
        c.state(st("me", Some("g"), Some("a")), t + sec(1));
        // the server update for that join changes nothing
        c.server(Some("g".into()), t + sec(1));
        // muting
        c.state(st("me", Some("g"), Some("a")), t + sec(50));
        assert_eq!(c.since(t + sec(60)), Some(t + sec(1)));
        // another channel starts over
        c.state(st("me", Some("g"), Some("b")), t + sec(70));
        assert_eq!(c.since(t + sec(71)), Some(t + sec(70)));
        c.state(st("other", Some("g"), None), t + sec(80));
        assert!(c.since(t + sec(81)).is_some());
        c.state(st("me", Some("g"), None), t + sec(90));
        assert_eq!(c.since(t + sec(91)), None);
    }

    #[test]
    fn without_ready_the_server_update_tells_which_one_is_me() {
        let t = Instant::now();
        let mut c = Call::new();
        c.state(st("x", Some("other server"), Some("z")), t);
        c.state(st("y", Some("g"), Some("a")), t);
        c.state(st("me", Some("g"), Some("a")), t + sec(1));
        assert_eq!(c.since(t + sec(1)), None);
        c.server(Some("g".into()), t + sec(1));
        assert_eq!(c.since(t + sec(2)), Some(t + sec(1)));
        c.state(st("y", Some("g"), None), t + sec(3));
        assert!(c.since(t + sec(3)).is_some(), "someone else left");
        c.state(st("me", Some("g"), None), t + sec(4));
        assert_eq!(c.since(t + sec(4)), None);
    }

    #[test]
    fn the_server_update_can_come_first() {
        let t = Instant::now();
        let mut c = Call::new();
        // a dm call has no guild
        c.server(None, t);
        c.state(st("x", Some("g"), Some("z")), t);
        assert_eq!(c.since(t), None);
        c.state(st("me", None, Some("dm")), t + sec(1));
        assert_eq!(c.since(t + sec(1)), Some(t + sec(1)));
        // too long ago to belong together
        let mut c = Call::new();
        c.server(Some("g".into()), t);
        c.state(st("x", Some("g"), Some("a")), t + sec(20));
        assert_eq!(c.since(t + sec(20)), None);
    }

    #[test]
    fn a_reconnect_keeps_the_time_if_it_rejoins() {
        let t = Instant::now();
        let mut c = Call::new();
        c.ready("one".into(), t);
        c.state(st("one", Some("g"), Some("a")), t);
        c.ready("two".into(), t + sec(100));
        c.state(st("two", Some("g"), Some("a")), t + sec(105));
        assert_eq!(c.since(t + sec(200)), Some(t));
        c.ready("three".into(), t + sec(300));
        assert!(c.since(t + sec(310)).is_some());
        assert_eq!(c.since(t + sec(331)), None, "never came back");
    }

    #[test]
    fn events_are_read() {
        let one = br#"{"user_id":"1","session_id":"s","guild_id":"g","channel_id":"c","self_mute":false}"#;
        assert_eq!(states(one), [st("s", Some("g"), Some("c"))]);
        let left = br#"{"session_id":"s","guild_id":"g","channel_id":null}"#;
        assert_eq!(states(left), [st("s", Some("g"), None)]);
        let batch =
            br#"{"guild_id":"g","voice_states":[{"session_id":"s","channel_id":"c"},{"nope":1}]}"#;
        assert_eq!(states(batch), [st("s", Some("g"), Some("c"))]);
        assert!(states(b"[]").is_empty() && states(b"nope").is_empty());
    }

    #[test]
    fn clocks() {
        assert_eq!(clock(sec(7)), "0:07");
        assert_eq!(clock(sec(754)), "12:34");
        assert_eq!(clock(sec(3753)), "1:02:33");
    }
}
