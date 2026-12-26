//! a history of my voice calls: where, who was there, how long. shown on its page in
//! cinder, kept in its storage on this pc
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/voice_log.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\voice-log\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::data;
use cinder::plugin::host::{self, Level};
use cinder::plugin::page::{self, Row, Section};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;

const CALLS: &str = "calls";
/// storage takes 64 KiB a value
const MAX_SAVED: usize = 60_000;
const MAX_NAMES: usize = 15;
const REFRESH: u32 = 1;
const RECENT: u32 = 1;
const WEEK: u32 = 2;
const DAY_MS: u64 = 86_400_000;

#[derive(Debug, Clone, PartialEq)]
struct Call {
    /// start, ms since the epoch
    at: u64,
    secs: u64,
    place: String,
    people: Vec<String>,
}

impl Call {
    fn to_json(&self) -> Value {
        json!({"at": self.at, "secs": self.secs, "where": self.place, "people": self.people})
    }

    fn from_json(v: &Value) -> Option<Call> {
        Some(Call {
            at: v["at"].as_u64()?,
            secs: v["secs"].as_u64()?,
            place: v["where"].as_str()?.to_string(),
            people: v["people"]
                .as_array()?
                .iter()
                .filter_map(|p| p.as_str().map(String::from))
                .collect(),
        })
    }
}

/// the call i'm in
#[derive(Debug, Clone)]
struct Live {
    channel: Option<String>,
    place: String,
    start: u64,
    /// id -> name, everyone seen in it
    people: BTreeMap<String, String>,
}

