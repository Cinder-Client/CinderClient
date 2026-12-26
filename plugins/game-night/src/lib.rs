//! tells me when a few friends are in one voice channel together, and lists where
//! friends are in voice on its page
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/game_night.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\game-night\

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

const NOW: u32 = 1;

#[derive(Debug, Default, Clone)]
struct Channel {
    server_id: String,
    server: String,
    name: String,
    /// friend id -> name
    friends: BTreeMap<String, String>,
}

#[derive(Default)]
struct Brain {
    channels: HashMap<String, Channel>,
    /// channel id -> when i was last told
    told: HashMap<String, u64>,
    mine: Option<String>,
}

/// what to tell: (channel id, server id, "Ann, Bob and Cy", "Lounge (Server)")
type Call = (String, String, String, String);

impl Brain {
    fn joined(&mut self, channel: &str, ch: Channel, id: &str, name: &str) {
        let c = self.channels.entry(channel.to_string()).or_insert(ch);
        c.friends.insert(id.to_string(), name.to_string());
    }

    fn left(&mut self, channel: &str, id: &str) {
        if let Some(c) = self.channels.get_mut(channel) {
            c.friends.remove(id);
            if c.friends.is_empty() {
                self.channels.remove(channel);
            }
        }
    }

    /// a friend just joined `channel`: is it time to say so
    fn check(
        &mut self,
        channel: &str,
        at_least: usize,
        quiet_ms: u64,
        busy: bool,
        now: u64,
    ) -> Option<Call> {
        if busy || self.mine.as_deref() == Some(channel) {
            return None;
        }
        let c = self.channels.get(channel)?;
        // only as it gets there, not for every one after
        if c.friends.len() != at_least {
            return None;
        }
        if self
            .told
            .get(channel)
            .is_some_and(|&t| now.saturating_sub(t) < quiet_ms)
        {
            return None;
        }
        self.told.insert(channel.to_string(), now);
        let names: Vec<&str> = c.friends.values().map(String::as_str).collect();
        let place = if c.server.is_empty() {
            c.name.clone()
        } else {
            format!("{} ({})", c.name, c.server)
        };
        Some((
            channel.to_string(),
            c.server_id.clone(),
            list(&names),
            place,
        ))
    }

    fn rows(&self) -> Vec<Row> {
        let mut chans: Vec<&Channel> = self
            .channels
            .values()
            .filter(|c| !c.friends.is_empty())
            .collect();
        chans.sort_by(|a, b| {
            b.friends
                .len()
                .cmp(&a.friends.len())
                .then(a.name.cmp(&b.name))
        });
        chans
            .iter()
            .map(|c| {
                let names: Vec<&str> = c.friends.values().map(String::as_str).collect();
                Row {
                    text: if c.server.is_empty() {
                        c.name.clone()
                    } else {
                        format!("{} · {}", c.name, c.server)
                    },
                    detail: list(&names),
                }
            })
            .collect()
    }
}

/// "Ann", "Ann and Bob", "Ann, Bob and Cy", "Ann, Bob and 4 more"
fn list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [a] => a.to_string(),
        [rest @ .., last] if rest.len() <= 3 => format!("{} and {last}", rest.join(", ")),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

thread_local! {
    static BRAIN: RefCell<Brain> = RefCell::default();
}

struct GameNight;

