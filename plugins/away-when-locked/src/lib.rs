//! switches to idle (or invisible, dnd) when the pc gets locked or nobody touched it for
//! a while, and back to what it was once someone's at it again
//!
//! looks every 5 s. a status changed by hand in between wins: it's left alone then
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/away_when_locked.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\away-when-locked\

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

/// why to be away right now
fn reason(locked: bool, idle_secs: u32, idle_min: u32) -> Option<String> {
    if locked {
        return Some("the PC is locked".into());
    }
    if idle_min > 0 && idle_secs >= idle_min * 60 {
        return Some(format!("nobody touched the PC for {idle_min} min"));
    }
    None
}

#[derive(Default)]
struct State {
    brain: Brain,
    /// no switching before this (ms)
    wait_until: u64,
    told: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

struct AwayWhenLocked;

impl Guest for AwayWhenLocked {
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

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {
        tick();
    }

    fn stop() {
        host::log(Level::Info, "off");
    }
}

fn tick() {
    let now_ms = host::now_ms();
    if now_ms < STATE.with_borrow(|s| s.wait_until) {
        return;
    }
    let idle_min = number("idle", 10.0).clamp(0.0, 60.0) as u32;
    let locked = flag("locked", true) && host::screen_locked();
    let why = reason(locked, host::idle_seconds(), idle_min);
    let Ok(now) = data::my_status() else { return };
    let target = text("status");
    let target = if is_status(&target) && target != "online" {
        target
    } else {
        "idle".to_string()
    };
    let back = flag("back", true);
    let action = STATE.with_borrow_mut(|s| s.brain.step(why, &now, &target, back, now_ms));
    let to = match &action {
        Action::Nothing => {
            sync_storage();
            return;
        }
        Action::Switch { to, why } => {
            host::log(Level::Info, &format!("away: {why}"));
            to.clone()
        }
        Action::Back { to } => to.clone(),
    };
    match discord::set_status(&to) {
        Ok(()) => {
            host::log(Level::Info, &format!("switched to {to}"));
            // nobody's there to see the first one
            if matches!(action, Action::Back { .. }) && flag("notice", true) {
                let _ = host::show_notice(
                    &format!("Back to {}", status_name(&to)),
                    &format!("You were {} while away.", status_name(&now)),
                    NoticeKind::Info,
                );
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
            let first = STATE.with_borrow_mut(|s| !std::mem::replace(&mut s.told, true));
            if first {
                let _ = host::show_notice("Can't change your status", &e, NoticeKind::Warning);
            }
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

fn number(id: &str, or: f64) -> f64 {
    host::setting_get(id)
        .and_then(|v| v.parse().ok())
        .unwrap_or(or)
}

export!(AwayWhenLocked);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn away_reasons() {
        assert!(reason(true, 0, 10).is_some());
        assert_eq!(reason(false, 599, 10), None);
        assert_eq!(
            reason(false, 600, 10).unwrap(),
            "nobody touched the PC for 10 min"
        );
        assert_eq!(reason(false, 99_999, 0), None, "idle check off");
    }

    #[test]
    fn away_and_back() {
        let mut b = Brain::default();
        let away = || Some("the PC is locked".to_string());
        assert!(matches!(
            b.step(away(), "online", "idle", true, 0),
            Action::Switch { .. }
        ));
        assert_eq!(b.step(away(), "idle", "idle", true, 5_000), Action::Nothing);
        // back before discord settled: wait
        assert_eq!(b.step(None, "idle", "idle", true, 6_000), Action::Nothing);
        assert_eq!(
            b.step(None, "idle", "idle", true, SETTLE_MS + 1),
            Action::Back {
                to: "online".into()
            }
        );
        // set to dnd by hand while away: left alone
        let mut b = Brain::default();
        b.step(away(), "online", "idle", true, 0);
        b.step(away(), "dnd", "idle", true, SETTLE_MS + 1);
        assert_eq!(
            b.step(None, "dnd", "idle", true, SETTLE_MS + 2),
            Action::Nothing
        );
        // already idle by discord itself: nothing to undo
        let mut b = Brain::default();
        assert_eq!(b.step(away(), "idle", "idle", true, 0), Action::Nothing);
        assert_eq!(Held::load("online idle").unwrap().save(), "online idle");
    }
}
