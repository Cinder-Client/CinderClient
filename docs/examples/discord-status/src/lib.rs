//! discord's status in the top bar, from discordstatus.com
//!
//! shows web requests, a top bar button, notifications and storage together
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/discord_status.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\discord-status\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::host::{self, Level};
use cinder::plugin::top_bar::{self, Item};
use cinder::plugin::web::{self, Request};
use serde_json::Value;

const SITE: &str = "web:discordstatus.com";
const STATUS: &str = "https://discordstatus.com/api/v2/status.json";
const PAGE: &str = "https://discordstatus.com/";
/// the request, the timer and the top bar item, one of each
const ID: u32 = 1;
const EVERY_MS: u32 = 5 * 60 * 1000;

struct DiscordStatus;

impl Guest for DiscordStatus {
    fn start() -> Result<(), String> {
        // allowing it restarts the plugin
        if !host::has_permission(SITE) {
            return Err("switch on \"Connect to discordstatus.com\" under Permissions".into());
        }
        top_bar::check()?;
        host::set_timer(ID, EVERY_MS, true)?;
        ask()
    }

    fn on_event(name: String, data: String) {
        let data: Value = serde_json::from_str(&data).unwrap_or_default();
        match name.as_str() {
            "cinder.web-response" => answer(&data),
            "cinder.top-bar-click" => {
                if let Err(e) = web::open_link(PAGE) {
                    host::log(Level::Warn, &e);
                }
            }
            _ => {}
        }
    }

    fn on_timer(_id: u32) {
        if let Err(e) = ask() {
            host::log(Level::Warn, &e);
        }
    }

    fn stop() {}
}

fn ask() -> Result<(), String> {
    web::send(
        ID,
        &Request {
            method: "GET".into(),
            url: STATUS.into(),
            headers: vec![("Accept".into(), "application/json".into())],
            body: None,
        },
    )
}

fn answer(data: &Value) {
    let page: Value = data["body"]
        .as_str()
        .and_then(|b| serde_json::from_str(b).ok())
        .unwrap_or_default();
    let status = &page["status"];
    let (Some(indicator), Some(about)) =
        (status["indicator"].as_str(), status["description"].as_str())
    else {
        // offline, or the site itself is down. the next timer tries again
        let why = data["error"].as_str().unwrap_or("The answer made no sense");
        show("Discord ?", why, None);
        return;
    };
    match indicator {
        "none" => show("Discord OK", about, None),
        "minor" => show("Discord issues", about, Some("#f0b232")),
        _ => show("Discord issues", about, Some("#da373c")),
    }
    let before = host::storage_get("indicator");
    if before.as_deref() != Some(indicator) {
        let _ = host::storage_set("indicator", indicator);
        let wanted = host::setting_get("notify").as_deref() == Some("true");
        // nothing to compare with the first time
        if before.is_some() && wanted {
            let _ = host::notify("Discord's status changed", about);
        }
    }
}

fn show(text: &str, about: &str, color: Option<&str>) {
    let item = Item {
        text: text.into(),
        tooltip: Some(about.into()),
        color: color.map(Into::into),
        button: true,
    };
    if let Err(e) = top_bar::set_item(ID, &item) {
        host::log(Level::Warn, &e);
    }
}

export!(DiscordStatus);
