//! Anonymise File Names: while it's on, files you send get random names.
//!
//! Build: `cargo build --release --target wasm32-wasip2`, then copy
//! `plugin.json` and `target/wasm32-wasip2/release/anonymise_file_names.wasm`
//! (as `plugin.wasm`) into `%LocalAppData%\Cinder\plugins\anonymise-file-names\`.

wit_bindgen::generate!({
    world: "plugin",
    path: "../../crates/cinder-plugin-api/wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct AnonymiseFileNames;

impl Guest for AnonymiseFileNames {
    fn start() -> Result<(), String> {
        discord::anonymise_uploads(true)?;
        host::log(Level::Info, "on: files you send get random names");
        Ok(())
    }

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {}

    fn stop() {
        // Cinder undoes it anyway when a plugin stops; this is just tidy.
        let _ = discord::anonymise_uploads(false);
        host::log(Level::Info, "off: files keep their names");
    }
}

export!(AnonymiseFileNames);
