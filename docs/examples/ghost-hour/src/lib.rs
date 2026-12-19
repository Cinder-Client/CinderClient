//! example plugin from docs/plugin-api.md
//!
//! for one hour after it's switched on: typing hidden + uploads anonymised, then both go
//! back to normal. the end time is kept in storage so restarting discord inside the hour
//! picks up where it was

wit_bindgen::generate!({
    world: "plugin",
    path: "../../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

const HOUR_MS: u64 = 60 * 60 * 1000;
const KEY_UNTIL: &str = "until";
/// one shot, when the hour is over
const TIMER_END: u32 = 1;
/// repeating, logs how long is left
const TIMER_STATUS: u32 = 2;
const STATUS_EVERY_MS: u32 = 15 * 60 * 1000;

struct GhostHour;

fn minutes_left(until: u64) -> u64 {
    until.saturating_sub(host::now_ms()).div_ceil(60_000)
}

fn saved_until() -> Option<u64> {
    host::storage_get(KEY_UNTIL)?.parse().ok()
}

fn ghost(on: bool) -> Result<(), String> {
    // typing is the point of the plugin, without it there's no reason to run
    discord::hide_typing(on)?;
    // uploads are a bonus, a build where that can't be found still gets the rest
    if let Err(e) = discord::anonymise_uploads(on) {
        host::log(Level::Warn, &format!("uploads stay as they are: {e}"));
    }
    Ok(())
}

impl Guest for GhostHour {
    fn start() -> Result<(), String> {
        let now = host::now_ms();
        let until = match saved_until() {
            Some(t) if t > now => {
                host::log(
                    Level::Info,
                    &format!("back with {} min left", minutes_left(t)),
                );
                t
            }
            _ => {
                let t = now + HOUR_MS;
                host::storage_set(KEY_UNTIL, &t.to_string())?;
                host::log(Level::Info, "ghost hour started");
                t
            }
        };
        ghost(true)?;
        let left = u32::try_from(until - now).unwrap_or(u32::MAX);
        host::set_timer(TIMER_END, left, false)?;
        host::set_timer(TIMER_STATUS, STATUS_EVERY_MS, true)?;
        Ok(())
    }

    fn on_timer(id: u32) {
        match id {
            TIMER_END => {
                host::clear_timer(TIMER_STATUS);
                match ghost(false) {
                    Ok(()) => host::log(
                        Level::Info,
                        "hour is over, typing and uploads are back to normal",
                    ),
                    Err(e) => host::log(Level::Error, &format!("couldn't switch back: {e}")),
                }
            }
            TIMER_STATUS => {
                if let Some(t) = saved_until() {
                    host::log(Level::Info, &format!("{} min left", minutes_left(t)));
                }
            }
            _ => {}
        }
    }

    fn on_event(name: String, data: String) {
        // data is json, {"theme":"builtin:ember"} or {"theme":null}
        if name == "cinder.theme-changed" {
            host::log(Level::Debug, &format!("theme changed: {data}"));
        }
    }

    fn stop() {
        // switched off: the next switch on starts a fresh hour
        host::storage_delete(KEY_UNTIL);
        let _ = ghost(false);
        host::log(Level::Info, "ghost hour stopped");
    }
}

export!(GhostHour);
