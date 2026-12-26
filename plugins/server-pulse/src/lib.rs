//! which servers and channels are busiest today, and the busiest hour. counts messages as
//! they come in while discord is open, never keeps what they say. starts over at local
//! midnight
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/server_pulse.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\server-pulse\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::host::{self, Level};
use cinder::plugin::page::{self, Row, Section};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;

const TODAY: &str = "today";
const TICK: u32 = 1;
const EVERY_MS: u32 = 10_000;
/// saved every this many ticks, if anything changed
const SAVE_EVERY: u32 = 6;
const MAX_SERVERS: usize = 200;
const MAX_CHANNELS: usize = 400;
const DMS: &str = "@dms";
const TOTAL: u32 = 1;
const SERVERS: u32 = 2;
const CHANNELS: u32 = 3;

#[derive(Debug, Clone, PartialEq)]
struct Count {
    name: String,
    /// the server, for channels
    server: String,
    n: u32,
}

#[derive(Debug, Clone, PartialEq)]
struct Day {
    /// local days since 1970-01-01
    day: i64,
    total: u32,
    hours: [u32; 24],
    servers: BTreeMap<String, Count>,
    channels: BTreeMap<String, Count>,
    /// the day before's total, if it was counted
    yesterday: Option<u32>,
}

impl Day {
    fn new(day: i64) -> Day {
        Day {
            day,
            total: 0,
            hours: [0; 24],
            servers: BTreeMap::new(),
            channels: BTreeMap::new(),
            yesterday: None,
        }
    }

    /// a new day starts over
    fn roll(&mut self, day: i64) -> bool {
        if day == self.day {
            return false;
        }
        let before = (day == self.day + 1).then_some(self.total);
        *self = Day::new(day);
        self.yesterday = before;
        true
    }

    fn add(&mut self, hour: usize, server: (&str, &str), channel: Option<(&str, &str)>) {
        self.total += 1;
        self.hours[hour % 24] += 1;
        bump(&mut self.servers, server.0, server.1, "", MAX_SERVERS);
        if let Some((id, name)) = channel {
            bump(&mut self.channels, id, name, server.1, MAX_CHANNELS);
        }
    }

    fn to_json(&self) -> String {
        let counts = |m: &BTreeMap<String, Count>| {
            m.iter()
                .map(|(id, c)| (id.clone(), json!([c.name, c.server, c.n])))
                .collect::<serde_json::Map<_, _>>()
        };
        json!({"day": self.day, "total": self.total, "hours": self.hours.to_vec(),
            "servers": counts(&self.servers), "channels": counts(&self.channels),
            "yesterday": self.yesterday})
        .to_string()
    }

