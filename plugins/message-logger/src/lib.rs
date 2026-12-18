//! Message Logger: while it's on, messages that get deleted or edited are
//! kept in a log the user can read in Cinder's Plugins page.
//!
//! Build: `cargo build --release --target wasm32-wasip2`, then copy
//! `plugin.json` and `target/wasm32-wasip2/release/message_logger.wasm`
//! (as `plugin.wasm`) into `%LocalAppData%\Cinder\plugins\message-logger\`.

wit_bindgen::generate!({
    world: "plugin",
    path: "../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct MessageLogger;

impl Guest for MessageLogger {
    fn start() -> Result<(), String> {
        discord::log_messages(true)?;
        host::log(Level::Info, "on: logging deleted and edited messages");
        Ok(())
    }

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {}

    fn stop() {
        // Cinder undoes it anyway when a plugin stops; this is just tidy.
        let _ = discord::log_messages(false);
        host::log(Level::Info, "off: no longer logging messages");
    }
}

export!(MessageLogger);
