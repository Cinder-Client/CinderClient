//! a short summary when i'm back at the pc after locking it or stepping away: who came
//! online, which friends are in voice, how many mentions and dms. counts and names only,
//! no message text
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/welcome_back.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\welcome-back\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::data;
use cinder::plugin::host::{self, Level, NoticeKind};
use cinder::plugin::page::{self, Row, Section};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

const TICK: u32 = 1;
const EVERY_MS: u32 = 5_000;
/// input this recent means someone's at it
const BACK_SECS: u32 = 10;
const CARD: u32 = 1;
const MAX_FROM: usize = 20;

#[derive(Debug, Default, Clone, PartialEq)]
struct Away {
    since: u64,
    /// id -> name, the ones still online
    came_online: BTreeMap<String, String>,
    mentions: u32,
    dms: u32,
    /// who the mentions and dms were from, first first
    from: Vec<String>,
}

#[derive(Default)]
struct Brain {
    away: Option<Away>,
    /// friend id -> (channel id, name, "Lounge (Server)")
    voice: HashMap<String, (String, String, String)>,
}

impl Brain {
    /// looks every few seconds: some(away) the moment someone's back after being away
    fn tick(&mut self, locked: bool, idle_secs: u32, idle_min: u32, now: u64) -> Option<Away> {
        match &self.away {
            None => {
                let idle = idle_min > 0 && idle_secs >= idle_min * 60;
                if locked || idle {
                    self.away = Some(Away {
                        since: now.saturating_sub(idle_secs as u64 * 1000),
                        ..Away::default()
                    });
                }
                None
            }
            Some(_) if !locked && idle_secs < BACK_SECS => self.away.take(),
            Some(_) => None,
        }
    }

    fn status(&mut self, id: &str, name: &str, before: &str, now: &str) {
        let Some(a) = self.away.as_mut() else { return };
        match (before, now) {
            ("offline", n) if n != "offline" => {
                a.came_online.insert(id.into(), name.into());
            }
            (_, "offline") => {
                a.came_online.remove(id);
            }
            _ => {}
        }
    }

    fn message(&mut self, author: &str, dm: bool, mention: bool) {
        let Some(a) = self.away.as_mut() else { return };
        if dm {
            a.dms += 1;
        } else if mention {
            a.mentions += 1;
        } else {
            return;
        }
        if !a.from.iter().any(|f| f == author) && a.from.len() < MAX_FROM {
            a.from.push(author.into());
        }
    }

    /// friends in voice: (names, "Lounge (Server)" if they're all in one place)
    fn in_voice(&self) -> (Vec<String>, Option<String>) {
        let mut names: Vec<String> = self.voice.values().map(|v| v.1.clone()).collect();
        names.sort_by_key(|n| n.to_lowercase());
        let places: HashSet<&str> = self.voice.values().map(|v| v.0.as_str()).collect();
        let place = (places.len() == 1)
            .then(|| self.voice.values().next().map(|v| v.2.clone()))
            .flatten();
        (names, place)
    }
}

/// "1 h 12 min", "12 min"
fn length(ms: u64) -> String {
    let min = ms / 60_000;
    match min {
        0..=59 => format!("{} min", min.max(1)),
        _ if min.is_multiple_of(60) => format!("{} h", min / 60),
        _ => format!("{} h {} min", min / 60, min % 60),
    }
}

/// "Ann", "Ann and Bob", "Ann, Bob and Cy", "Ann, Bob and 4 more"
fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] if rest.len() <= 2 => format!("{} and {last}", rest.join(", ")),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

