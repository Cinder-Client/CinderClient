//! how long i've been in a voice channel, in the top bar
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/call_timer.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\call-timer\

wit_bindgen::generate!({
    world: "plugin",
    path: "../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct CallTimer;

impl Guest for CallTimer {
    fn start() -> Result<(), String> {
        discord::call_timer(true)?;
        host::log(Level::Info, "on: it counts from the next time I join a call");
        Ok(())
    }

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {}

    fn stop() {
        // cinder undoes it anyway when a plugin stops, just tidy
        let _ = discord::call_timer(false);
        host::log(Level::Info, "off");
    }
}

export!(CallTimer);
