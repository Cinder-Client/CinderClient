//! says out loud who joins and leaves my voice channel, with the windows voice
//!
//! cinder says who moved where, this keeps track of which channel i'm in and picks
//! what to say
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/voice_narrator.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\voice-narrator\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::data;
use cinder::plugin::host::{self, Level};
use serde_json::Value;
use std::cell::RefCell;

#[derive(Default)]
struct State {
    /// the channel i'm in
    mine: Option<String>,
    deafened: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

struct VoiceNarrator;

impl Guest for VoiceNarrator {
    fn start() -> Result<(), String> {
        // allowing it restarts the plugin
        if !host::has_permission("voice-members") {
            return Err("switch on \"See who's in voice channels\" under Permissions".into());
        }
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, data: String) {
        let d: Value = serde_json::from_str(&data).unwrap_or_default();
        match name.as_str() {
            // also right after start if discord's data was there already
            "cinder.data-ready" => {
                let mine = data::my_voice_channel()
                    .ok()
                    .flatten()
                    .map(|p| p.channel_id);
                STATE.with_borrow_mut(|s| s.mine = mine);
            }
            "cinder.voice-joined" | "cinder.voice-changed" => {
                let deaf = d["deafened"] == true;
                STATE.with_borrow_mut(|s| s.deafened = deaf);
            }
            "cinder.voice-left" => STATE.with_borrow_mut(|s| *s = State::default()),
            "cinder.voice-member-joined" => moved(&d, true),
            "cinder.voice-member-left" => moved(&d, false),
            _ => {}
        }
    }

    fn on_timer(_id: u32) {}

    fn stop() {
        host::log(Level::Info, "off");
    }
}

fn moved(d: &Value, joined: bool) {
    let channel = d["channel"]["id"].as_str().unwrap_or_default().to_string();
    let user = &d["user"];
    let line = if user["me"] == true {
        STATE.with_borrow_mut(|s| {
            if joined {
                s.mine = Some(channel.clone());
            } else if s.mine.as_deref() == Some(channel.as_str()) {
                s.mine = None;
            }
        });
        if !toggle("me") {
            return;
        }
        let name = d["channel"]["name"].as_str().unwrap_or("the channel");
        if joined {
            format!("Joined {name}")
        } else {
            format!("Left {name}")
        }
    } else {
        let (mine, deafened) = STATE.with_borrow(|s| (s.mine.clone(), s.deafened));
        let ok = Rules {
            only_mine: toggle("only-mine"),
            bots: toggle("bots"),
            quiet_deafened: toggle("quiet-deafened"),
        }
        .allow(user, &channel, mine.as_deref(), deafened);
        if !ok {
            return;
        }
        let id = if joined { "joined" } else { "left" };
        let fallback = if joined {
            "{name} joined"
        } else {
            "{name} left"
        };
        let template: String = host::setting_get(id)
            .and_then(|v| serde_json::from_str(&v).ok())
            .filter(|t: &String| !t.trim().is_empty())
            .unwrap_or_else(|| fallback.into());
        fill(&template, d)
    };
    let volume = number("volume", 80.0).clamp(0.0, 100.0) as u8;
    let speed = number("speed", 1.0).clamp(-10.0, 10.0) as i8;
    if let Err(e) = host::speak(&line, speed, volume) {
        host::log(Level::Warn, &e);
    }
}

struct Rules {
    only_mine: bool,
    bots: bool,
    quiet_deafened: bool,
}

impl Rules {
    fn allow(&self, user: &Value, channel: &str, mine: Option<&str>, deafened: bool) -> bool {
        if user["bot"] == true && !self.bots {
            return false;
        }
        if deafened && self.quiet_deafened {
            return false;
        }
        !self.only_mine || mine == Some(channel)
    }
}

fn name_of(user: &Value) -> &str {
    user["name"]
        .as_str()
        .filter(|n| !n.trim().is_empty())
        .or(user["username"].as_str())
        .unwrap_or("Someone")
}

fn fill(template: &str, d: &Value) -> String {
    template
        .replace("{name}", name_of(&d["user"]))
        .replace(
            "{channel}",
            d["channel"]["name"].as_str().unwrap_or_default(),
        )
        .replace("{server}", d["server"]["name"].as_str().unwrap_or_default())
}

fn toggle(id: &str) -> bool {
    host::setting_get(id).as_deref() == Some("true")
}

fn number(id: &str, or: f64) -> f64 {
    host::setting_get(id)
        .and_then(|v| v.parse().ok())
        .unwrap_or(or)
}

export!(VoiceNarrator);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_who_to_announce() {
        let r = Rules {
            only_mine: true,
            bots: false,
            quiet_deafened: true,
        };
        let ann = json!({"name": "Ann", "bot": false});
        let bot = json!({"name": "Music", "bot": true});
        assert!(r.allow(&ann, "12", Some("12"), false));
        assert!(!r.allow(&ann, "13", Some("12"), false), "another channel");
        assert!(!r.allow(&ann, "12", None, false), "not in voice");
        assert!(!r.allow(&bot, "12", Some("12"), false));
        assert!(!r.allow(&ann, "12", Some("12"), true), "deafened");
        let everywhere = Rules {
            only_mine: false,
            bots: true,
            quiet_deafened: false,
        };
        assert!(everywhere.allow(&bot, "13", None, true));
    }

    #[test]
    fn fills_the_words_in() {
        let d = json!({"user": {"name": "", "username": "ann"}, "channel": {"name": "Lounge"},
            "server": {"name": "One"}});
        assert_eq!(
            fill("{name} joined {channel} in {server}", &d),
            "ann joined Lounge in One"
        );
    }
}
