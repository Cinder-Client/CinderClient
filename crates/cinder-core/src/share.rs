//! share codes: theme, plugins on, their options and a few toggles in one string
//!
//! the code is "CINDER1-" + base64url(deflate(json)), "save as file" writes the same
//! json. never in it: granted permissions (whoever imports grants their own), imported
//! sound files, the message log or whether it's kept on disk (off deletes it), anything
//! about the account

use crate::catalog::{self, PluginEntry, ThemeDraft};
use crate::settings::Settings;
use crate::themes::tweaks::Tweaks;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const PREFIX: &str = "CINDER1-";
const VERSION: u32 = 1;
/// unpacked json, way more than any real setup
const MAX_JSON: usize = 512 * 1024;
const MAX_PLUGINS: usize = 256;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bundle {
    /// format version
    pub cinder: u32,
    /// None = discord's own colours
    #[serde(default)]
    pub theme: Option<SharedTheme>,
    #[serde(default)]
    pub plugins: BTreeSet<String>,
    /// plugin id -> setting id -> value, only changed ones
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugin_settings: BTreeMap<String, BTreeMap<String, Value>>,
    #[serde(default)]
    pub options: Options,
    /// sound slot -> "builtin:<id>"
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sounds: BTreeMap<String, String>,
    /// customize on the themes page
    #[serde(default, skip_serializing_if = "is_off")]
    pub tweaks: Tweaks,
}

