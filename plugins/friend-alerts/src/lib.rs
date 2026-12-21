//! a notification when a friend comes online, goes offline or joins a voice channel
//!
//! cinder says when it happens, this only picks the ones to show
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/friend_alerts.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\friend-alerts\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::host::{self, Level};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;

/// a bad connection goes on and off a lot, the same thing isn't said twice in this time
const QUIET_MS: u64 = 2 * 60 * 1000;

thread_local! {
    /// when i last said what about who
    static SAID: RefCell<HashMap<(String, &'static str), u64>> = RefCell::default();
}

struct FriendAlerts;

impl Guest for FriendAlerts {
    fn start() -> Result<(), String> {
        // allowing it restarts the plugin
        if !host::has_permission("friends") {
            return Err("switch on \"See your friends\" under Permissions".into());
        }
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, data: String) {
        let data: Value = serde_json::from_str(&data).unwrap_or_default();
        match name.as_str() {
            "cinder.friend-status" => status(&data),
            "cinder.voice-member-joined" if data["friend"] == true => {
                let channel = data["channel"]["name"].as_str().unwrap_or_default();
                let server = data["server"]["name"].as_str().unwrap_or_default();
                let text = match (channel, server) {
                    ("", "") => "joined a voice channel".into(),
                    ("", s) => format!("joined a voice channel in {s}"),
                    (c, "") => format!("joined {c}"),
                    (c, s) => format!("joined {c} in {s}"),
                };
                alert(&data["user"], "voice", &text);
            }
            _ => {}
        }
    }

    fn on_timer(_id: u32) {}

    fn stop() {
        host::log(Level::Info, "off");
    }
}

fn status(data: &Value) {
    // idle and do not disturb count as online
    match (data["before"].as_str(), data["status"].as_str()) {
        (Some("offline"), Some("offline")) => {}
        (Some("offline"), Some(_)) => alert(&data["user"], "online", "is online"),
        (_, Some("offline")) => alert(&data["user"], "offline", "went offline"),
        _ => {}
    }
}

/// `what` = the setting for it too
fn alert(user: &Value, what: &'static str, text: &str) {
    if host::setting_get(what).as_deref() != Some("true") {
        return;
    }
    let id = user["id"].as_str().unwrap_or_default().to_string();
    let now = host::now_ms();
    let before = SAID.with_borrow_mut(|s| s.insert((id, what), now));
    if before.is_some_and(|t| now.saturating_sub(t) < QUIET_MS) {
        return;
    }
    let name = user["name"].as_str().filter(|n| !n.is_empty());
    if let Err(e) = host::notify(name.unwrap_or("A friend"), text) {
        host::log(Level::Warn, &e);
    }
}

export!(FriendAlerts);
