//! a button in the message box: members, roles and who's in voice in the open server
//!
//! shows the data functions, an icon button and doing something different per channel
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/server_info.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\server-info\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::buttons::{self, Button, Place};
use cinder::plugin::data;
use cinder::plugin::host::{self, Level};

const ID: u32 = 1;
/// "Info" in windows' icon font
const ICON: &str = "\u{e946}";

struct ServerInfo;

impl Guest for ServerInfo {
    fn start() -> Result<(), String> {
        // allowing one restarts the plugin
        for p in ["current-channel", "servers"] {
            if !host::has_permission(p) {
                return Err("switch on its permissions first".into());
            }
        }
        // the button comes with the first cinder.place-changed, right after this
        Ok(())
    }

    fn on_event(name: String, _data: String) {
        let done = match name.as_str() {
            "cinder.place-changed" => show(),
            "cinder.button-click" => tell(),
            _ => Ok(()),
        };
        if let Err(e) = done {
            host::log(Level::Warn, &e);
        }
    }

    fn on_timer(_id: u32) {}

    fn stop() {}
}

/// only there while a server is open, not in dms
fn show() -> Result<(), String> {
    let server = data::current_place()?.and_then(|p| p.server_name);
    let Some(server) = server else {
        buttons::remove_button(ID);
        return Ok(());
    };
    buttons::set_button(
        ID,
        &Button {
            place: Place::MessageBox,
            icon: ICON.into(),
            tooltip: Some(format!("About {server}")),
            active: false,
        },
    )
}

fn tell() -> Result<(), String> {
    let Some(id) = data::current_place()?.and_then(|p| p.server_id) else {
        return Ok(());
    };
    let Some(s) = data::servers()?.into_iter().find(|s| s.id == id) else {
        return Ok(());
    };
    let mut parts = Vec::new();
    if let Some(n) = s.members {
        parts.push(format!("{n} members"));
    }
    if let Some(n) = s.online {
        parts.push(format!("{n} online"));
    }
    parts.push(format!("{} channels", data::channels(&id)?.len()));
    // roles can be missing when discord had the server saved
    if s.complete {
        parts.push(format!("{} roles", data::roles(&id)?.len()));
    }
    // fine without this one
    if let Ok(v) = data::voice_members(&id) {
        parts.push(format!("{} in voice", v.len()));
    }
    host::notify(&s.name, &parts.join(", "))
}

export!(ServerInfo);
