//! windows notifications from plugins, shown on their own thread
//!
//! the plugin's name is always on it so it can't pass for discord. what it says never
//! gets logged

use crate::relations::toast::{self, Toast};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::OnceLock;

const MAX_TITLE: usize = 80;
const MAX_TEXT: usize = 300;
const MAX_NAME: usize = 40;

static TX: OnceLock<Option<SyncSender<Toast>>> = OnceLock::new();

/// one line, no control characters, at most `max` characters
pub(crate) fn tidy(s: &str, max: usize) -> String {
    let words: Vec<&str> = s
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    let line = words.join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

fn toast_for(plugin: &str, title: &str, text: &str) -> Result<Toast, String> {
    toast_by(
        format!("{} (Cinder plugin)", tidy(plugin, MAX_NAME)),
        title,
        text,
    )
}

fn toast_by(attribution: String, title: &str, text: &str) -> Result<Toast, String> {
    let title = tidy(title, MAX_TITLE);
    if title.is_empty() {
        return Err("a notification needs a title".into());
    }
    Ok(Toast {
        title,
        body: tidy(text, MAX_TEXT),
        attribution: Some(attribution),
        image: None,
        launch: String::new(),
        buttons: Vec::new(),
    })
}

/// `plugin` = its name from plugin.json
pub(crate) fn from_plugin(plugin: &str, title: &str, text: &str) -> Result<(), String> {
    send(toast_for(plugin, title, text)?)
}

/// the same, a click opens `link`: only a place in discord
pub(crate) fn from_plugin_link(plugin: &str, title: &str, text: &str, link: &str) -> Result<(), String> {
    if !discord_place(link) {
        return Err("the link has to be discord://-/channels/<server id or @me>/<channel id>[/<message id>]".into());
    }
    let mut t = toast_for(plugin, title, text)?;
    t.launch = link.to_string();
    send(t)
}

fn discord_place(link: &str) -> bool {
    let Some(rest) = link.strip_prefix("discord://-/channels/") else {
        return false;
    };
    let snowflake = |s: &str| (15..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let p: Vec<&str> = rest.split('/').collect();
    (2..=3).contains(&p.len())
        && (p[0] == "@me" || snowflake(p[0]))
        && snowflake(p[1])
        && p.get(2).is_none_or(|m| snowflake(m))
}

fn send(t: Toast) -> Result<(), String> {
    #[cfg(test)]
    if tests::keep(&t) {
        return Ok(());
    }
    let tx = TX.get_or_init(|| {
        let (tx, rx) = sync_channel(16);
        std::thread::Builder::new()
            .name("cinder-plugin-notify".into())
            .spawn(move || show_all(rx))
            .map_err(|e| log::warn!("plugins: no notifications ({e})"))
            .ok()
            .map(|_| tx)
    });
    tx.as_ref()
        .and_then(|tx| tx.try_send(t).ok())
        .ok_or_else(|| "Windows notifications aren't available".into())
}

fn show_all(rx: Receiver<Toast>) {
    if let Err(e) = toast::init_thread() {
        log::warn!("plugins: notifications unavailable: {e}");
        return;
    }
    while let Ok(t) = rx.recv() {
        if let Err(e) = toast::show(&t) {
            log::warn!("plugins: notification not shown: {e}");
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local!(static KEPT: RefCell<Vec<Toast>> = const { RefCell::new(Vec::new()) });

    /// tests never show real ones
    pub(super) fn keep(t: &Toast) -> bool {
        KEPT.with(|k| k.borrow_mut().push(t.clone()));
        true
    }

    #[test]
    fn links_only_go_to_places_in_discord() {
        let c = "123456789012345678";
        for ok in [
            format!("discord://-/channels/@me/{c}"),
            format!("discord://-/channels/{c}/{c}"),
            format!("discord://-/channels/{c}/{c}/{c}"),
        ] {
            assert!(discord_place(&ok), "{ok}");
        }
        for bad in [
            "https://example.com".to_string(),
            format!("discord://-/users/{c}"),
            format!("discord://-/channels/{c}"),
            format!("discord://-/channels/{c}/{c}/{c}/{c}"),
            format!("discord://-/channels/{c}/x{c}"),
            format!("discord://-/channels/{c}/{c}?a=\"b\""),
        ] {
            assert!(!discord_place(&bad), "{bad}");
        }
        from_plugin_link("P", "Title", "text", &format!("discord://-/channels/@me/{c}")).unwrap();
        assert_eq!(kept().last().unwrap().launch, format!("discord://-/channels/@me/{c}"));
        assert!(from_plugin_link("P", "Title", "", "https://x.com").is_err());
    }

    pub(crate) fn kept() -> Vec<Toast> {
        KEPT.with(|k| k.borrow().clone())
    }

    #[test]
    fn it_says_which_plugin_it_came_from() {
        let t = toast_for("Water\nReminder", " Drink  up ", "a\u{7}b").unwrap();
        assert_eq!(t.title, "Drink up");
        assert_eq!(t.body, "a b");
        assert_eq!(
            t.attribution.as_deref(),
            Some("Water Reminder (Cinder plugin)")
        );
        assert!(toast_for("x", " \n", "text").is_err());
        // nothing to open on click
        assert!(toast::xml(&t).starts_with("<toast><visual>"));
    }

    #[test]
    fn long_text_is_cut_between_characters() {
        let t = tidy(&"é".repeat(50), 10);
        assert_eq!(t.chars().count(), 10);
        assert!(t.ends_with('…'));
        assert_eq!(tidy("short", 5), "short");
    }
}
