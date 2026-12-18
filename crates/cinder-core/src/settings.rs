//! User settings (`%LocalAppData%\Cinder\settings.json`): which plugins are on
//! and which theme is active. Written atomically (temp file + rename), so a
//! crash mid-save can't leave a half-written file behind.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Ids (folder names) of plugins the user switched on.
    pub enabled_plugins: BTreeSet<String>,
    /// Permissions the user granted each plugin (by id). A plugin only has
    /// one if it also asks for it in its plugin.json.
    pub plugin_permissions: BTreeMap<String, BTreeSet<String>>,
    /// Id (file stem) of the active theme; `None` = Discord's own colours.
    pub active_theme: Option<String>,
    /// Add a "Cinder" section (Plugins, Themes) to Discord's settings sidebar.
    /// On unless the user turns it off; it turns itself off if Discord didn't
    /// close normally while it was on. (The name is from when it was new.)
    pub experimental_sidebar: bool,
    /// Show Cinder's pages inside Discord's settings (instead of in Cinder's
    /// own window). On unless the user turns it off; same safety switch.
    pub experimental_overlay: bool,
    /// Keep the message log (deleted and edited messages) on disk, so it
    /// survives Discord closing. Off: it lives only in memory.
    pub message_log_on_disk: bool,
    /// Let Discord remove deleted messages from the chat, instead of keeping
    /// them there in red.
    pub message_log_hide_in_chat: bool,
    /// The composer's toggle switched file-name anonymising off for now
    /// (while the plugin stays on).
    pub anonymise_paused: bool,
    /// The welcome tour was finished or skipped (it shows the first time).
    pub tutorial_seen: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            enabled_plugins: BTreeSet::new(),
            plugin_permissions: BTreeMap::new(),
            active_theme: None,
            experimental_sidebar: true,
            experimental_overlay: true,
            message_log_on_disk: false,
            message_log_hide_in_chat: false,
            anonymise_paused: false,
            tutorial_seen: false,
        }
    }
}

impl Settings {
    /// Load from the default location; defaults if missing or unreadable.
    pub fn load() -> Settings {
        match crate::paths::settings_file() {
            Some(p) => Settings::load_from(&p),
            None => Settings::default(),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let p = crate::paths::settings_file()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA not set"))?;
        self.save_to(&p)
    }

    /// A broken file is kept as `settings.json.bad` (so the user's edits aren't
    /// silently lost when we next save) and defaults are used.
    pub fn load_from(path: &Path) -> Settings {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(_) => return Settings::default(),
        };
        match serde_json::from_slice(&bytes) {
            Ok(s) => s,
            Err(e) => {
                log::warn!(
                    "settings: {} is not valid ({e}); kept a copy as .bad, using defaults",
                    path.display()
                );
                let _ = fs::copy(path, path.with_extension("json.bad"));
                Settings::default()
            }
        }
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        // std's rename replaces an existing file on Windows (MoveFileEx REPLACE_EXISTING).
        fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn roundtrip() {
        let dir = TempDir::new("settings-roundtrip");
        let path = dir.path().join("settings.json");
        let mut s = Settings::default();
        s.enabled_plugins.insert("hello".into());
        s.active_theme = Some("midnight".into());
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path), s);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = TempDir::new("settings-missing");
        assert_eq!(
            Settings::load_from(&dir.path().join("nope.json")),
            Settings::default()
        );
    }

    #[test]
    fn broken_file_gives_defaults_and_keeps_a_copy() {
        let dir = TempDir::new("settings-broken");
        let path = dir.path().join("settings.json");
        fs::write(&path, b"{ not json").unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());
        assert!(dir.path().join("settings.json.bad").exists());
    }

    #[test]
    fn unknown_and_missing_fields_are_tolerated() {
        let dir = TempDir::new("settings-partial");
        let path = dir.path().join("settings.json");
        fs::write(&path, br#"{"active_theme":"x","future_field":1}"#).unwrap();
        let s = Settings::load_from(&path);
        assert_eq!(s.active_theme.as_deref(), Some("x"));
        assert!(s.enabled_plugins.is_empty());
    }
}