fn plural(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

struct Summary {
    /// for the notification
    text: String,
    /// for the card
    rows: Vec<Row>,
    /// false = nothing happened
    news: bool,
}

fn summary(a: &Away, voice: (Vec<String>, Option<String>), now: u64) -> Summary {
    let mut text = vec![format!("Away for {}.", length(now.saturating_sub(a.since)))];
    let mut rows = vec![Row {
        text: format!("Away for {}", length(now.saturating_sub(a.since))),
        detail: String::new(),
    }];
    let online: Vec<String> = a.came_online.values().cloned().collect();
    if !online.is_empty() {
        text.push(format!("{} came online.", list(&online)));
        rows.push(Row {
            text: format!("Came online: {}", online.join(", ")),
            detail: String::new(),
        });
    }
    let (names, place) = voice;
    if !names.is_empty() {
        let verb = if names.len() == 1 { "is" } else { "are" };
        let place = place.unwrap_or_else(|| "voice".into());
        text.push(format!("{} {verb} in {place}.", list(&names)));
        rows.push(Row {
            text: format!("In voice now: {}", names.join(", ")),
            detail: place,
        });
    }
    let got: Vec<String> = [
        (a.mentions > 0).then(|| plural(a.mentions, "mention", "mentions")),
        (a.dms > 0).then(|| plural(a.dms, "DM", "DMs")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !got.is_empty() {
        let got = got.join(" and ");
        text.push(format!("{got}, from {}.", list(&a.from)));
        rows.push(Row {
            text: got,
            detail: format!("from {}", list(&a.from)),
        });
    }
    let news = rows.len() > 1;
    if !news {
        text.push("Nothing new.".into());
    }
    Summary {
        text: text.join(" "),
        rows,
        news,
    }
}

thread_local! {
    static BRAIN: RefCell<Brain> = RefCell::default();
}

struct WelcomeBack;

impl Guest for WelcomeBack {
    fn start() -> Result<(), String> {
        if !host::has_permission("friends") && !host::has_permission("messages") {
            return Err(
                "switch on \"See your friends\" or \"Read new messages\" under Permissions".into(),
            );
        }
        if data::ready() {
            snapshot();
        }
        let _ = page::set_section(CARD, &card(Vec::new()));
        host::set_timer(TICK, EVERY_MS, true)?;
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, data: String) {
        let d: Value = serde_json::from_str(&data).unwrap_or_default();
        let user = &d["user"];
        let id = user["id"].as_str().unwrap_or_default();
        match name.as_str() {
            "cinder.data-ready" => snapshot(),
            "cinder.friend-status" => {
                let (before, now) = (
                    d["before"].as_str().unwrap_or_default(),
                    d["status"].as_str().unwrap_or_default(),
                );
                BRAIN.with_borrow_mut(|b| b.status(id, &name_of(user), before, now));
            }
            "cinder.voice-member-joined" if d["friend"] == true => {
                let place = place(d["channel"]["name"].as_str(), d["server"]["name"].as_str());
                let channel = d["channel"]["id"].as_str().unwrap_or_default().to_string();
                BRAIN.with_borrow_mut(|b| {
                    b.voice.insert(id.into(), (channel, name_of(user), place))
                });
            }
            "cinder.voice-member-left" => {
                let channel = d["channel"]["id"].as_str().unwrap_or_default();
                BRAIN.with_borrow_mut(|b| {
                    if b.voice.get(id).is_some_and(|v| v.0 == channel) {
                        b.voice.remove(id);
                    }
                });
            }
            "cinder.message" => {
                let author = &d["author"];
                if author["me"] == true || author["bot"] == true {
                    return;
                }
                let kind = d["channel"]["kind"].as_str().unwrap_or_default();
                let dm = matches!(kind, "dm" | "group-dm");
                let mention = d["mentions-me"] == true || d["reply-to-me"] == true;
                BRAIN.with_borrow_mut(|b| b.message(&name_of(author), dm, mention));
            }
            _ => {}
        }
    }

    fn on_timer(_id: u32) {
        let locked = flag("locked", true) && host::screen_locked();
        let idle_min = number("idle", 10.0).clamp(0.0, 60.0) as u32;
        let now = host::now_ms();
        let Some(away) =
            BRAIN.with_borrow_mut(|b| b.tick(locked, host::idle_seconds(), idle_min, now))
        else {
            return;
        };
        let at_least = number("at-least", 5.0).clamp(1.0, 60.0) as u64 * 60_000;
        if now.saturating_sub(away.since) < at_least {
            return;
        }
        let s = summary(&away, BRAIN.with_borrow(|b| b.in_voice()), now);
        let _ = page::set_section(CARD, &card(s.rows));
        if !s.news && flag("skip-empty", true) {
            return;
        }
        let shown = if text("how") == "card" {
            host::show_notice("Welcome back", &s.text, NoticeKind::Info)
        } else {
            host::notify("Welcome back", &s.text)
        };
        if let Err(e) = shown {
            host::log(Level::Warn, &e);
        }
    }

    fn stop() {
        host::log(Level::Info, "off");
    }
}

fn card(rows: Vec<Row>) -> Section {
    Section {
        title: "Last time you were away".into(),
        empty:
            "Nothing yet. Lock the PC or step away for a while, and this fills in when you're back."
                .into(),
        rows,
        button: None,
    }
}

/// friends in voice already, from discord's data. needs "servers"
fn snapshot() {
    if !host::has_permission("servers") || !host::has_permission("friends") {
        return;
    }
    let friends: HashSet<String> = data::friends()
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.person.id)
        .collect();
    let mut voice = HashMap::new();
    for s in data::servers().unwrap_or_default() {
        let members = data::voice_members(&s.id).unwrap_or_default();
        if !members.iter().any(|m| friends.contains(&m.person.id)) {
            continue;
        }
        let names: HashMap<String, String> = data::channels(&s.id)
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.id, c.name))
            .collect();
        for m in members
            .into_iter()
            .filter(|m| friends.contains(&m.person.id))
        {
            let who = if m.person.name.is_empty() {
                m.person.username
            } else {
                m.person.name
            };
            let place = place(names.get(&m.channel_id).map(String::as_str), Some(&s.name));
            voice.insert(m.person.id, (m.channel_id, who, place));
        }
    }
    BRAIN.with_borrow_mut(|b| b.voice = voice);
}

