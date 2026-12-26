//! takes the tracking off links pasted into discord (?si=, utm_..., fbclid...)
//!
//! cinder does the cleaning, this switches it on with the options from its settings.
//! the plugin never sees the clipboard or the links
//!
//! build: cargo build --release --target wasm32-wasip2, then copy plugin.json and
//! target/wasm32-wasip2/release/link_cleaner.wasm (as plugin.wasm) into
//! %LocalAppData%\Cinder\plugins\link-cleaner\

wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::discord::{self, LinkCleaning};
use cinder::plugin::host::{self, Level, NoticeKind};

struct LinkCleaner;

impl Guest for LinkCleaner {
    fn start() -> Result<(), String> {
        discord::clean_links(true, &options())?;
        host::log(Level::Info, "on");
        Ok(())
    }

    fn on_event(name: String, _data: String) {
        if name != "cinder.settings-changed" {
            return;
        }
        if let Err(e) = discord::clean_links(true, &options()) {
            let _ = host::show_notice("Link Cleaner", &e, NoticeKind::Warning);
        }
    }

    fn on_timer(_id: u32) {}

    fn stop() {
        host::log(Level::Info, "off");
    }
}

fn options() -> LinkCleaning {
    let also: String = host::setting_get("also")
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    LinkCleaning {
        also: names(&also),
        shorten_amazon: flag("amazon", true),
        notice: flag("notice", false),
    }
}

/// "ref, ref_*;  campaign" -> ["ref", "ref_*", "campaign"]
fn names(s: &str) -> Vec<String> {
    s.split([',', ';', ' ', '\n'])
        .map(|n| {
            n.trim()
                .trim_start_matches(['?', '&'])
                .trim_end_matches('=')
        })
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect()
}

fn flag(id: &str, or: bool) -> bool {
    host::setting_get(id).map_or(or, |v| v == "true")
}

export!(LinkCleaner);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_the_setting() {
        assert_eq!(
            names(" ref, ref_*;campaign  ?tag= "),
            vec!["ref", "ref_*", "campaign", "tag"]
        );
        assert!(names(" , ;").is_empty());
    }
}
