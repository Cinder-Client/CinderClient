// makes the Guest trait and the cinder::plugin functions from wit/plugin.wit
wit_bindgen::generate!({ world: "plugin", path: "wit" });

use cinder::plugin::host::{self, Level};
use cinder::plugin::top_bar::{self, Item};

struct MyPlugin;

impl Guest for MyPlugin {
    // switched on, or discord started with it on
    fn start() -> Result<(), String> {
        host::log(Level::Info, "hello");
        show(clicks())
    }

    // something happened, `data` is json
    fn on_event(name: String, _data: String) {
        if name == "cinder.top-bar-click" {
            let n = clicks() + 1;
            // kept when discord restarts
            let _ = host::storage_set("clicks", &n.to_string());
            let _ = show(n);
        }
    }

    // a timer from host::set_timer went off
    fn on_timer(_id: u32) {}

    // switched off. cinder takes the button away by itself
    fn stop() {}
}

fn clicks() -> u32 {
    host::storage_get("clicks")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

fn show(clicks: u32) -> Result<(), String> {
    top_bar::set_item(
        1,
        &Item {
            text: format!("Clicked {clicks}"),
            tooltip: Some("Click me".into()),
            color: Some("#5865f2".into()),
            button: true,
        },
    )
}

export!(MyPlugin);
