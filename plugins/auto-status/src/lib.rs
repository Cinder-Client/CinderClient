//! switches to do not disturb (or idle, invisible) by itself while a game or video is
//! fullscreen, an app from the list is open, at set hours or in a voice channel, and back
//! to what it was once that's over
//!
//! looks every 5 s. a status changed by hand in between wins: it's left alone then
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/auto_status.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\auto-status\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::host::{self, Level, NoticeKind};
use cinder::plugin::{data, discord};
use std::cell::RefCell;

const TICK: u32 = 1;
const EVERY_MS: u32 = 5_000;
/// discord takes a moment to say the new status
const SETTLE_MS: u64 = 15_000;
/// after a failed switch
const RETRY_MS: u64 = 60_000;
const HELD: &str = "held";

/// a switch this plugin made and still owns
#[derive(Debug, Clone, PartialEq)]
struct Held {
    before: String,
    to: String,
    at: u64,
}

impl Held {
    fn save(&self) -> String {
        format!("{} {}", self.before, self.to)
    }

    fn load(s: &str) -> Option<Held> {
        let (before, to) = s.split_once(' ')?;
        [before, to].iter().all(|s| is_status(s)).then(|| Held {
            before: before.into(),
            to: to.into(),
            at: 0,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Nothing,
    Switch { to: String, why: String },
    Back { to: String },
}

#[derive(Default)]
struct Brain {
    held: Option<Held>,
}

impl Brain {
    /// `why` = the reason to be switched right now, `now` = discord's status
    fn step(
        &mut self,
        why: Option<String>,
        now: &str,
        target: &str,
        back: bool,
        ms: u64,
    ) -> Action {
        if now == "unknown" {
            return Action::Nothing;
        }
        let settled = |h: &Held| ms.saturating_sub(h.at) >= SETTLE_MS;
        match (why, self.held.clone()) {
            (Some(why), None) => {
                if now == target {
                    return Action::Nothing;
                }
                self.held = Some(Held {
                    before: now.into(),
                    to: target.into(),
                    at: ms,
                });
                Action::Switch {
                    to: target.into(),
                    why,
                }
            }
            (Some(_), Some(h)) => {
                // changed by hand while held: theirs now
                if now != h.to && settled(&h) {
                    self.held = None;
                }
                Action::Nothing
            }
            (None, Some(h)) => {
                if !settled(&h) {
                    return Action::Nothing;
                }
                self.held = None;
                if back && now == h.to && h.before != h.to {
                    Action::Back { to: h.before }
                } else {
                    Action::Nothing
                }
            }
            (None, None) => Action::Nothing,
        }
    }
}

fn is_status(s: &str) -> bool {
    matches!(s, "online" | "idle" | "dnd" | "invisible")
}

fn status_name(s: &str) -> &'static str {
    match s {
        "dnd" => "Do Not Disturb",
        "idle" => "Idle",
        "invisible" => "Invisible",
        _ => "Online",
    }
}

/// "23:00" or "7:30" -> minutes since midnight
fn parse_time(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && s.trim().len() >= 4).then_some(h * 60 + m)
}

/// from == until is never, from > until goes past midnight
fn in_hours(now: u32, from: u32, until: u32) -> bool {
    if from <= until {
        (from..until).contains(&now)
    } else {
        now >= from || now < until
    }
}

fn app_names(s: &str) -> Vec<String> {
    s.split([',', ';', '\n'])
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect()
}

#[derive(Default)]
struct State {
    brain: Brain,
    in_call: bool,
    /// no switching before this (ms)
    wait_until: u64,
    /// each problem gets one notice
    told: Vec<&'static str>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

struct AutoStatus;

impl Guest for AutoStatus {
    fn start() -> Result<(), String> {
        // allowing it restarts the plugin
        if !host::has_permission("status") {
            return Err("switch on \"Change your status\" under Permissions".into());
        }
        // a switch from before a restart still gets undone
        let held = host::storage_get(HELD).and_then(|s| Held::load(&s));
        STATE.with_borrow_mut(|s| s.brain.held = held);
        host::set_timer(TICK, EVERY_MS, true)?;
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, _data: String) {
        match name.as_str() {
            "cinder.voice-joined" => STATE.with_borrow_mut(|s| s.in_call = true),
            "cinder.voice-left" => STATE.with_borrow_mut(|s| s.in_call = false),
            _ => {}
        }
        tick();
    }

