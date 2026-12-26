//! which friends are online now, and a timeline of what they did: online, offline,
//! idle, dnd, voice. shown on its page in cinder, kept in its storage on this pc
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/friend_activity.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\friend-activity\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::data::{self, Status};
use cinder::plugin::host::{self, Level};
use cinder::plugin::page::{self, Row, Section};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;

const FEED: &str = "feed";
const MAX_SAVED: usize = 60_000;
/// a bad connection goes on and off a lot, the same thing twice in this time is one
const QUIET_MS: u64 = 2 * 60 * 1000;
const NOW: u32 = 1;
const TIMELINE: u32 = 2;
const REFRESH: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    at: u64,
    id: String,
    who: String,
    what: String,
}

impl Entry {
    fn to_json(&self) -> Value {
        json!({"at": self.at, "id": self.id, "who": self.who, "what": self.what})
    }

    fn from_json(v: &Value) -> Option<Entry> {
        Some(Entry {
            at: v["at"].as_u64()?,
            id: v["id"].as_str().unwrap_or_default().to_string(),
            who: v["who"].as_str()?.to_string(),
            what: v["what"].as_str()?.to_string(),
        })
    }
}

#[derive(Default)]
struct State {
    /// newest first
    feed: Vec<Entry>,
    /// friend id -> (channel id, "Lounge · Server")
    voice: HashMap<String, (String, String)>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

struct FriendActivity;

impl Guest for FriendActivity {
    fn start() -> Result<(), String> {
        if !host::has_permission("friends") {
            return Err("switch on \"See your friends\" under Permissions".into());
        }
        let feed = load(host::storage_get(FEED).as_deref().unwrap_or("[]"));
        STATE.with_borrow_mut(|s| s.feed = feed);
        host::set_timer(REFRESH, 60_000, true)?;
        show();
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, data: String) {
        let d: Value = serde_json::from_str(&data).unwrap_or_default();
        let now = host::now_ms();
        match name.as_str() {
            "cinder.friend-status" => {
                let what = change(d["before"].as_str(), d["status"].as_str());
                if let Some((kind, what)) = what {
                    if flag(kind, kind == "online") {
                        add(&d["user"], what, now);
                    }
                }
            }
            "cinder.voice-member-joined" if d["friend"] == true => {
                let id = d["user"]["id"].as_str().unwrap_or_default().to_string();
                let place = place(&d);
                let channel = d["channel"]["id"].as_str().unwrap_or_default().to_string();
                STATE.with_borrow_mut(|s| s.voice.insert(id, (channel, place.clone())));
                if flag("voice", true) {
                    add(&d["user"], format!("joined {place}"), now);
                }
            }
            "cinder.voice-member-left" if d["friend"] == true => {
                let id = d["user"]["id"].as_str().unwrap_or_default();
                let channel = d["channel"]["id"].as_str().unwrap_or_default();
                // moving is a left then a joined, the joined has already put the new one
                let gone = STATE.with_borrow_mut(|s| {
                    let here = s.voice.get(id).is_some_and(|(c, _)| c == channel);
                    if here {
                        s.voice.remove(id);
                    }
                    here
                });
                if gone && flag("voice", true) {
                    add(&d["user"], "left voice".into(), now);
                }
            }
            "cinder.page-click" if d["id"] == TIMELINE => {
                STATE.with_borrow_mut(|s| s.feed.clear());
                host::storage_delete(FEED);
            }
            _ => {}
        }
        show();
    }

    fn on_timer(_id: u32) {
        show();
    }

