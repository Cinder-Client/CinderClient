//! settings.json in %LocalAppData%\Cinder: plugins on, theme, toggles
//! saved through a temp file + rename so a crash can't leave half a file

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled_plugins: BTreeSet<String>,
    /// granted permissions per plugin id. only counts if plugin.json asks for it too
    pub plugin_permissions: BTreeMap<String, BTreeSet<String>>,
    /// plugin id -> its own settings (declared in its plugin.json), only changed ones
    pub plugin_settings: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    /// theme file stem, None = discord's own colours
    pub active_theme: Option<String>,
    /// customize: part colours + sliders on top of the theme
    pub theme_tweaks: crate::themes::tweaks::Tweaks,
    /// cinder section in discord's settings sidebar. on by default, turns itself
    /// off if discord didn't close cleanly with it on (name is from when it was new)
    pub experimental_sidebar: bool,
    /// cinder pages inside discord's settings instead of the separate window. same safety switch
    pub experimental_overlay: bool,
    /// keep the message log on disk across restarts, off = memory only
    pub message_log_on_disk: bool,
    /// let discord drop deleted messages instead of keeping them in red
    pub message_log_hide_in_chat: bool,
    /// composer toggle paused anonymising (plugin stays on)
    pub anonymise_paused: bool,
    /// spotify player folded to its seek bar
    pub spotify_folded: bool,
    /// custom sounds: slot id -> "builtin:<id>" or "file:<name>"
    pub sounds: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            enabled_plugins: BTreeSet::new(),
            plugin_permissions: BTreeMap::new(),
            plugin_settings: BTreeMap::new(),
            active_theme: None,
            theme_tweaks: Default::default(),
            experimental_sidebar: true,
            experimental_overlay: true,
            message_log_on_disk: false,
            message_log_hide_in_chat: false,
            anonymise_paused: false,
            spotify_folded: false,
            sounds: BTreeMap::new(),
        }
    }
}

impl Settings {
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

    /// a broken file gets kept as settings.json.bad so edits aren't lost on the next save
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
