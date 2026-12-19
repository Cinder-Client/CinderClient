//! windows notification when someone unfriends me, live or while discord was closed.
//! cinder does the watching, this just switches it on
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/relations_manager.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\relations-manager\

wit_bindgen::generate!({
    world: "plugin",
    path: "../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct RelationsManager;

impl Guest for RelationsManager {
    fn start() -> Result<(), String> {
        discord::watch_friends(true)?;
        host::log(Level::Info, "on: watching the friend list");
        Ok(())
    }

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {}

    fn stop() {
        let _ = discord::watch_friends(false);
        host::log(Level::Info, "off");
    }
}

export!(RelationsManager);