    fn stop() {
        host::log(Level::Info, "off");
    }
}

/// (the setting it's under, what to say) for a status change
fn change(before: Option<&str>, now: Option<&str>) -> Option<(&'static str, String)> {
    let said = match (before?, now?) {
        (a, b) if a == b => return None,
        ("offline", _) => ("online", "came online"),
        (_, "offline") => ("online", "went offline"),
        (_, "idle") => ("statuses", "went idle"),
        (_, "dnd") => ("statuses", "went on Do Not Disturb"),
        (_, "online") => ("statuses", "is back online"),
        _ => return None,
    };
    Some((said.0, said.1.to_string()))
}

fn place(d: &Value) -> String {
    let channel = d["channel"]["name"].as_str().filter(|c| !c.is_empty());
    let server = d["server"]["name"].as_str().filter(|s| !s.is_empty());
    match (channel, server) {
        (Some(c), Some(s)) => format!("{c} · {s}"),
        (Some(c), None) => c.to_string(),
        (None, Some(s)) => format!("a voice channel in {s}"),
        (None, None) => "a voice channel".into(),
    }
}

fn name_of(user: &Value) -> String {
    [&user["name"], &user["username"]]
        .iter()
        .filter_map(|n| n.as_str())
        .find(|n| !n.is_empty())
        .unwrap_or("A friend")
        .to_string()
}

/// the "only these friends" list, lowercased. empty = everyone
fn only() -> Vec<String> {
    host::setting_get("only")
        .and_then(|v| serde_json::from_str::<String>(&v).ok().or(Some(v)))
        .unwrap_or_default()
        .split(',')
        .map(|n| n.trim().trim_start_matches('@').to_lowercase())
        .filter(|n| !n.is_empty())
        .collect()
}

fn wanted(only: &[String], name: &str, username: &str) -> bool {
    only.is_empty()
        || only
            .iter()
            .any(|o| *o == name.to_lowercase() || *o == username.to_lowercase())
}

fn add(user: &Value, what: String, now: u64) {
    let username = user["username"].as_str().unwrap_or_default();
    let who = name_of(user);
    if !wanted(&only(), &who, username) {
        return;
    }
    let entry = Entry {
        at: now,
        id: user["id"].as_str().unwrap_or_default().to_string(),
        who,
        what,
    };
    let keep = number("keep", 100.0).clamp(20.0, 200.0) as usize;
    let saved =
        STATE.with_borrow_mut(|s| push(&mut s.feed, entry, keep).then(|| save(&mut s.feed)));
    if let Some(saved) = saved {
        if let Err(e) = host::storage_set(FEED, &saved) {
            host::log(Level::Warn, &format!("can't save the timeline: {e}"));
        }
    }
}

/// false if it's the same as one a moment ago
fn push(feed: &mut Vec<Entry>, e: Entry, keep: usize) -> bool {
    let again = feed
        .iter()
        .take_while(|o| e.at.saturating_sub(o.at) < QUIET_MS)
        .any(|o| o.id == e.id && o.what == e.what);
    if again {
        return false;
    }
    feed.insert(0, e);
    feed.truncate(keep);
    true
}

fn load(s: &str) -> Vec<Entry> {
    serde_json::from_str::<Vec<Value>>(s)
        .unwrap_or_default()
        .iter()
        .filter_map(Entry::from_json)
        .collect()
}

fn save(feed: &mut Vec<Entry>) -> String {
    loop {
        let s = Value::Array(feed.iter().map(Entry::to_json).collect()).to_string();
        if s.len() <= MAX_SAVED || feed.is_empty() {
            return s;
        }
        feed.pop();
    }
}

// showing

/// (year, month, day) for days since 1970-01-01
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// "Just now", "5 min ago", "Today 21:04", "Yesterday 09:30", "Mon 21:04", "21 Dec 21:04"
fn when(ms: u64, now: u64, offset_min: i32) -> String {
    let ago = now.saturating_sub(ms) / 60_000;
    if ago < 1 {
        return "Just now".into();
    }
    if ago < 60 {
        return format!("{ago} min ago");
    }
    let local = |t: u64| t as i64 / 60_000 + offset_min as i64;
    let (t, n) = (local(ms), local(now));
    let (day, today) = (t.div_euclid(1440), n.div_euclid(1440));
    let clock = format!("{:02}:{:02}", t.rem_euclid(1440) / 60, t.rem_euclid(60));
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    match today - day {
        0 => format!("Today {clock}"),
        1 => format!("Yesterday {clock}"),
        2..=6 => format!("{} {clock}", DAYS[day.rem_euclid(7) as usize]),
        _ => {
            let (_, m, d) = civil(day);
            format!("{d} {} {clock}", MONTHS[m as usize - 1])
        }
    }
}

fn status_name(s: Status) -> &'static str {
    match s {
        Status::Online => "Online",
        Status::Idle => "Idle",
        Status::Dnd => "Do Not Disturb",
        Status::Offline => "Offline",
    }
}

/// who's on, online first then idle then dnd, by name
fn online_rows(
    friends: &[(String, String, String, Status)],
    voice: &HashMap<String, (String, String)>,
    only: &[String],
) -> Vec<Row> {
    let mut on: Vec<_> = friends
        .iter()
        .filter(|f| f.3 != Status::Offline && wanted(only, &f.1, &f.2))
        .collect();
    let rank = |s: Status| match s {
        Status::Online => 0,
        Status::Idle => 1,
        _ => 2,
    };
    on.sort_by_key(|f| (rank(f.3), f.1.to_lowercase()));
    on.iter()
        .map(|(id, name, _, status)| Row {
            text: name.clone(),
            detail: match voice.get(id) {
                Some((_, p)) => format!("{} · in {p}", status_name(*status)),
                None => status_name(*status).into(),
            },
        })
        .collect()
}

