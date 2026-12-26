//! finds installed themes and plugins
//!
//! themes: themes\<id>.json, same shape as one entry of phoenix's own theme list
//! (mana-gpui-tokens): token -> #rrggbb / #rrggbbaa, only the ones it changes
//! plugins: plugins\<id>\plugin.json + the wasm
//!
//! broken files still get listed with their problems so it's clear why they do nothing

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

// themes

#[derive(Debug, Clone)]
pub struct ThemeEntry {
    /// file stem or builtin:<id>, what active_theme stores
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub mode: Option<String>,
    pub colors: usize,
    /// has a palette (tint/accent) so it recolours everything
    pub palette: bool,
    pub builtin: bool,
    pub swatch: Vec<String>,
    pub problems: Vec<String>,
}

#[derive(Deserialize)]
struct ThemeFile {
    name: Option<String>,
    author: Option<String>,
    description: Option<String>,
    mode: Option<String>,
    palette: Option<PaletteFile>,
    #[serde(default)]
    areas: BTreeMap<String, String>,
    #[serde(default)]
    colors: BTreeMap<String, String>,
}

#[derive(Deserialize, Clone, Default)]
pub struct PaletteFile {
    pub tint: Option<String>,
    pub accent: Option<String>,
    pub strength: Option<f32>,
}

pub struct ThemeSource {
    pub mode: Option<String>,
    pub palette: Option<PaletteFile>,
    pub areas: BTreeMap<String, String>,
    pub colors: BTreeMap<String, String>,
}

pub fn read_theme_source(bytes: &[u8]) -> Result<ThemeSource, String> {
    let f: ThemeFile =
        serde_json::from_slice(bytes).map_err(|e| format!("not valid theme JSON: {e}"))?;
    Ok(ThemeSource {
        mode: f.mode,
        palette: f.palette,
        areas: f.areas,
        colors: f.colors,
    })
}

pub fn builtin_themes() -> Vec<ThemeEntry> {
    crate::themes::builtin::BUILTINS
        .iter()
        .map(|b| {
            let mut e = parse_theme(
                &format!("{}{}", crate::themes::builtin::PREFIX, b.id),
                b.json.as_bytes(),
            );
            e.builtin = true;
            e
        })
        .collect()
}

pub fn scan_themes(dir: &Path) -> Vec<ThemeEntry> {
    let mut out: Vec<ThemeEntry> = files_with_ext(dir, "json")
        .into_iter()
        .filter_map(|p| {
            let id = p.file_stem()?.to_string_lossy().into_owned();
            let bytes = fs::read(&p).ok()?;
            Some(parse_theme(&id, &bytes))
        })
        .collect();
    out.sort_by_key(|t| t.name.to_lowercase());
    out
}

