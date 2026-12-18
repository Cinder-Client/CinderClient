//! Read All Notifications: a Read All button in the top bar, next to back
//! and forward, that marks every server read.
//!
//! Build: `cargo build --release --target wasm32-wasip2`, then copy
//! `plugin.json` and `target/wasm32-wasip2/release/read_all_notifications.wasm`
//! (as `plugin.wasm`) into `%LocalAppData%\Cinder\plugins\read-all-notifications\`.

wit_bindgen::generate!({
    world: "plugin",
    path: "../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct ReadAllNotifications;

impl Guest for ReadAllNotifications {
    fn start() -> Result<(), String> {
        discord::read_all_button(true)?;
        host::log(Level::Info, "on: Read All is in the top bar, next to back and forward");
        Ok(())
    }

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {}

    fn stop() {
        // Cinder undoes it anyway when a plugin stops; this is just tidy.
        let _ = discord::read_all_button(false);
        host::log(Level::Info, "off");
    }
}

export!(ReadAllNotifications);
