//! a spotify player above the user panel, for the spotify app on this pc
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/spotify_controls.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\spotify-controls\

wit_bindgen::generate!({
    world: "plugin",
    path: "../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct SpotifyControls;

fn show() -> Result<(), String> {
    let compact = host::setting_get("compact").as_deref() == Some("true");
    discord::spotify_player(true, compact)
}

impl Guest for SpotifyControls {
    fn start() -> Result<(), String> {
        show()?;
        host::log(Level::Info, "on: the player shows while Spotify is open");
        Ok(())
    }

    fn on_event(name: String, _data: String) {
        if name == "cinder.settings-changed" {
            if let Err(e) = show() {
                host::log(Level::Warn, &e);
            }
        }
    }

    fn on_timer(_id: u32) {}

    fn stop() {
        // cinder undoes it anyway when a plugin stops, just tidy
        let _ = discord::spotify_player(false, false);
        host::log(Level::Info, "off");
    }
}

export!(SpotifyControls);