fn show() {
    let now = host::now_ms();
    let offset = host::utc_offset();
    let friends: Vec<(String, String, String, Status)> = data::friends()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| {
            let name = if f.person.name.is_empty() {
                f.person.username.clone()
            } else {
                f.person.name
            };
            Some((f.person.id, name, f.person.username, f.status?))
        })
        .collect();
    let (rows, feed) =
        STATE.with_borrow(|s| (online_rows(&friends, &s.voice, &only()), s.feed.clone()));
    let empty = if data::ready() {
        "No friends online right now."
    } else {
        "Waiting for Discord to load your friends."
    };
    let _ = page::set_section(
        NOW,
        &Section {
            title: format!("Online now ({})", rows.len()),
            empty: empty.into(),
            rows,
            button: None,
        },
    );
    let _ = page::set_section(
        TIMELINE,
        &Section {
            title: "Recent activity".into(),
            empty: "Nothing yet. What friends do while Discord is open shows up here.".into(),
            rows: feed
                .iter()
                .take(200)
                .map(|e| Row {
                    text: format!("{} {}", e.who, e.what),
                    detail: when(e.at, now, offset),
                })
                .collect(),
            button: (!feed.is_empty()).then(|| "Clear".to_string()),
        },
    );
}

fn flag(id: &str, or: bool) -> bool {
    host::setting_get(id).map_or(or, |v| v == "true")
}

fn number(id: &str, or: f64) -> f64 {
    host::setting_get(id)
        .and_then(|v| v.parse().ok())
        .unwrap_or(or)
}

export!(FriendActivity);

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(at: u64, id: &str, what: &str) -> Entry {
        Entry {
            at,
            id: id.into(),
            who: format!("friend {id}"),
            what: what.into(),
        }
    }

    #[test]
    fn status_changes_read_right() {
        let c = |a, b| change(Some(a), Some(b));
        assert_eq!(
            c("offline", "online"),
            Some(("online", "came online".into()))
        );
        assert_eq!(c("offline", "dnd"), Some(("online", "came online".into())));
        assert_eq!(
            c("idle", "offline"),
            Some(("online", "went offline".into()))
        );
        assert_eq!(c("online", "idle"), Some(("statuses", "went idle".into())));
        assert_eq!(
            c("idle", "online"),
            Some(("statuses", "is back online".into()))
        );
        assert_eq!(c("online", "online"), None);
        assert_eq!(change(None, Some("online")), None);
    }

    #[test]
    fn the_timeline_skips_flapping_and_fits() {
        let mut feed = Vec::new();
        assert!(push(&mut feed, entry(0, "1", "came online"), 100));
        assert!(push(&mut feed, entry(1000, "1", "went offline"), 100));
        assert!(
            !push(&mut feed, entry(2000, "1", "came online"), 100),
            "a moment ago"
        );
        assert!(
            push(&mut feed, entry(2000, "2", "came online"), 100),
            "someone else"
        );
        assert!(push(
            &mut feed,
            entry(QUIET_MS + 10, "1", "came online"),
            100
        ));
        assert!(push(&mut feed, entry(QUIET_MS + 20, "3", "x"), 3));
        assert_eq!(feed.len(), 3);
        let mut f = feed.clone();
        assert_eq!(load(&save(&mut f)), feed);
        let mut many: Vec<Entry> = (0..3000)
            .map(|i| entry(i, "12345678901234567", "joined Lounge · Server"))
            .collect();
        assert!(save(&mut many).len() <= MAX_SAVED);
    }

    #[test]
    fn who_is_on() {
        let f =
            |id: &str, name: &str, s| (id.to_string(), name.to_string(), name.to_lowercase(), s);
        let friends = vec![
            f("1", "Zed", Status::Online),
            f("2", "bob", Status::Idle),
            f("3", "Ann", Status::Online),
            f("4", "Cy", Status::Offline),
            f("5", "Di", Status::Dnd),
        ];
        let mut voice = HashMap::new();
        voice.insert(
            "3".to_string(),
            ("12".to_string(), "Lounge · One".to_string()),
        );
        let rows = online_rows(&friends, &voice, &[]);
        let names: Vec<&str> = rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(names, ["Ann", "Zed", "bob", "Di"]);
        assert_eq!(rows[0].detail, "Online · in Lounge · One");
        assert_eq!(rows[3].detail, "Do Not Disturb");
        let only = vec!["zed".to_string()];
        assert_eq!(online_rows(&friends, &voice, &only).len(), 1);
        assert!(wanted(&["ann".into()], "Ann", "annie"));
        assert!(wanted(&["annie".into()], "Ann", "annie"));
    }

    #[test]
    fn times() {
        let now = 1_798_319_040_000;
        assert_eq!(when(now - 10_000, now, 0), "Just now");
        assert_eq!(when(now - 5 * 60_000, now, 0), "5 min ago");
        assert_eq!(when(now - 3 * 3_600_000, now, 0), "Today 18:04");
        assert_eq!(when(now - 86_400_000, now, 0), "Yesterday 21:04");
    }
}