#[derive(Default)]
struct State {
    live: Option<Live>,
    /// newest first
    calls: Vec<Call>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

struct VoiceLog;

impl Guest for VoiceLog {
    fn start() -> Result<(), String> {
        if !host::has_permission("voice-members") {
            return Err("switch on \"See who's in voice channels\" under Permissions".into());
        }
        let calls = load(host::storage_get(CALLS).as_deref().unwrap_or("[]"));
        STATE.with_borrow_mut(|s| s.calls = calls);
        host::set_timer(REFRESH, 60_000, true)?;
        show();
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, data: String) {
        let d: Value = serde_json::from_str(&data).unwrap_or_default();
        let now = host::now_ms();
        match name.as_str() {
            "cinder.voice-joined" => {
                let since = d["since"].as_u64().filter(|&s| s <= now).unwrap_or(now);
                if STATE.with_borrow(|s| s.live.is_none()) {
                    begin(where_i_am(), since);
                }
            }
            "cinder.data-ready" => {
                let unnamed =
                    STATE.with_borrow(|s| s.live.as_ref().is_some_and(|l| l.channel.is_none()));
                if unnamed {
                    let start = STATE.with_borrow(|s| s.live.as_ref().map_or(now, |l| l.start));
                    begin(where_i_am(), start);
                }
            }
            "cinder.voice-member-joined" => joined(&d, now),
            "cinder.voice-left" => {
                finish(now);
            }
            "cinder.page-click" if d["id"] == RECENT => {
                STATE.with_borrow_mut(|s| s.calls.clear());
                host::storage_delete(CALLS);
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

/// the server voice channel i'm in: (channel id, "Lounge · Server"), none for a dm call
fn where_i_am() -> Option<(String, String)> {
    let p = data::my_voice_channel().ok().flatten()?;
    let name = p.channel_name.unwrap_or_else(|| "a voice channel".into());
    let place = match p.server_name {
        Some(s) => format!("{name} · {s}"),
        None => name,
    };
    Some((p.channel_id, place))
}

/// a call starts (or the channel got known): who's there already comes from discord's data
fn begin(at: Option<(String, String)>, start: u64) {
    let bots = flag("bots", false);
    let mut people = BTreeMap::new();
    if let Some((channel, _)) = &at {
        let server = data::my_voice_channel()
            .ok()
            .flatten()
            .and_then(|p| p.server_id);
        if let Some(server) = server {
            for m in data::voice_members(&server).unwrap_or_default() {
                if &m.channel_id == channel && !m.person.me && (bots || !m.person.bot) {
                    people.insert(m.person.id, m.person.name);
                }
            }
        }
    }
    let (channel, place) = match at {
        Some((c, p)) => (Some(c), p),
        None => (None, "A call".to_string()),
    };
    STATE.with_borrow_mut(|s| {
        // the same call getting its channel keeps who was seen
        if let Some(l) = &s.live {
            for (id, name) in &l.people {
                people.entry(id.clone()).or_insert(name.clone());
            }
        }
        s.live = Some(Live {
            channel,
            place,
            start,
            people,
        });
    });
}

fn joined(d: &Value, now: u64) {
    let channel = d["channel"]["id"].as_str().unwrap_or_default().to_string();
    let user = &d["user"];
    if user["me"] == true {
        let moved = STATE.with_borrow(|s| {
            s.live
                .as_ref()
                .is_none_or(|l| l.channel.as_deref() != Some(channel.as_str()))
        });
        if moved {
            let had = STATE.with_borrow(|s| s.live.as_ref().is_some_and(|l| l.channel.is_some()));
            if had {
                finish(now);
            }
            let server = d["server"]["name"].as_str().unwrap_or_default();
            let name = d["channel"]["name"].as_str().unwrap_or("a voice channel");
            let place = if server.is_empty() {
                name.to_string()
            } else {
                format!("{name} · {server}")
            };
            let start = STATE.with_borrow(|s| {
                s.live
                    .as_ref()
                    .filter(|l| l.channel.is_none())
                    .map_or(now, |l| l.start)
            });
            begin(Some((channel, place)), start);
        }
        return;
    }
    if user["bot"] == true && !flag("bots", false) {
        return;
    }
    let (id, name) = (
        user["id"].as_str().unwrap_or_default().to_string(),
        user["name"].as_str().unwrap_or("someone").to_string(),
    );
    STATE.with_borrow_mut(|s| {
        if let Some(l) = s
            .live
            .as_mut()
            .filter(|l| l.channel.as_deref() == Some(channel.as_str()))
        {
            l.people.entry(id).or_insert(name);
        }
    });
}

fn finish(now: u64) {
    let Some(l) = STATE.with_borrow_mut(|s| s.live.take()) else {
        return;
    };
    let secs = now.saturating_sub(l.start) / 1000;
    if secs < number("shortest", 30.0) as u64 {
        return;
    }
    let mut people: Vec<String> = l.people.into_values().collect();
    people.sort_by_key(|p| p.to_lowercase());
    people.truncate(MAX_NAMES);
    let call = Call {
        at: l.start,
        secs,
        place: l.place,
        people,
    };
    let keep = number("keep", 100.0).clamp(10.0, 150.0) as usize;
    let saved = STATE.with_borrow_mut(|s| {
        s.calls.insert(0, call);
        s.calls.truncate(keep);
        save(&mut s.calls)
    });
    if let Err(e) = host::storage_set(CALLS, &saved) {
        host::log(Level::Warn, &format!("can't save the history: {e}"));
    }
}

fn load(s: &str) -> Vec<Call> {
    serde_json::from_str::<Vec<Value>>(s)
        .unwrap_or_default()
        .iter()
        .filter_map(Call::from_json)
        .collect()
}

/// as json, dropping the oldest until it fits
fn save(calls: &mut Vec<Call>) -> String {
    loop {
        let s = Value::Array(calls.iter().map(Call::to_json).collect()).to_string();
        if s.len() <= MAX_SAVED || calls.is_empty() {
            return s;
        }
        calls.pop();
    }
}

// showing

/// "1 h 12 min", "12 min", "45 s"
fn length(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs / 60),
        _ if secs % 3600 < 60 => format!("{} h", secs / 3600),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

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

/// "Today 21:04", "Yesterday 09:30", "Mon 21:04", "21 Dec 21:04"
fn when(ms: u64, now: u64, offset_min: i32) -> String {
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

/// "with Ann, Bob and Cy", "with Ann, Bob +3", "on my own"
fn with(people: &[String]) -> String {
    match people {
        [] => "on my own".into(),
        [a] => format!("with {a}"),
        [a, b] => format!("with {a} and {b}"),
        [a, b, c] => format!("with {a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("with {a}, {b} +{}", rest.len()),
    }
}

/// totals for the last 7 days: lines for the week card
fn week(calls: &[Call], now: u64) -> Vec<Row> {
    let recent: Vec<&Call> = calls
        .iter()
        .filter(|c| now.saturating_sub(c.at) < 7 * DAY_MS)
        .collect();
    if recent.is_empty() {
        return Vec::new();
    }
    let total: u64 = recent.iter().map(|c| c.secs).sum();
    let mut rows = vec![Row {
        text: format!(
            "{} in {} call{}",
            length(total),
            recent.len(),
            if recent.len() == 1 { "" } else { "s" }
        ),
        detail: "in the last 7 days".into(),
    }];
    let mut by_person: BTreeMap<&str, u64> = BTreeMap::new();
    for c in &recent {
        for p in &c.people {
            *by_person.entry(p.as_str()).or_default() += c.secs;
        }
    }
    let mut top: Vec<(&str, u64)> = by_person.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    for (name, secs) in top.into_iter().take(3) {
        rows.push(Row {
            text: format!("{name}: {}", length(secs)),
            detail: "time together".into(),
        });
    }
    rows
}

fn show() {
    let now = host::now_ms();
    let offset = host::utc_offset();
    let (live, calls) = STATE.with_borrow(|s| (s.live.clone(), s.calls.clone()));
    let mut rows = Vec::new();
    if let Some(l) = &live {
        let people: Vec<String> = l.people.values().cloned().collect();
        rows.push(Row {
            text: format!("Now: {} — {}", l.place, with(&people)),
            detail: format!("since {}", when(l.start, now, offset)),
        });
    }
    rows.extend(calls.iter().take(200 - rows.len()).map(|c| Row {
        text: format!("{} — {}", c.place, with(&c.people)),
        detail: format!("{} · {}", when(c.at, now, offset), length(c.secs)),
    }));
    let recent = Section {
        title: "Recent calls".into(),
        empty: "No calls yet. Join a voice channel and it shows up here once you leave.".into(),
        button: (!calls.is_empty()).then(|| "Clear history".to_string()),
        rows,
    };
    let _ = page::set_section(RECENT, &recent);
    let week = Section {
        title: "This week".into(),
        empty: "No calls in the last 7 days.".into(),
        rows: week(&calls, now),
        button: None,
    };
    let _ = page::set_section(WEEK, &week);
}

fn flag(id: &str, or: bool) -> bool {
    host::setting_get(id).map_or(or, |v| v == "true")
}

fn number(id: &str, or: f64) -> f64 {
    host::setting_get(id)
        .and_then(|v| v.parse().ok())
        .unwrap_or(or)
}

export!(VoiceLog);

#[cfg(test)]
mod tests {
    use super::*;

    fn call(at: u64, secs: u64, people: &[&str]) -> Call {
        Call {
            at,
            secs,
            place: "Lounge · One".into(),
            people: people.iter().map(|p| p.to_string()).collect(),
        }
    }

    #[test]
    fn lengths_days_and_people() {
        assert_eq!(length(45), "45 s");
        assert_eq!(length(720), "12 min");
        assert_eq!(length(3600), "1 h");
        assert_eq!(length(4320), "1 h 12 min");
        // 2026-12-26 21:04 utc
        let now = 1_798_319_040_000;
        assert_eq!(when(now, now, 0), "Today 21:04");
        assert_eq!(when(now - DAY_MS, now, 0), "Yesterday 21:04");
        assert_eq!(when(now - 2 * DAY_MS, now, 0), "Thu 21:04");
        assert_eq!(when(now - 10 * DAY_MS, now, 0), "16 Dec 21:04");
        assert_eq!(
            when(now, now, 180),
            "Today 00:04",
            "already the next day here"
        );
        assert_eq!(when(now - 3_600_000, now, 180), "Yesterday 23:04");
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(with(&[]), "on my own");
        let names: Vec<String> = ["Ann", "Bob", "Cy", "Di"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(with(&names[..3]), "with Ann, Bob and Cy");
        assert_eq!(with(&names), "with Ann, Bob +2");
    }

    #[test]
    fn history_round_trips_and_fits() {
        let calls = vec![call(5, 60, &["Ann"]), call(1, 30, &[])];
        let mut c = calls.clone();
        assert_eq!(load(&save(&mut c)), calls);
        assert!(load("not json").is_empty());
        let mut many: Vec<Call> = (0..2000)
            .map(|i| call(i, 60, &["Somebody Long", "Another One"]))
            .collect();
        let s = save(&mut many);
        assert!(s.len() <= MAX_SAVED && !many.is_empty());
    }

    #[test]
    fn the_week_adds_up() {
        let now = 30 * DAY_MS;
        let calls = vec![
            call(now - 1000, 3600, &["Ann", "Bob"]),
            call(now - DAY_MS, 1800, &["Ann"]),
            call(now - 8 * DAY_MS, 9000, &["Cy"]),
        ];
        let rows = week(&calls, now);
        assert_eq!(rows[0].text, "1 h 30 min in 2 calls");
        assert_eq!(rows[1].text, "Ann: 1 h 30 min");
        assert_eq!(rows[2].text, "Bob: 1 h");
        assert_eq!(rows.len(), 3, "cy was last week");
        assert!(week(&[], now).is_empty());
    }
}