    fn on_timer(_id: u32) {
        tick();
    }

    fn stop() {
        host::log(Level::Info, "off");
    }
}

fn tell_once(what: &'static str, title: &str, text: &str) {
    let first = STATE.with_borrow_mut(|s| {
        let first = !s.told.contains(&what);
        if first {
            s.told.push(what);
        }
        first
    });
    if first {
        let _ = host::show_notice(title, text, NoticeKind::Warning);
    }
}

/// the first thing that wants the status switched right now
fn reason(in_call: bool) -> Option<String> {
    if flag("fullscreen", true) && host::fullscreen_app() {
        return Some("something is fullscreen".into());
    }
    let apps = app_names(&text("apps"));
    if !apps.is_empty() {
        match host::apps_running(&apps) {
            Ok(open) => {
                if let Some(app) = open.first() {
                    return Some(format!("{app} is open"));
                }
            }
            Err(e) => tell_once("apps", "Can't check for apps", &e),
        }
    }
    if flag("hours", false) {
        match (parse_time(&text("from")), parse_time(&text("until"))) {
            (Some(from), Some(until)) => {
                let local = (host::now_ms() / 60_000) as i64 + host::utc_offset() as i64;
                if in_hours(local.rem_euclid(1440) as u32, from, until) {
                    return Some(format!("it's {} to {}", text("from"), text("until")));
                }
            }
            _ => tell_once(
                "hours",
                "Set hours are off",
                "From and Until need 24-hour times like 23:00.",
            ),
        }
    }
    if flag("in-call", false) && in_call {
        return Some("you're in a voice channel".into());
    }
    None
}

fn tick() {
    let now_ms = host::now_ms();
    let (in_call, wait) = STATE.with_borrow(|s| (s.in_call, s.wait_until));
    if now_ms < wait {
        return;
    }
    let why = reason(in_call);
    let Ok(now) = data::my_status() else { return };
    let target = text("status");
    let target = if is_status(&target) && target != "online" {
        target
    } else {
        "dnd".to_string()
    };
    let back = flag("back", true);
    let action = STATE.with_borrow_mut(|s| s.brain.step(why, &now, &target, back, now_ms));
    let (to, title, body) = match &action {
        Action::Nothing => {
            sync_storage();
            return;
        }
        Action::Switch { to, why } => (
            to.clone(),
            format!("{} on", status_name(to)),
            format!(
                "Because {why}.{}",
                if back {
                    format!(" Back to {} when that's over.", status_name(&now))
                } else {
                    String::new()
                }
            ),
        ),
        Action::Back { to } => (
            to.clone(),
            format!("Back to {}", status_name(to)),
            String::new(),
        ),
    };
    match discord::set_status(&to) {
        Ok(()) => {
            host::log(Level::Info, &format!("switched to {to}"));
            if flag("notice", true) {
                let _ = host::show_notice(&title, &body, NoticeKind::Info);
            }
        }
        Err(e) => {
            host::log(Level::Warn, &format!("can't switch to {to}: {e}"));
            STATE.with_borrow_mut(|s| {
                // try again later from where it was
                s.brain.held = match &action {
                    Action::Back { to } => Some(Held {
                        before: to.clone(),
                        to: now.clone(),
                        at: 0,
                    }),
                    _ => None,
                };
                s.wait_until = now_ms + RETRY_MS;
            });
            tell_once("switch", "Can't change your status", &e);
        }
    }
    sync_storage();
}

fn sync_storage() {
    match STATE.with_borrow(|s| s.brain.held.as_ref().map(Held::save)) {
        Some(h) if host::storage_get(HELD).as_deref() != Some(h.as_str()) => {
            let _ = host::storage_set(HELD, &h);
        }
        None if host::storage_get(HELD).is_some() => host::storage_delete(HELD),
        _ => {}
    }
}

fn text(id: &str) -> String {
    host::setting_get(id)
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

fn flag(id: &str, or: bool) -> bool {
    host::setting_get(id).map_or(or, |v| v == "true")
}

export!(AutoStatus);

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Option<String> {
        Some(v.into())
    }

    #[test]
    fn switches_and_comes_back() {
        let mut b = Brain::default();
        let a = b.step(s("game"), "online", "dnd", true, 1_000);
        assert_eq!(
            a,
            Action::Switch {
                to: "dnd".into(),
                why: "game".into()
            }
        );
        // discord hasn't said yet, nothing again
        assert_eq!(
            b.step(s("game"), "online", "dnd", true, 6_000),
            Action::Nothing
        );
        assert_eq!(
            b.step(s("game"), "dnd", "dnd", true, 30_000),
            Action::Nothing
        );
        assert_eq!(
            b.step(None, "dnd", "dnd", true, 40_000),
            Action::Back {
                to: "online".into()
            }
        );
        assert_eq!(b.held, None);
        assert_eq!(b.step(None, "online", "dnd", true, 45_000), Action::Nothing);
    }

    #[test]
    fn a_status_changed_by_hand_wins() {
        let mut b = Brain::default();
        b.step(s("game"), "online", "dnd", true, 0);
        // picked idle by hand while held
        assert_eq!(
            b.step(s("game"), "idle", "dnd", true, 20_000),
            Action::Nothing
        );
        assert_eq!(b.held, None);
        assert_eq!(b.step(None, "idle", "dnd", true, 30_000), Action::Nothing);

        // already dnd: not mine to undo
        let mut b = Brain::default();
        assert_eq!(b.step(s("game"), "dnd", "dnd", true, 0), Action::Nothing);
        assert_eq!(b.step(None, "dnd", "dnd", true, 30_000), Action::Nothing);

        // switching back is off
        let mut b = Brain::default();
        b.step(s("game"), "online", "dnd", false, 0);
        assert_eq!(b.step(None, "dnd", "dnd", false, 30_000), Action::Nothing);

        // unknown status: wait
        let mut b = Brain::default();
        assert_eq!(
            b.step(s("game"), "unknown", "dnd", true, 0),
            Action::Nothing
        );
        assert_eq!(b.held, None);
    }

    #[test]
    fn times_hours_and_apps() {
        assert_eq!(parse_time("23:00"), Some(1380));
        assert_eq!(parse_time(" 7:30 "), Some(450));
        for bad in ["24:00", "7", "7:60", "ab:cd", "", ":5"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
        assert!(in_hours(1400, 1380, 480));
        assert!(in_hours(100, 1380, 480));
        assert!(!in_hours(600, 1380, 480));
        assert!(in_hours(600, 540, 1020));
        assert!(!in_hours(1020, 540, 1020));
        assert!(!in_hours(600, 600, 600));
        assert_eq!(
            app_names(" obs64.exe, zoom ;\n,"),
            vec!["obs64.exe", "zoom"]
        );
        assert_eq!(
            Held::load(
                &Held {
                    before: "idle".into(),
                    to: "dnd".into(),
                    at: 5
                }
                .save()
            ),
            Some(Held {
                before: "idle".into(),
                to: "dnd".into(),
                at: 0
            })
        );
        assert_eq!(Held::load("busy dnd"), None);
        assert_eq!(status_name("dnd"), "Do Not Disturb");
    }
}
