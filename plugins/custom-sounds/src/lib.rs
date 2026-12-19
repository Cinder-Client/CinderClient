//! my own notification sounds and ringtones. cinder does the swapping and the
//! settings page, this just switches it on
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/custom_sounds.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\custom-sounds\

wit_bindgen::generate!({
    world: "plugin",
    path: "../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct CustomSounds;

impl Guest for CustomSounds {
    fn start() -> Result<(), String> {
        discord::custom_sounds(true)?;
        host::log(Level::Info, "on: playing the picked sounds");
        Ok(())
    }

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {}

    fn stop() {
        let _ = discord::custom_sounds(false);
        host::log(Level::Info, "off");
    }
}

export!(CustomSounds);
