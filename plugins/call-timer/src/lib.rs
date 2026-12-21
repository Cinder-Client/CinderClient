//! how long i've been in a voice channel, in the top bar
//!
//! all of it is in here: cinder says when a call starts and ends, and draws the text
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/call_timer.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\call-timer\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::host::{self, Level};
use cinder::plugin::top_bar::{self, Item};
use std::cell::Cell;

/// the timer and the top bar item, one of each
const ID: u32 = 1;
const GREEN: &str = "#23a55a";

thread_local! {
    /// when the call started, ms since the unix epoch
    static SINCE: Cell<Option<u64>> = const { Cell::new(None) };
}

struct CallTimer;

impl Guest for CallTimer {
    fn start() -> Result<(), String> {
        top_bar::check()?;
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, data: String) {
        match name.as_str() {
            "cinder.voice-joined" => {
                let data: serde_json::Value = serde_json::from_str(&data).unwrap_or_default();
                SINCE.set(data["since"].as_u64());
                show();
            }
            "cinder.voice-left" => {
                SINCE.set(None);
                host::clear_timer(ID);
                top_bar::remove_item(ID);
            }
            _ => {}
        }
    }

    fn on_timer(_id: u32) {
        show();
    }

    fn stop() {
        // cinder takes the item away
        host::log(Level::Info, "off");
    }
}

fn show() {
    let Some(since) = SINCE.get() else { return };
    let ms = host::now_ms().saturating_sub(since);
    let item = Item {
        text: clock(ms / 1000),
        tooltip: None,
        color: Some(GREEN.into()),
        button: false,
    };
    if let Err(e) = top_bar::set_item(ID, &item) {
        host::log(Level::Warn, &e);
    }
    // again just after the next full second
    let _ = host::set_timer(ID, 1005 - (ms % 1000) as u32, false);
}

fn clock(s: u64) -> String {
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

export!(CallTimer);
