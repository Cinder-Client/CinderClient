//! Invisible Typing: while it's on, Discord doesn't tell anyone you're typing.
//!
//! Build: `cargo build --release --target wasm32-wasip2`, then copy
//! `plugin.json` and `target/wasm32-wasip2/release/invisible_typing.wasm`
//! (as `plugin.wasm`) into `%LocalAppData%\Cinder\plugins\invisible-typing\`.

wit_bindgen::generate!({
    world: "plugin",
    path: "../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct InvisibleTyping;

impl Guest for InvisibleTyping {
    fn start() -> Result<(), String> {
        discord::hide_typing(true)?;
        host::log(Level::Info, "on: others won't see you typing");
        Ok(())
    }

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {}

    fn stop() {
        // Cinder undoes it anyway when a plugin stops; this is just tidy.
        let _ = discord::hide_typing(false);
        host::log(Level::Info, "off: others see you typing again");
    }
}

export!(InvisibleTyping);