fn place(channel: Option<&str>, server: Option<&str>) -> String {
    let channel = channel
        .filter(|c| !c.is_empty())
        .unwrap_or("a voice channel");
    match server.filter(|s| !s.is_empty()) {
        Some(s) => format!("{channel} ({s})"),
        None => channel.to_string(),
    }
}

fn name_of(user: &Value) -> String {
    [&user["name"], &user["username"]]
        .iter()
        .filter_map(|n| n.as_str())
        .find(|n| !n.is_empty())
        .unwrap_or("someone")
        .to_string()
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

export!(WelcomeBack);

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    #[test]
    fn away_starts_and_ends() {
        let mut b = Brain::default();
        assert_eq!(b.tick(false, 30, 10, 0), None);
        assert!(b.away.is_none(), "still here");
        assert_eq!(b.tick(false, 600, 10, 20 * MIN), None);
        assert_eq!(
            b.away.as_ref().unwrap().since,
            10 * MIN,
            "from the last input"
        );
        assert_eq!(b.tick(false, 900, 10, 25 * MIN), None);
        let a = b.tick(false, 2, 10, 30 * MIN).unwrap();
        assert_eq!(a.since, 10 * MIN);
        assert!(b.away.is_none());
        // locked: away at once, back only once unlocked and touched
        assert_eq!(b.tick(true, 0, 0, 40 * MIN), None);
        assert_eq!(b.tick(true, 0, 0, 50 * MIN), None, "typing the pin");
        assert!(b.tick(false, 0, 0, 51 * MIN).is_some());
        // idle check off and not locked: never away
        assert_eq!(b.tick(false, 99_999, 0, 60 * MIN), None);
        assert!(b.away.is_none());
    }

    #[test]
    fn what_happened_meanwhile() {
        let mut b = Brain::default();
        b.status("1", "Ann", "offline", "online");
        assert!(b.away.is_none(), "not away, nothing kept");
        b.tick(true, 0, 0, 0);
        b.status("1", "Ann", "offline", "online");
        b.status("2", "Bob", "offline", "idle");
        b.status("3", "Cy", "offline", "online");
        b.status("3", "Cy", "online", "offline");
        b.message("Zed", false, true);
        b.message("Zed", false, true);
        b.message("Ann", true, false);
        b.message("Noise", false, false);
        b.voice.insert(
            "1".into(),
            ("12".into(), "Ann".into(), "Lounge (One)".into()),
        );
        b.voice.insert(
            "2".into(),
            ("12".into(), "Bob".into(), "Lounge (One)".into()),
        );
        let a = b.tick(false, 0, 0, 72 * MIN).unwrap();
        let s = summary(&a, b.in_voice(), 72 * MIN);
        assert!(s.news);
        assert_eq!(
            s.text,
            "Away for 1 h 12 min. Ann and Bob came online. Ann and Bob are in Lounge (One). \
             2 mentions and 1 DM, from Zed and Ann."
        );
        assert_eq!(s.rows.len(), 4);
        b.voice
            .insert("4".into(), ("13".into(), "Di".into(), "Den (Two)".into()));
        assert_eq!(
            b.in_voice(),
            (vec!["Ann".into(), "Bob".into(), "Di".into()], None)
        );
        let quiet = summary(&Away::default(), (Vec::new(), None), 5 * MIN);
        assert!(!quiet.news);
        assert_eq!(quiet.text, "Away for 5 min. Nothing new.");
    }

    #[test]
    fn words() {
        assert_eq!(length(30_000), "1 min");
        assert_eq!(length(120 * MIN), "2 h");
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(list(&n(&["A", "B", "C"])), "A, B and C");
        assert_eq!(list(&n(&["A", "B", "C", "D", "E"])), "A, B and 3 more");
        assert_eq!(plural(1, "DM", "DMs"), "1 DM");
    }
}