pub fn parse_theme(id: &str, bytes: &[u8]) -> ThemeEntry {
    let mut entry = ThemeEntry {
        id: id.to_string(),
        name: id.to_string(),
        author: None,
        description: None,
        mode: None,
        colors: 0,
        palette: false,
        builtin: false,
        swatch: Vec::new(),
        problems: Vec::new(),
    };
    let file: ThemeFile = match serde_json::from_slice(bytes) {
        Ok(f) => f,
        Err(e) => {
            entry.problems.push(format!("not valid theme JSON: {e}"));
            return entry;
        }
    };
    if let Some(n) = file.name.filter(|n| !n.trim().is_empty()) {
        entry.name = n;
    }
    entry.author = file.author;
    entry.description = file.description;

    match file.mode.as_deref() {
        None | Some("dark") | Some("light") => {}
        Some(other) => entry
            .problems
            .push(format!("mode \"{other}\" should be \"dark\" or \"light\"")),
    }
    entry.mode = file.mode;

    if let Some(p) = &file.palette {
        for (what, value) in [("tint", &p.tint), ("accent", &p.accent)] {
            match value {
                Some(v) if is_valid_color(v) => {
                    entry.palette = true;
                    entry.swatch.push(v.clone());
                }
                Some(v) => entry
                    .problems
                    .push(format!("palette {what} \"{v}\" isn't a #rrggbb colour")),
                None => {}
            }
        }
        if let Some(s) = p.strength {
            if !(0.0..=1.0).contains(&s) {
                entry
                    .problems
                    .push(format!("palette strength {s} should be between 0 and 1"));
            }
        }
    }

    let mut bad = Vec::new();
    for (token, value) in &file.colors {
        if is_valid_token(token) && is_valid_color(value) {
            entry.colors += 1;
        } else {
            bad.push(format!("{token}: {value}"));
        }
    }
    if !bad.is_empty() {
        let shown: Vec<_> = bad.iter().take(3).cloned().collect();
        let more = if bad.len() > 3 {
            format!(" (+{} more)", bad.len() - 3)
        } else {
            String::new()
        };
        entry
            .problems
            .push(format!("invalid colours: {}{more}", shown.join(", ")));
    }
    let mut bad_areas = Vec::new();
    for (area, value) in &file.areas {
        if crate::themes::areas::get(area).is_some() && is_valid_color(value) {
            entry.colors += 1;
        } else {
            bad_areas.push(format!("{area}: {value}"));
        }
    }
    if !bad_areas.is_empty() {
        entry
            .problems
            .push(format!("invalid areas: {}", bad_areas.join(", ")));
    }
    if file.colors.is_empty() && file.areas.is_empty() && !entry.palette {
        entry
            .problems
            .push("no \"palette\" or \"colors\" listed".into());
    }
    entry
}
pub fn is_valid_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// example: a palette plus two explicit token overrides
pub const EXAMPLE_THEME: &str = r##"{
  "name": "My theme (example)",
  "author": "You",
  "description": "Example theme. Copy this file, then change the palette or add colours.",
  "mode": "dark",
  "palette": {
    "tint": "#1b1f2a",
    "accent": "#ff8a3d",
    "strength": 0.85
  },
  "colors": {
    "background-base-lowest": "#141821ff",
    "app-frame-background": "#10131aff"
  }
}
"##;

// theme builder

/// a theme as the builder edits it, same shape as the files
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThemeDraft {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette: Option<PaletteDraft>,
    /// area id -> colour, see themes::areas
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub areas: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PaletteDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f32>,
}

impl ThemeDraft {
    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into());
        s.push('\n');
        s
    }
}

/// builtin:<id> or a file stem
pub fn load_draft(dir: &Path, id: &str) -> Result<ThemeDraft, String> {
    let bytes = match crate::themes::builtin::get(id) {
        Some(json) => json.as_bytes().to_vec(),
        None => fs::read(dir.join(format!("{id}.json"))).map_err(|e| e.to_string())?,
    };
    serde_json::from_slice(&bytes).map_err(|e| format!("not valid theme JSON: {e}"))
}

/// file stem from a theme name: lowercase letters, digits and dashes
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "my-theme".into()
    } else {
        out
    }
}

/// writes the draft. `stem` keeps an existing file, else a free one from the name.
/// returns the stem
pub fn save_draft(dir: &Path, stem: Option<&str>, d: &ThemeDraft) -> io::Result<String> {
    fs::create_dir_all(dir)?;
    let stem = match stem {
        Some(s) => s.to_string(),
        None => {
            let base = slug(&d.name);
            let mut s = base.clone();
            let mut n = 2;
            while dir.join(format!("{s}.json")).exists() {
                s = format!("{base}-{n}");
                n += 1;
            }
            s
        }
    };
    let path = dir.join(format!("{stem}.json"));
    let tmp = dir.join(format!("{stem}.json.tmp"));
    fs::write(&tmp, d.to_json())?;
    fs::rename(&tmp, &path)?;
    Ok(stem)
}