    fn from_json(s: &str) -> Option<Day> {
        let v: Value = serde_json::from_str(s).ok()?;
        let counts = |v: &Value| -> BTreeMap<String, Count> {
            v.as_object()
                .map(|m| {
                    m.iter()
                        .filter_map(|(id, c)| {
                            Some((
                                id.clone(),
                                Count {
                                    name: c[0].as_str()?.into(),
                                    server: c[1].as_str()?.into(),
                                    n: c[2].as_u64()? as u32,
                                },
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut hours = [0; 24];
        for (h, n) in v["hours"].as_array()?.iter().take(24).enumerate() {
            hours[h] = n.as_u64().unwrap_or(0) as u32;
        }
        Some(Day {
            day: v["day"].as_i64()?,
            total: v["total"].as_u64()? as u32,
            hours,
            servers: counts(&v["servers"]),
            channels: counts(&v["channels"]),
            yesterday: v["yesterday"].as_u64().map(|n| n as u32),
        })
    }

    /// biggest first, then by name
    fn top(m: &BTreeMap<String, Count>, n: usize) -> Vec<&Count> {
        let mut all: Vec<&Count> = m.values().collect();
        all.sort_by(|a, b| b.n.cmp(&a.n).then(a.name.cmp(&b.name)));
        all.truncate(n);
        all
    }

    fn busiest_hour(&self) -> Option<usize> {
        let most = *self.hours.iter().max()?;
        (most > 0).then(|| self.hours.iter().position(|&n| n == most))?
    }
}

/// one more for this id. past `max` the quietest makes room
fn bump(m: &mut BTreeMap<String, Count>, id: &str, name: &str, server: &str, max: usize) {
    if let Some(c) = m.get_mut(id) {
        c.n += 1;
        c.name = name.into();
        return;
    }
    if m.len() >= max {
        let quietest = m.iter().min_by_key(|(_, c)| c.n).map(|(k, _)| k.clone());
        if let Some(k) = quietest {
            m.remove(&k);
        }
    }
    m.insert(
        id.into(),
        Count {
            name: name.into(),
            server: server.into(),
            n: 1,
        },
    );
}

/// 1234 -> "1,234"
fn thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn messages(n: u32) -> String {
    format!("{} message{}", thousands(n), if n == 1 { "" } else { "s" })
}

fn cards(d: &Day, top: usize) -> [(u32, Section); 3] {
    let mut detail = Vec::new();
    if let Some(h) = d.busiest_hour() {
        detail.push(format!("busiest hour {h:02}:00–{:02}:00", (h + 1) % 24));
    }
    if let Some(y) = d.yesterday {
        detail.push(format!("yesterday {}", thousands(y)));
    }
    let total = Section {
        title: "Today".into(),
        empty: String::new(),
        rows: vec![Row {
            text: messages(d.total),
            detail: detail.join(" · "),
        }],
        button: (d.total > 0).then(|| "Start over".to_string()),
    };
    let share = |n: u32| (n as u64 * 100 / d.total.max(1) as u64) as u32;
    let servers = Section {
        title: "Busiest servers".into(),
        empty: "No messages yet today.".into(),
        rows: Day::top(&d.servers, top)
            .into_iter()
            .map(|c| Row {
                text: c.name.clone(),
                detail: format!("{} · {}%", messages(c.n), share(c.n)),
            })
            .collect(),
        button: None,
    };
    let channels = Section {
        title: "Busiest channels".into(),
        empty: "No messages yet today.".into(),
        rows: Day::top(&d.channels, top)
            .into_iter()
            .map(|c| Row {
                text: format!("#{}", c.name),
                detail: format!("{} · {}", c.server, messages(c.n)),
            })
            .collect(),
        button: None,
    };
    [(TOTAL, total), (SERVERS, servers), (CHANNELS, channels)]
}

struct State {
    day: Day,
    shown: bool,
    saved: bool,
    ticks: u32,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State {
        day: Day::new(0),
        shown: true,
        saved: true,
        ticks: 0,
    });
}

/// (local day, hour)
fn local_now() -> (i64, usize) {
    let m = (host::now_ms() / 60_000) as i64 + host::utc_offset() as i64;
    (m.div_euclid(1440), (m.rem_euclid(1440) / 60) as usize)
}

struct ServerPulse;

impl Guest for ServerPulse {
    fn start() -> Result<(), String> {
        if !host::has_permission("messages") {
            return Err("switch on \"Read new messages\" under Permissions".into());
        }
        let (today, _) = local_now();
        let mut day = host::storage_get(TODAY)
            .and_then(|s| Day::from_json(&s))
            .unwrap_or_else(|| Day::new(today));
        day.roll(today);
        STATE.with_borrow_mut(|s| s.day = day);
        host::set_timer(TICK, EVERY_MS, true)?;
        show();
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, data: String) {
        let d: Value = serde_json::from_str(&data).unwrap_or_default();
        match name.as_str() {
            "cinder.message" => counted(&d),
            "cinder.page-click" if d["id"] == TOTAL => {
                let (today, _) = local_now();
                STATE.with_borrow_mut(|s| {
                    let yesterday = s.day.yesterday;
                    s.day = Day::new(today);
                    s.day.yesterday = yesterday;
                });
                host::storage_delete(TODAY);
                show();
            }
            _ => {}
        }
    }

    fn on_timer(_id: u32) {
        let (today, _) = local_now();
        let (show_now, save_now) = STATE.with_borrow_mut(|s| {
            if s.day.roll(today) {
                s.shown = false;
                s.saved = false;
            }
            s.ticks += 1;
            (!s.shown, !s.saved && s.ticks % SAVE_EVERY == 0)
        });
        if show_now {
            show();
        }
        if save_now {
            save();
        }
    }

    fn stop() {
        if !STATE.with_borrow(|s| s.saved) {
            save();
        }
        host::log(Level::Info, "off");
    }
}

fn counted(d: &Value) {
    let author = &d["author"];
    if (author["me"] == true && !flag("mine", true))
        || (author["bot"] == true && !flag("bots", true))
    {
        return;
    }
    let (today, hour) = local_now();
    let channel = (
        d["channel"]["id"].as_str().unwrap_or_default(),
        d["channel"]["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .unwrap_or("a channel"),
    );
    let server = &d["server"];
    let dm = server.is_null() || server["id"].as_str().is_none();
    if dm && !flag("dms", false) {
        return;
    }
    STATE.with_borrow_mut(|s| {
        s.day.roll(today);
        if dm {
            s.day.add(hour, (DMS, "Direct messages"), None);
        } else {
            let server = (
                server["id"].as_str().unwrap_or_default(),
                server["name"]
                    .as_str()
                    .filter(|n| !n.is_empty())
                    .unwrap_or("A server"),
            );
            s.day.add(hour, server, Some(channel));
        }
        s.shown = false;
        s.saved = false;
    });
}

fn show() {
    let top = number("top", 10.0).clamp(3.0, 25.0) as usize;
    let cards = STATE.with_borrow_mut(|s| {
        s.shown = true;
        cards(&s.day, top)
    });
    for (id, card) in cards {
        let _ = page::set_section(id, &card);
    }
}

fn save() {
    let json = STATE.with_borrow_mut(|s| {
        s.saved = true;
        s.day.to_json()
    });
    if let Err(e) = host::storage_set(TODAY, &json) {
        host::log(Level::Warn, &format!("can't save today's counts: {e}"));
    }
}

fn flag(id: &str, or: bool) -> bool {
    host::setting_get(id).map_or(or, |v| v == "true")
}

fn number(id: &str, or: f64) -> f64 {
    host::setting_get(id)
        .and_then(|v| v.parse().ok())
        .unwrap_or(or)
}

export!(ServerPulse);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_rank_and_round_trip() {
        let mut d = Day::new(100);
        for _ in 0..3 {
            d.add(21, ("1", "One"), Some(("11", "general")));
        }
        d.add(9, ("2", "Two"), Some(("21", "memes")));
        d.add(21, ("1", "One"), Some(("12", "art")));
        assert_eq!(d.total, 5);
        assert_eq!(d.busiest_hour(), Some(21));
        let [(_, total), (_, servers), (_, channels)] = cards(&d, 10);
        assert_eq!(total.rows[0].text, "5 messages");
        assert_eq!(total.rows[0].detail, "busiest hour 21:00–22:00");
        assert_eq!(servers.rows[0].text, "One");
        assert_eq!(servers.rows[0].detail, "4 messages · 80%");
        assert_eq!(channels.rows[0].text, "#general");
        assert_eq!(channels.rows[0].detail, "One · 3 messages");
        assert_eq!(cards(&d, 1)[2].1.rows.len(), 1);
        assert_eq!(Day::from_json(&d.to_json()), Some(d.clone()));
        assert_eq!(Day::from_json("{}"), None);
    }

    #[test]
    fn days_start_over() {
        let mut d = Day::new(100);
        d.add(1, ("1", "One"), None);
        assert!(!d.roll(100));
        assert!(d.roll(101));
        assert_eq!((d.total, d.yesterday), (0, Some(1)));
        d.roll(105);
        assert_eq!(d.yesterday, None, "not the day before");
        assert_eq!(d.busiest_hour(), None);
        assert!(cards(&d, 5)[0].1.button.is_none());
    }

    #[test]
    fn the_quietest_make_room() {
        let mut m = BTreeMap::new();
        bump(&mut m, "a", "A", "", 2);
        bump(&mut m, "a", "A", "", 2);
        bump(&mut m, "b", "B", "", 2);
        bump(&mut m, "c", "C", "", 2);
        assert!(m.contains_key("a") && m.contains_key("c") && !m.contains_key("b"));
        let mut big = Day::new(1);
        for i in 0..MAX_CHANNELS + 50 {
            big.add(
                0,
                (&format!("s{}", i % MAX_SERVERS), "A server name"),
                Some((&format!("{i:018}"), "a-long-channel-name")),
            );
        }
        assert!(big.channels.len() <= MAX_CHANNELS && big.servers.len() <= MAX_SERVERS);
        assert!(big.to_json().len() < 60_000);
    }

    #[test]
    fn numbers() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(1234), "1,234");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(messages(1), "1 message");
    }
}