impl Guest for GameNight {
    fn start() -> Result<(), String> {
        if !host::has_permission("voice-members") {
            return Err("switch on \"See who's in voice channels\" under Permissions".into());
        }
        if !host::has_permission("friends") {
            return Err("switch on \"See your friends\" under Permissions".into());
        }
        if data::ready() {
            snapshot();
        }
        show();
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, data: String) {
        let d: Value = serde_json::from_str(&data).unwrap_or_default();
        let user = &d["user"];
        let channel = d["channel"]["id"].as_str().unwrap_or_default();
        let id = user["id"].as_str().unwrap_or_default();
        match name.as_str() {
            "cinder.data-ready" => snapshot(),
            "cinder.voice-member-joined" if user["me"] == true => {
                BRAIN.with_borrow_mut(|b| b.mine = Some(channel.to_string()));
            }
            "cinder.voice-member-left" if user["me"] == true => {
                BRAIN.with_borrow_mut(|b| {
                    if b.mine.as_deref() == Some(channel) {
                        b.mine = None;
                    }
                });
            }
            "cinder.voice-member-joined" if d["friend"] == true => {
                let ch = Channel {
                    server_id: d["server"]["id"].as_str().unwrap_or_default().into(),
                    server: d["server"]["name"].as_str().unwrap_or_default().into(),
                    name: d["channel"]["name"]
                        .as_str()
                        .unwrap_or("a voice channel")
                        .into(),
                    friends: BTreeMap::new(),
                };
                let who = name_of(user);
                let at_least = number("at-least", 3.0).clamp(2.0, 8.0) as usize;
                let quiet = number("quiet", 30.0).clamp(10.0, 180.0) as u64 * 60_000;
                let busy = flag("only-free", true) && in_voice();
                let call = BRAIN.with_borrow_mut(|b| {
                    b.joined(channel, ch, id, &who);
                    b.check(channel, at_least, quiet, busy, host::now_ms())
                });
                if let Some(call) = call {
                    tell(call);
                }
            }
            "cinder.voice-member-left" => {
                BRAIN.with_borrow_mut(|b| b.left(channel, id));
            }
            _ => {}
        }
        show();
    }

    fn on_timer(_id: u32) {}

    fn stop() {
        host::log(Level::Info, "off");
    }
}

fn in_voice() -> bool {
    BRAIN.with_borrow(|b| b.mine.is_some()) || data::my_voice_channel().ok().flatten().is_some()
}

/// who's in voice already, without telling: those were there before cinder looked
fn snapshot() {
    if !host::has_permission("servers") {
        return;
    }
    let friends: HashSet<String> = data::friends()
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.person.id)
        .collect();
    let now = host::now_ms();
    let mut brain = Brain::default();
    for s in data::servers().unwrap_or_default() {
        let names: HashMap<String, String> = data::channels(&s.id)
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.id, c.name))
            .collect();
        for m in data::voice_members(&s.id).unwrap_or_default() {
            if m.person.me {
                brain.mine = Some(m.channel_id.clone());
            }
            if !friends.contains(&m.person.id) {
                continue;
            }
            let ch = Channel {
                server_id: s.id.clone(),
                server: s.name.clone(),
                name: names
                    .get(&m.channel_id)
                    .cloned()
                    .unwrap_or_else(|| "a voice channel".into()),
                friends: BTreeMap::new(),
            };
            let who = if m.person.name.is_empty() {
                m.person.username.clone()
            } else {
                m.person.name.clone()
            };
            brain.joined(&m.channel_id, ch, &m.person.id, &who);
        }
    }
    let at_least = number("at-least", 3.0).clamp(2.0, 8.0) as usize;
    BRAIN.with_borrow_mut(|b| {
        for (id, c) in &brain.channels {
            if c.friends.len() >= at_least {
                brain.told.insert(id.clone(), now);
            }
        }
        // keep what was told before
        brain.told.extend(b.told.drain());
        *b = brain;
    });
}

fn tell((channel, server, who, place): Call) {
    let text = format!("{who} are in {place}");
    let title = "Friends are hanging out";
    let sent = if setting("how").as_deref() == Some("card") {
        host::show_notice(title, &text, NoticeKind::Info)
    } else if server.is_empty() {
        host::notify(title, &text)
    } else {
        host::notify_link(
            title,
            &text,
            &format!("discord://-/channels/{server}/{channel}"),
        )
    };
    if let Err(e) = sent {
        host::log(Level::Warn, &e);
    }
    if flag("say", false) {
        let _ = host::speak(&text, 0, 80);
    }
}

