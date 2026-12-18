//! Show Hidden Channels: while it's on, the channel list includes the
//! channels you aren't allowed to view. Their messages stay out of reach.
//!
//! Build: `cargo build --release --target wasm32-wasip2`, then copy
//! `plugin.json` and `target/wasm32-wasip2/release/show_hidden_channels.wasm`
//! (as `plugin.wasm`) into `%LocalAppData%\Cinder\plugins\show-hidden-channels\`.

wit_bindgen::generate!({
    world: "plugin",
    path: "../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct ShowHiddenChannels;

impl Guest for ShowHiddenChannels {
    fn start() -> Result<(), String> {
        discord::show_hidden_channels(true)?;
        host::log(Level::Info, "on: hidden channels are listed");
        Ok(())
    }

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {}

    fn stop() {
        // Cinder undoes it anyway when a plugin stops; this is just tidy.
        let _ = discord::show_hidden_channels(false);
        host::log(Level::Info, "off: hidden channels are hidden again");
    }
}

export!(ShowHiddenChannels);