fn is_off(t: &Tweaks) -> bool {
    !t.active()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SharedTheme {
    /// id without "builtin:"
    Builtin(String),
    /// a whole theme, saved into the themes folder on import
    Custom(ThemeDraft),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub message_log_hide_in_chat: bool,
    pub anonymise_paused: bool,
}

/// what's set right now
pub fn collect(s: &Settings, themes_dir: Option<&Path>) -> Bundle {
    let theme = s.active_theme.as_deref().and_then(|id| match id.strip_prefix("builtin:") {
        Some(b) => Some(SharedTheme::Builtin(b.to_string())),
        None => themes_dir
            .and_then(|d| catalog::load_draft(d, id).ok())
            .map(SharedTheme::Custom),
    });
    Bundle {
        cinder: VERSION,
        theme,
        plugins: s.enabled_plugins.clone(),
        plugin_settings: s
            .plugin_settings
            .iter()
            .filter(|(id, m)| s.enabled_plugins.contains(*id) && !m.is_empty())
            .map(|(id, m)| (id.clone(), m.clone()))
            .collect(),
        options: Options {
            message_log_hide_in_chat: s.message_log_hide_in_chat,
            anonymise_paused: s.anonymise_paused,
        },
        sounds: s
            .sounds
            .iter()
            .filter(|(_, v)| v.starts_with("builtin:"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        tweaks: if s.theme_tweaks.active() {
            s.theme_tweaks.cleaned()
        } else {
            Tweaks::default()
        },
    }
}

pub fn to_json(b: &Bundle) -> String {
    let mut s = serde_json::to_string_pretty(b).unwrap_or_else(|_| "{}".into());
    s.push('\n');
    s
}

pub fn encode(b: &Bundle) -> String {
    let json = serde_json::to_vec(b).unwrap_or_default();
    let packed = miniz_oxide::deflate::compress_to_vec(&json, 9);
    format!("{PREFIX}{}", base64url(&packed))
}

/// a share code or the json from a saved file
pub fn decode(text: &str) -> Result<Bundle, String> {
    let text = text.trim();
    let json: Vec<u8> = if text.starts_with('{') {
        if text.len() > MAX_JSON {
            return Err("that's too big to be Cinder settings".into());
        }
        text.as_bytes().to_vec()
    } else {
        let code: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let body = code
            .get(..PREFIX.len())
            .filter(|p| p.eq_ignore_ascii_case(PREFIX))
            .map(|_| &code[PREFIX.len()..])
            .ok_or("that isn't a Cinder share code (they start with CINDER1-)")?;
        let packed = unbase64url(body).ok_or("the code is damaged: check it was copied whole")?;
        miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, MAX_JSON)
            .map_err(|_| "the code is damaged: check it was copied whole")?
    };
    let v: Value =
        serde_json::from_slice(&json).map_err(|e| format!("not valid Cinder settings: {e}"))?;
    match v.get("cinder").and_then(Value::as_u64) {
        Some(n) if n == VERSION as u64 => {}
        Some(n) => {
            return Err(format!(
                "made by a newer Cinder (format {n}); update Cinder to use it"
            ))
        }
        None => return Err("not Cinder settings (no \"cinder\" version)".into()),
    }
    let b: Bundle =
        serde_json::from_value(v).map_err(|e| format!("not valid Cinder settings: {e}"))?;
    check(&b)?;
    Ok(b)
}

fn check(b: &Bundle) -> Result<(), String> {
    if b.plugins.len() > MAX_PLUGINS || b.plugin_settings.len() > MAX_PLUGINS {
        return Err("lists more plugins than Cinder takes".into());
    }
    if let Some(bad) = b
        .plugins
        .iter()
        .chain(b.plugin_settings.keys())
        .find(|id| !catalog::valid_plugin_id(id))
    {
        return Err(format!("has a plugin with a bad name: {bad:?}"));
    }
    if b
        .plugin_settings
        .values()
        .any(|m| m.len() > crate::plugin_settings::MAX_SETTINGS)
    {
        return Err("a plugin has more options than plugins can have".into());
    }
    match &b.theme {
        Some(SharedTheme::Builtin(id)) => {
            if crate::themes::builtin::get(&format!("builtin:{id}")).is_none() {
                return Err(format!(
                    "uses the theme \"{id}\", which this Cinder doesn't have; update Cinder"
                ));
            }
        }
        Some(SharedTheme::Custom(d)) => {
            let t = catalog::parse_theme("shared", d.to_json().as_bytes());
            if let Some(p) = t.problems.first() {
                return Err(format!("its theme isn't valid: {p}"));
            }
        }
        None => {}
    }
    if let Some((slot, _)) = b
        .sounds
        .iter()
        .find(|(k, v)| crate::sounds::find_slot(k).is_none() || crate::sounds::Choice::parse(v).is_none() || !v.starts_with("builtin:"))
    {
        return Err(format!("has a sound this Cinder doesn't know ({slot})"));
    }
    Ok(())
}

/// what importing would do, one line each
pub fn describe(b: &Bundle, installed: &[PluginEntry], builtins: &[catalog::ThemeEntry]) -> Vec<String> {
    let mut out = Vec::new();
    out.push(match &b.theme {
        None => "Theme: Discord's own colours".to_string(),
        Some(SharedTheme::Builtin(id)) => {
            let full = format!("builtin:{id}");
            let name = builtins.iter().find(|t| t.id == full).map_or(id.as_str(), |t| t.name.as_str());
            format!("Theme: {name}")
        }
        Some(SharedTheme::Custom(d)) => {
            format!("Theme: {} (custom, added to your themes)", display_name(d))
        }
    });
    let name = |id: &str| {
        installed
            .iter()
            .find(|p| p.id == id)
            .map_or(id.to_string(), |p| p.name.clone())
    };
    let (have, missing): (Vec<&String>, Vec<&String>) =
        b.plugins.iter().partition(|id| installed.iter().any(|p| &p.id == *id));
    if have.is_empty() {
        out.push("Plugins: none on".into());
    } else {
        let names: Vec<String> = have.iter().map(|id| name(id)).collect();
        out.push(format!("Plugins on: {}", names.join(", ")));
    }
    if !missing.is_empty() {
        let ids: Vec<&str> = missing.iter().map(|s| s.as_str()).collect();
        out.push(format!(
            "Not installed, skipped: {} (get them on the Plugins page, then import again)",
            ids.join(", ")
        ));
    }
    let tuned = b.plugin_settings.keys().filter(|id| installed.iter().any(|p| &p.id == *id)).count();
    if tuned > 0 {
        out.push(format!("Options for {tuned} plugin(s)"));
    }
    if !b.sounds.is_empty() {
        out.push(format!("{} custom sound(s)", b.sounds.len()));
    }
    let t = &b.tweaks;
    if t.active() {
        let mut bits = Vec::new();
        if !t.areas.is_empty() {
            bits.push(format!("{} part colour(s)", t.areas.len()));
        }
        if t.accent.is_some() {
            bits.push("accent".to_string());
        }
        if t.brightness != 0 || t.saturation != 0 || t.contrast != 0 || t.strength.is_some() {
            bits.push("sliders".to_string());
        }
        out.push(format!("Theme customizations: {}", bits.join(", ")));
    }
    out
}

fn display_name(d: &ThemeDraft) -> &str {
    if d.name.trim().is_empty() {
        "Untitled"
    } else {
        d.name.trim()
    }
}

#[derive(Debug, Default)]
pub struct Applied {
    /// installed plugins it switched on that want permissions, granted on their page
    pub need_permissions: Vec<String>,
    pub missing: Vec<String>,
    pub theme_added: Option<String>,
}

/// replaces the shared parts of `s`. a custom theme gets saved to `themes_dir`
/// (an identical file already there is reused)
pub fn apply(
    b: &Bundle,
    s: &mut Settings,
    installed: &[PluginEntry],
    themes_dir: Option<&Path>,
) -> Result<Applied, String> {
    check(b)?;
    let mut out = Applied::default();
    s.active_theme = match &b.theme {
        None => None,
        Some(SharedTheme::Builtin(id)) => Some(format!("builtin:{id}")),
        Some(SharedTheme::Custom(d)) => {
            let dir = themes_dir.ok_or("can't find the themes folder")?;
            let same = catalog::scan_themes(dir)
                .into_iter()
                .find(|t| catalog::load_draft(dir, &t.id).ok().as_ref() == Some(d));
            let stem = match same {
                Some(t) => t.id,
                None => {
                    let stem = catalog::save_draft(dir, None, d)
                        .map_err(|e| format!("couldn't save the theme: {e}"))?;
                    out.theme_added = Some(display_name(d).to_string());
                    stem
                }
            };
            Some(stem)
        }
    };
    let is_installed = |id: &String| installed.iter().any(|p| &p.id == id);
    out.missing = b.plugins.iter().filter(|id| !is_installed(id)).cloned().collect();
    s.enabled_plugins = b.plugins.iter().filter(|id| is_installed(id)).cloned().collect();
    for id in &s.enabled_plugins {
        match b.plugin_settings.get(id) {
            Some(m) if !m.is_empty() => {
                s.plugin_settings.insert(id.clone(), m.clone());
            }
            _ => {
                s.plugin_settings.remove(id);
            }
        }
        let granted = s.plugin_permissions.get(id);
        let wants = installed.iter().find(|p| &p.id == id).map_or(&[][..], |p| &p.permissions[..]);
        if wants.iter().any(|w| !granted.is_some_and(|g| g.contains(w))) {
            out.need_permissions.push(id.clone());
        }
    }
    s.message_log_hide_in_chat = b.options.message_log_hide_in_chat;
    s.anonymise_paused = b.options.anonymise_paused;
    s.sounds = b.sounds.clone();
    s.theme_tweaks = b.tweaks.cleaned();
    Ok(out)
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

fn unbase64url(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.as_bytes().chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'-' | b'+' => 62,
                b'_' | b'/' => 63,
                _ => return None,
            };
            n |= (v as u32) << (18 - 6 * i);
        }
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use serde_json::json;
    use std::fs;

    fn plugin(id: &str, permissions: &[&str]) -> PluginEntry {
        PluginEntry {
            id: id.into(),
            name: id.to_uppercase(),
            version: None,
            author: None,
            description: None,
            main: Default::default(),
            permissions: permissions.iter().map(|s| s.to_string()).collect(),
            events: Vec::new(),
            settings: Vec::new(),
            problems: Vec::new(),
        }
    }

    fn setup() -> Settings {
        let mut s = Settings {
            active_theme: Some("builtin:ember".into()),
            enabled_plugins: ["a".to_string(), "b".to_string()].into(),
            message_log_on_disk: true,
            ..Default::default()
        };
        s.plugin_settings
            .insert("a".into(), [("size".to_string(), json!(4))].into());
        s.plugin_settings
            .insert("off".into(), [("x".to_string(), json!(true))].into());
        s.plugin_permissions
            .insert("a".into(), ["secret".to_string()].into());
        s.sounds.insert("success".into(), "builtin:chime".into());
        s.sounds.insert("stage-waiting".into(), "file:mine.mp3".into());
        s.theme_tweaks.on = true;
        s.theme_tweaks.brightness = -20;
        s.theme_tweaks.areas.insert("chat".into(), "#101418".into());
        s
    }

    #[test]
    fn base64url_roundtrips() {
        for n in 0..40u8 {
            let data: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37).wrapping_add(n)).collect();
            assert_eq!(unbase64url(&base64url(&data)).unwrap(), data);
        }
        assert_eq!(base64url(b"\xfb\xff"), "-_8");
        assert!(unbase64url("a").is_none());
        assert!(unbase64url("ab!c").is_none());
    }

    #[test]
    fn a_setup_survives_the_code_and_the_file() {
        let b = collect(&setup(), None);
        assert_eq!(b.theme, Some(SharedTheme::Builtin("ember".into())));
        assert!(!b.plugin_settings.contains_key("off"), "only plugins that are on");
        assert_eq!(b.sounds.len(), 1, "imported files stay home");
        let code = encode(&b);
        assert!(code.starts_with(PREFIX));
        assert_eq!(decode(&code).unwrap(), b);
        // pasted with line breaks / lowercase prefix
        let messy = format!("  cinder1-{}\n", code[PREFIX.len()..].replace('A', "A\n"));
        assert_eq!(decode(&messy).unwrap(), b);
        assert_eq!(decode(&to_json(&b)).unwrap(), b);
        let text = to_json(&b);
        assert!(!text.contains("secret"), "permissions are never shared");
    }

    #[test]
    fn broken_codes_are_refused_politely() {
        for (text, part) in [
            ("hello", "isn't a Cinder share code"),
            ("CINDER1-!!!!", "damaged"),
            ("CINDER1-AAAA", "damaged"),
            (r#"{"cinder": 9}"#, "newer Cinder"),
            (r#"{"theme": null}"#, "no \"cinder\""),
            (r#"{"cinder": 1, "plugins": ["../x"]}"#, "bad name"),
            (r#"{"cinder": 1, "theme": {"builtin": "nope"}}"#, "doesn't have"),
            (r#"{"cinder": 1, "sounds": {"success": "file:x.mp3"}}"#, "sound"),
        ] {
            let e = decode(text).unwrap_err();
            assert!(e.contains(part), "{text}: {e}");
        }
    }

    #[test]
    fn importing_replaces_the_shared_parts_only() {
        let dir = TempDir::new("share-apply");
        let b = collect(&setup(), None);
        let mut s = Settings::default();
        s.plugin_permissions
            .insert("a".into(), ["secret".to_string()].into());
        s.experimental_sidebar = false;
        let installed = [plugin("a", &["secret"]), plugin("c", &["net"])];
        let out = apply(&b, &mut s, &installed, Some(dir.path())).unwrap();
        assert_eq!(s.active_theme.as_deref(), Some("builtin:ember"));
        assert_eq!(s.enabled_plugins, ["a".to_string()].into());
        assert_eq!(out.missing, ["b"]);
        assert!(out.need_permissions.is_empty(), "already granted");
        assert_eq!(s.plugin_settings["a"]["size"], json!(4));
        assert_eq!(s.theme_tweaks.brightness, -20);
        assert_eq!(s.theme_tweaks.areas["chat"], "#101418");
        assert!(!s.message_log_on_disk, "never set by a code, off deletes the log");
        assert!(!s.experimental_sidebar, "safety switches aren't shared");

        let d = describe(&b, &installed, &catalog::builtin_themes());
        assert_eq!(d[0], "Theme: Ember");
        assert!(d.iter().any(|l| l.starts_with("Not installed, skipped: b")));
    }

    #[test]
    fn custom_themes_come_along_and_are_not_duplicated() {
        let home = TempDir::new("share-home");
        let draft = ThemeDraft {
            name: "Night Owl".into(),
            mode: Some("dark".into()),
            colors: [("text-default".to_string(), "#ddeeff".to_string())].into(),
            ..Default::default()
        };
        let stem = catalog::save_draft(home.path(), None, &draft).unwrap();
        let s = Settings {
            active_theme: Some(stem),
            ..Default::default()
        };
        let b = decode(&encode(&collect(&s, Some(home.path())))).unwrap();
        assert_eq!(b.theme, Some(SharedTheme::Custom(draft.clone())));

        let there = TempDir::new("share-there");
        let mut t = Settings::default();
        let out = apply(&b, &mut t, &[], Some(there.path())).unwrap();
        assert_eq!(out.theme_added.as_deref(), Some("Night Owl"));
        let again = apply(&b, &mut t, &[], Some(there.path())).unwrap();
        assert!(again.theme_added.is_none(), "same theme reused");
        assert_eq!(fs::read_dir(there.path()).unwrap().count(), 1);
        assert_eq!(catalog::load_draft(there.path(), t.active_theme.as_deref().unwrap()).unwrap(), draft);
    }
}
