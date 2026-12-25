//! notifications from the people, channels and servers picked in its settings, even on
//! do not disturb. cinder hands over each new message, this picks the ones to show
//!
//! what a message says only goes into the notification, never into the log
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/custom_notifications.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\custom-notifications\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::host::{self, Level};
use serde_json::Value;

/// windows cuts it around here anyway
const MAX_TEXT: usize = 300;

struct CustomNotifications;

impl Guest for CustomNotifications {
    fn start() -> Result<(), String> {
        // allowing it restarts the plugin
        if !host::has_permission("messages") {
            return Err("switch on \"Read new messages\" under Permissions".into());
        }
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, data: String) {
        if name != "cinder.message" {
            return;
        }
        let m: Value = serde_json::from_str(&data).unwrap_or_default();
        if !wanted(&m, &Picks::load()) {
            return;
        }
        let link = format!(
            "discord://-/channels/{}/{}/{}",
            m["server"]["id"].as_str().unwrap_or("@me"),
            m["channel"]["id"].as_str().unwrap_or_default(),
            m["id"].as_str().unwrap_or_default()
        );
        if let Err(e) = host::notify_link(&title(&m), &body(&m, toggle("show-text")), &link) {
            host::log(Level::Warn, &e);
        }
    }

    fn on_timer(_id: u32) {}

    fn stop() {
        host::log(Level::Info, "off");
    }
}

/// what the settings pick, lists lowercased
#[derive(Default)]
struct Picks {
    dnd_only: bool,
    people: Vec<String>,
    channels: Vec<String>,
    servers: Vec<String>,
    keywords: Vec<String>,
    mentions: bool,
    dms: bool,
}

impl Picks {
    fn load() -> Picks {
        Picks {
            dnd_only: toggle("dnd-only"),
            people: words("people"),
            channels: words("channels"),
            servers: words("servers"),
            keywords: words("keywords"),
            mentions: toggle("mentions"),
            dms: toggle("dms"),
        }
    }
}

fn toggle(id: &str) -> bool {
    host::setting_get(id).as_deref() == Some("true")
}

fn words(id: &str) -> Vec<String> {
    let text: String = host::setting_get(id)
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    split(&text)
}

fn split(text: &str) -> Vec<String> {
    text.split([',', '\n', ';'])
        .map(|w| w.trim().trim_start_matches('@').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

fn wanted(m: &Value, p: &Picks) -> bool {
    let author = &m["author"];
    // mine, already on screen, or sent with @silent
    if author["me"] == true || m["seen"] == true || m["silent"] == true {
        return false;
    }
    if p.dnd_only && m["my-status"] != "dnd" {
        return false;
    }
    let low = |v: &Value| v.as_str().unwrap_or_default().to_lowercase();
    let person = [
        low(&author["id"]),
        low(&author["username"]),
        low(&author["name"]),
    ];
    let dm = m["server"].is_null();
    let text = low(&m["text"]);
    p.people.iter().any(|w| person.contains(w))
        || p.channels.contains(&low(&m["channel"]["id"]))
        || (!dm && p.servers.contains(&low(&m["server"]["id"])))
        || (p.dms && dm)
        || (p.mentions && (m["mentions-me"] == true || m["reply-to-me"] == true))
        || p.keywords.iter().any(|k| text.contains(k.as_str()))
}

fn title(m: &Value) -> String {
    let who = m["author"]["name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .or(m["author"]["username"].as_str())
        .unwrap_or("Someone");
    let channel = m["channel"]["name"].as_str().unwrap_or_default();
    match (m["server"]["name"].as_str(), m["channel"]["kind"].as_str()) {
        (Some(s), _) if !channel.is_empty() && !s.is_empty() => format!("{who} (#{channel}, {s})"),
        (Some(_), _) if !channel.is_empty() => format!("{who} (#{channel})"),
        (None, Some("group-dm")) if !channel.is_empty() => format!("{who} ({channel})"),
        _ => who.to_string(),
    }
}

fn body(m: &Value, show_text: bool) -> String {
    let files = m["attachments"].as_u64().unwrap_or(0);
    let text = m["text"].as_str().unwrap_or_default().trim();
    if show_text && !text.is_empty() {
        let mut t: String = text.chars().take(MAX_TEXT).collect();
        if t.len() < text.len() {
            t.push('\u{2026}');
        }
        return t;
    }
    match files {
        0 => "sent a message".into(),
        1 => "sent a file".into(),
        n => format!("sent {n} files"),
    }
}

export!(CustomNotifications);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg() -> Value {
        json!({"id": "3", "server": {"id": "1", "name": "One"},
            "channel": {"id": "11", "name": "general", "kind": "text"},
            "author": {"id": "101", "name": "Ann", "username": "ann", "me": false},
            "text": "Server is DOWN", "attachments": 0, "mentions-me": false,
            "reply-to-me": false, "silent": false, "seen": false, "my-status": "dnd"})
    }

    #[test]
    fn picks_what_matters() {
        let none = Picks {
            dnd_only: true,
            ..Picks::default()
        };
        assert!(!wanted(&msg(), &none));
        let people = Picks {
            people: split("@Ann, 999"),
            ..Picks::default()
        };
        assert!(
            wanted(&msg(), &people),
            "by username, @ and capitals don't matter"
        );
        let keyword = Picks {
            keywords: split("down"),
            dnd_only: true,
            ..Picks::default()
        };
        assert!(wanted(&msg(), &keyword));
        let mut online = msg();
        online["my-status"] = json!("online");
        assert!(!wanted(&online, &keyword), "only on do not disturb");
        assert!(wanted(
            &online,
            &Picks {
                dnd_only: false,
                ..keyword
            }
        ));
        let server = Picks {
            servers: split("1"),
            ..Picks::default()
        };
        assert!(wanted(&msg(), &server));
        let mut seen = msg();
        seen["seen"] = json!(true);
        assert!(!wanted(&seen, &server), "already on screen");
        let mut dm = msg();
        dm["server"] = Value::Null;
        assert!(wanted(
            &dm,
            &Picks {
                dms: true,
                ..Picks::default()
            }
        ));
        assert!(!wanted(&dm, &server));
        let mut mention = msg();
        mention["mentions-me"] = json!(true);
        assert!(wanted(
            &mention,
            &Picks {
                mentions: true,
                ..Picks::default()
            }
        ));
    }

    #[test]
    fn says_who_where_and_what() {
        assert_eq!(title(&msg()), "Ann (#general, One)");
        let mut dm = msg();
        dm["server"] = Value::Null;
        dm["channel"] = json!({"id": "9", "name": "Ann", "kind": "dm"});
        assert_eq!(title(&dm), "Ann");
        assert_eq!(body(&msg(), true), "Server is DOWN");
        assert_eq!(body(&msg(), false), "sent a message");
        let mut long = msg();
        long["text"] = json!("é".repeat(400));
        assert_eq!(body(&long, true).chars().count(), MAX_TEXT + 1);
    }
}