pub fn delete_theme(dir: &Path, stem: &str) -> io::Result<()> {
    fs::remove_file(dir.join(format!("{stem}.json")))
}

// plugins

/// plugin api version (cinder:plugin@0.1.0)
pub const PLUGIN_API: &str = "0.1";

/// permission to put text on the clipboard
pub const CLIPBOARD: &str = "clipboard";
/// permission to see and change the user's own status
pub const STATUS: &str = "status";
/// permission to ask whether apps are running
pub const APPS: &str = "apps";

/// what a permission's switch says
pub fn permission_text(p: &str) -> (String, &'static str) {
    if let Some(host) = p.strip_prefix(crate::web::PERMISSION) {
        return (
            format!("Connect to {host}"),
            "Send things to this site, get things from it, and open its pages in your browser.",
        );
    }
    if p == CLIPBOARD {
        return (
            "Copy text".into(),
            "Put text on your clipboard. It can't read what's on it.",
        );
    }
    if p == STATUS {
        return (
            "Change your status".into(),
            "See whether you're Online, Idle, on Do Not Disturb or Invisible, and switch between them.",
        );
    }
    if p == APPS {
        return (
            "Check for apps".into(),
            "Ask whether apps it names are open on this PC. It can't see the others.",
        );
    }
    use crate::discord_data::world;
    let known = match p {
        world::PLACE => (
            "See what's open",
            "Which server, channel or DM you're looking at. No messages.",
        ),
        world::SERVERS => (
            "See your servers",
            "Their names, channels, roles, and the members Discord has loaded, with who's online.",
        ),
        world::VOICE_MEMBERS => (
            "See who's in voice channels",
            "In all your servers, and when someone joins or leaves.",
        ),
        world::FRIENDS => (
            "See your friends",
            "Your friend list, and when friends go online or offline.",
        ),
        world::MESSAGES => (
            "Read new messages",
            "Each message you get from now on, in your servers and DMs: its text, who sent it and where. Nothing from before.",
        ),
        _ => ("", ""),
    };
    if !known.0.is_empty() {
        return (known.0.into(), known.1);
    }
    (
        p.into(),
        "This version of Cinder doesn't know this one, so it does nothing.",
    )
}

/// one of these only works once discord's startup data went by
pub fn needs_startup_data(granted: &std::collections::BTreeSet<String>) -> bool {
    use crate::discord_data::world;
    [world::SERVERS, world::VOICE_MEMBERS, world::FRIENDS]
        .iter()
        .any(|p| granted.contains(*p))
}

/// it can see things about people and connect to sites
pub fn could_share_data(permissions: &[String]) -> bool {
    use crate::discord_data::world;
    let data = [
        world::PLACE,
        world::SERVERS,
        world::VOICE_MEMBERS,
        world::FRIENDS,
        world::MESSAGES,
    ];
    permissions.iter().any(|p| data.contains(&p.as_str()))
        && permissions
            .iter()
            .any(|p| p.starts_with(crate::web::PERMISSION))
}

#[derive(Debug, Clone)]
pub struct PluginEntry {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub main: PathBuf,
    pub permissions: Vec<String>,
    pub events: Vec<String>,
    /// what the plugin lets people change, from "settings"
    pub settings: Vec<crate::plugin_settings::Spec>,
    pub problems: Vec<String>,
}

#[derive(Deserialize)]
struct PluginManifest {
    name: Option<String>,
    version: Option<String>,
    author: Option<String>,
    description: Option<String>,
    main: Option<String>,
    api: Option<String>,
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    events: Vec<String>,
    settings: Option<serde_json::Value>,
}

pub fn scan_plugins(dir: &Path) -> Vec<PluginEntry> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PluginEntry> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            read_plugin(&id, &e.path())
        })
        .collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// folder name, also names its storage file
pub fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        && !id.starts_with('.')
}