fn show() {
    let rows = BRAIN.with_borrow(|b| b.rows());
    let _ = page::set_section(
        NOW,
        &Section {
            title: "Friends in voice now".into(),
            empty: if host::has_permission("servers") {
                "No friends in a voice channel right now.".into()
            } else {
                "No friends in a voice channel since Discord started. Allow \"See your servers\" to see who was there already."
                    .into()
            },
            rows,
            button: None,
        },
    );
}

fn name_of(user: &Value) -> String {
    [&user["name"], &user["username"]]
        .iter()
        .filter_map(|n| n.as_str())
        .find(|n| !n.is_empty())
        .unwrap_or("A friend")
        .to_string()
}

fn setting(id: &str) -> Option<String> {
    host::setting_get(id).and_then(|v| serde_json::from_str(&v).ok())
}

fn flag(id: &str, or: bool) -> bool {
    host::setting_get(id).map_or(or, |v| v == "true")
}

fn number(id: &str, or: f64) -> f64 {
    host::setting_get(id)
        .and_then(|v| v.parse().ok())
        .unwrap_or(or)
}

export!(GameNight);

#[cfg(test)]
mod tests {
    use super::*;

    fn lounge() -> Channel {
        Channel {
            server_id: "9".into(),
            server: "One".into(),
            name: "Lounge".into(),
            friends: BTreeMap::new(),
        }
    }

    #[test]
    fn names_read_well() {
        assert_eq!(list(&["Ann"]), "Ann");
        assert_eq!(list(&["Ann", "Bob"]), "Ann and Bob");
        assert_eq!(list(&["Ann", "Bob", "Cy"]), "Ann, Bob and Cy");
        assert_eq!(list(&["A", "B", "C", "D"]), "A, B, C and D");
        assert_eq!(list(&["A", "B", "C", "D", "E", "F"]), "A, B and 4 more");
    }

    #[test]
    fn tells_once_as_the_third_friend_joins() {
        let mut b = Brain::default();
        let q = 30 * 60_000;
        b.joined("12", lounge(), "1", "Ann");
        assert_eq!(b.check("12", 3, q, false, 0), None);
        b.joined("12", lounge(), "2", "Bob");
        assert_eq!(b.check("12", 3, q, false, 0), None);
        b.joined("12", lounge(), "3", "Cy");
        let call = b.check("12", 3, q, false, 0).unwrap();
        assert_eq!(
            (call.2.as_str(), call.3.as_str()),
            ("Ann, Bob and Cy", "Lounge (One)")
        );
        b.joined("12", lounge(), "4", "Di");
        assert_eq!(b.check("12", 3, q, false, 0), None, "already said");
        // they drift off and back before the quiet time is up
        b.left("12", "4");
        b.left("12", "3");
        b.joined("12", lounge(), "3", "Cy");
        assert_eq!(b.check("12", 3, q, false, 1000), None);
        b.left("12", "3");
        b.joined("12", lounge(), "3", "Cy");
        assert!(b.check("12", 3, q, false, q + 1).is_some());
        assert_eq!(b.rows()[0].detail, "Ann, Bob and Cy");
        for id in ["1", "2", "3"] {
            b.left("12", id);
        }
        assert!(b.rows().is_empty());
    }

    #[test]
    fn not_while_busy_or_already_there() {
        let mut b = Brain::default();
        b.joined("12", lounge(), "1", "Ann");
        b.joined("12", lounge(), "2", "Bob");
        assert_eq!(b.check("12", 2, 1, true, 0), None, "in a call");
        b.told.clear();
        b.mine = Some("12".into());
        assert_eq!(b.check("12", 2, 1, false, 0), None, "i'm in it");
        b.mine = None;
        assert!(b.check("12", 2, 1, false, 0).is_some());
    }
}