pub fn read_plugin(id: &str, folder: &Path) -> PluginEntry {
    let mut entry = PluginEntry {
        id: id.to_string(),
        name: id.to_string(),
        version: None,
        author: None,
        description: None,
        main: folder.join("plugin.wasm"),
        permissions: Vec::new(),
        events: Vec::new(),
        settings: Vec::new(),
        problems: Vec::new(),
    };
    if !valid_plugin_id(id) {
        entry
            .problems
            .push("the folder name may only use letters, digits, '-', '_' and '.'".into());
    }
    let manifest = folder.join("plugin.json");
    let m = match fs::read(&manifest) {
        Err(_) => {
            entry.problems.push("missing plugin.json".into());
            return entry;
        }
        Ok(bytes) => match serde_json::from_slice::<PluginManifest>(&bytes) {
            Err(e) => {
                entry
                    .problems
                    .push(format!("plugin.json is not valid: {e}"));
                return entry;
            }
            Ok(m) => m,
        },
    };
    if let Some(n) = m.name.filter(|n| !n.trim().is_empty()) {
        entry.name = n;
    }
    entry.version = m.version;
    entry.author = m.author;
    entry.description = m.description;
    entry.permissions = m.permissions;
    entry.events = m.events;
    for p in &entry.permissions {
        let Some(host) = p.strip_prefix(crate::web::PERMISSION) else {
            continue;
        };
        if let Err(e) = crate::web::check_host(host) {
            entry
                .problems
                .push(format!("permission \"{p}\" in plugin.json: {e}"));
        }
    }
    if let Some(v) = &m.settings {
        match crate::plugin_settings::parse(v) {
            Ok(specs) => entry.settings = specs,
            Err(e) => entry.problems.push(format!("\"settings\" in plugin.json: {e}")),
        }
    }
    match m.api.as_deref() {
        Some(PLUGIN_API) => {}
        Some(other) => entry.problems.push(format!(
            "made for plugin API {other}; this Cinder runs {PLUGIN_API}"
        )),
        None => entry.problems.push(format!(
            "plugin.json doesn't say which plugin API it uses (\"api\": \"{PLUGIN_API}\")"
        )),
    }
    // the wasm has to sit inside the plugin's own folder
    let main = m.main.unwrap_or_else(|| "plugin.wasm".into());
    let inside = Path::new(&main)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    if !inside {
        entry.problems.push(format!(
            "\"main\" must be a file in the plugin's folder, not {main}"
        ));
    } else {
        entry.main = folder.join(&main);
        if !entry.main.is_file() {
            entry.problems.push(format!("missing {main}"));
        }
    }
    entry
}

fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(ext))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn web_permissions_have_to_name_a_public_site() {
        let d = TempDir::new("web-permissions");
        std::fs::write(d.path().join("plugin.wasm"), b"x").unwrap();
        let problems = |p: &str| {
            let json = format!(r#"{{"api":"0.1","permissions":["{p}"]}}"#);
            std::fs::write(d.path().join("plugin.json"), json).unwrap();
            read_plugin("x", d.path()).problems
        };
        for ok in ["web:api.example.com", "clipboard", "example:thing"] {
            assert!(problems(ok).is_empty(), "{ok}");
        }
        for bad in ["web:", "web:*.example.com", "web:192.168.0.1", "web:discord.com"] {
            assert_eq!(problems(bad).len(), 1, "{bad}");
        }
        assert_eq!(permission_text("web:a.com").0, "Connect to a.com");
        assert_eq!(permission_text("friends").0, "See your friends");
        let l = |p: &[&str]| p.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        assert!(could_share_data(&l(&["friends", "web:a.com"])));
        assert!(!could_share_data(&l(&["clipboard", "web:a.com"])));
        assert!(!could_share_data(&l(&["friends", "servers"])));
    }

    #[test]
    fn colors_accept_phoenix_formats_only() {
        assert!(is_valid_color("#5865f2ff"));
        assert!(is_valid_color("#5865F2"));
        assert!(!is_valid_color("5865f2"));
        assert!(!is_valid_color("#5865f"));
        assert!(!is_valid_color("#5865f2f"));
        assert!(!is_valid_color("#zz65f2"));
        assert!(!is_valid_color("red"));
    }

    #[test]
    fn example_theme_is_clean() {
        let t = parse_theme("example", EXAMPLE_THEME.as_bytes());
        assert!(t.problems.is_empty(), "{:?}", t.problems);
        assert_eq!(t.name, "My theme (example)");
        assert_eq!(t.colors, 2);
        assert!(t.palette);
        assert_eq!(t.swatch, ["#1b1f2a", "#ff8a3d"]);
        assert_eq!(t.mode.as_deref(), Some("dark"));
    }

    #[test]
    fn builtin_themes_are_clean_palettes() {
        let all = builtin_themes();
        assert!(all.len() >= 8);
        for t in &all {
            assert!(t.problems.is_empty(), "{}: {:?}", t.id, t.problems);
            assert!(t.builtin && t.palette, "{}", t.id);
            assert!(t.id.starts_with("builtin:"), "{}", t.id);
            assert!(
                matches!(t.mode.as_deref(), Some("dark") | Some("light")),
                "{}",
                t.id
            );
            assert!(crate::themes::builtin::get(&t.id).is_some(), "{}", t.id);
        }
    }

    #[test]
    fn palette_problems_are_reported() {
        let t = parse_theme(
            "x",
            br##"{"palette":{"tint":"navy","accent":"#123456","strength":3}}"##,
        );
        assert!(t.palette, "the valid accent still counts");
        assert_eq!(t.problems.len(), 2, "{:?}", t.problems);
    }

    #[test]
    fn broken_json_is_listed_with_a_problem() {
        let t = parse_theme("oops", b"{ nope");
        assert_eq!(t.name, "oops");
        assert!(t.problems[0].starts_with("not valid theme JSON"));
    }

    #[test]
    fn bad_colours_and_mode_are_reported() {
        let t = parse_theme(
            "x",
            br##"{"mode":"neon","colors":{"background-brand":"#fff","ok-token":"#000000","Bad Token":"#000000"}}"##,
        );
        assert_eq!(t.colors, 1);
        assert_eq!(t.problems.len(), 2, "{:?}", t.problems);
        assert!(t.problems.iter().any(|p| p.contains("neon")));
        assert!(t.problems.iter().any(|p| p.contains("background-brand")));
    }

    #[test]
    fn scan_finds_json_themes_only() {
        let dir = TempDir::new("themes-scan");
        fs::write(dir.path().join("example.json"), EXAMPLE_THEME).unwrap();
        fs::write(dir.path().join("notes.txt"), "hi").unwrap();
        fs::write(
            dir.path().join("b.JSON"),
            br##"{"name":"Aardvark","colors":{"x":"#000000"}}"##,
        )
        .unwrap();
        let themes = scan_themes(dir.path());
        let names: Vec<_> = themes.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Aardvark", "My theme (example)"]);
    }

    #[test]
    fn slugs_are_file_safe() {
        assert_eq!(slug("  Sunset Glow!! v2 "), "sunset-glow-v2");
        assert_eq!(slug("Ünïcode ☕"), "n-code");
        assert_eq!(slug("***"), "my-theme");
        assert!(slug(&"a".repeat(200)).len() <= 48);
    }

    #[test]
    fn drafts_save_load_and_get_free_names() {
        let dir = TempDir::new("themes-drafts");
        let d = ThemeDraft {
            name: "Sunset Glow".into(),
            author: Some("me".into()),
            mode: Some("dark".into()),
            palette: Some(PaletteDraft {
                tint: Some("#201418".into()),
                accent: Some("#ff7a59".into()),
                strength: Some(0.8),
            }),
            colors: [("text-link".to_string(), "#ffb199".to_string())].into(),
            ..ThemeDraft::default()
        };
        let a = save_draft(dir.path(), None, &d).unwrap();
        let b = save_draft(dir.path(), None, &d).unwrap();
        assert_eq!((a.as_str(), b.as_str()), ("sunset-glow", "sunset-glow-2"));
        assert_eq!(load_draft(dir.path(), &a).unwrap(), d);
        // the saved file is a normal theme
        let t = parse_theme(&a, &fs::read(dir.path().join("sunset-glow.json")).unwrap());
        assert!(t.problems.is_empty(), "{:?}", t.problems);
        assert!(t.palette);
        // editing keeps the file
        let mut e = d.clone();
        e.name = "Renamed".into();
        assert_eq!(save_draft(dir.path(), Some(&a), &e).unwrap(), a);
        assert_eq!(load_draft(dir.path(), &a).unwrap().name, "Renamed");
        delete_theme(dir.path(), &b).unwrap();
        assert!(!dir.path().join("sunset-glow-2.json").exists());
        // built-ins load as drafts too
        assert_eq!(
            load_draft(dir.path(), "builtin:ember").unwrap().name,
            "Ember"
        );
    }

    #[test]
    fn plugins_need_a_manifest_and_their_component() {
        let dir = TempDir::new("plugins-scan");
        let good = dir.path().join("hello");
        fs::create_dir_all(&good).unwrap();
        fs::write(
            good.join("plugin.json"),
            br#"{"name":"Hello","version":"0.1.0","author":"me","api":"0.1","permissions":["future:thing"],"events":["cinder.theme-changed"],"settings":[{"id":"loud","type":"toggle","default":true}]}"#,
        )
        .unwrap();
        fs::write(good.join("plugin.wasm"), b"").unwrap();
        fs::create_dir_all(dir.path().join("empty")).unwrap();
        fs::write(dir.path().join("stray.wasm"), b"").unwrap();
        let old = dir.path().join("old");
        fs::create_dir_all(&old).unwrap();
        fs::write(
            old.join("plugin.json"),
            br#"{"api":"9.0","main":"../escape.wasm","settings":[{"type":"dial"}]}"#,
        )
        .unwrap();
        let bad_name = dir.path().join("bad name");
        fs::create_dir_all(&bad_name).unwrap();

        let plugins = scan_plugins(dir.path());
        assert_eq!(plugins.len(), 4);
        let empty = plugins.iter().find(|p| p.id == "empty").unwrap();
        assert_eq!(empty.problems, ["missing plugin.json"]);
        let hello = plugins.iter().find(|p| p.id == "hello").unwrap();
        assert_eq!(hello.name, "Hello");
        assert!(hello.problems.is_empty(), "{:?}", hello.problems);
        assert_eq!(hello.main, good.join("plugin.wasm"));
        assert_eq!(hello.permissions, ["future:thing"]);
        assert_eq!(hello.events, ["cinder.theme-changed"]);
        assert_eq!(hello.settings.len(), 1);
        assert_eq!(hello.settings[0].id, "loud");
        let old = plugins.iter().find(|p| p.id == "old").unwrap();
        assert_eq!(old.problems.len(), 3, "{:?}", old.problems);
        assert!(old.problems[0].contains("\"settings\" in plugin.json"));
        assert!(old.problems[1].contains("plugin API 9.0"));
        assert!(old.problems[2].contains("must be a file in the plugin's folder"));
        let bad = plugins.iter().find(|p| p.id == "bad name").unwrap();
        assert!(bad.problems[0].contains("folder name"));
    }

    #[test]
    fn missing_dirs_scan_empty() {
        let dir = TempDir::new("missing");
        assert!(scan_themes(&dir.path().join("none")).is_empty());
        assert!(scan_plugins(&dir.path().join("none")).is_empty());
    }
}
