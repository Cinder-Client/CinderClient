//! Finds installed themes and plugins.
//!
//! **Themes** are `themes\<id>.json`. The format mirrors one entry of the theme
//! list Phoenix itself embeds (from its `mana-gpui-tokens` crate): colour
//! tokens such as `background-base-lowest` mapped to `#rrggbb` / `#rrggbbaa`.
//! A Cinder theme lists only the tokens it changes.
//!
//! **Plugins** are folders, `plugins\<id>\plugin.json` (+ the plugin's code).
//!
//! A broken file is still listed, with its problems, so the user can see why it
//! does nothing instead of wondering where it went.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- themes ---

#[derive(Debug, Clone)]
pub struct ThemeEntry {
    /// File stem, or `builtin:<id>`; what `Settings::active_theme` stores.
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    /// `"dark"` or `"light"`: which of Discord's base themes it changes.
    pub mode: Option<String>,
    /// Number of valid explicit colour overrides.
    pub colors: usize,
    /// It has a palette (tint/accent), so it recolours everything.
    pub palette: bool,
    /// Ships with Cinder.
    pub builtin: bool,
    /// The palette's tint and accent, for a preview swatch.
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
    colors: BTreeMap<String, String>,
}

#[derive(Deserialize, Clone, Default)]
pub struct PaletteFile {
    pub tint: Option<String>,
    pub accent: Option<String>,
    pub strength: Option<f32>,
}

/// Everything needed to apply a theme.
pub struct ThemeSource {
    pub mode: Option<String>,
    pub palette: Option<PaletteFile>,
    pub colors: BTreeMap<String, String>,
}

pub fn read_theme_source(bytes: &[u8]) -> Result<ThemeSource, String> {
    let f: ThemeFile =
        serde_json::from_slice(bytes).map_err(|e| format!("not valid theme JSON: {e}"))?;
    Ok(ThemeSource {
        mode: f.mode,
        palette: f.palette,
        colors: f.colors,
    })
}

/// The themes that ship with Cinder, in display order.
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
    if file.colors.is_empty() && !entry.palette {
        entry
            .problems
            .push("no \"palette\" or \"colors\" listed".into());
    }
    entry
}
/// `#rrggbb` or `#rrggbbaa`, as Phoenix's own theme JSON uses.
pub fn is_valid_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Token names are lowercase kebab-case (`background-base-lowest`).
fn is_valid_token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// An example theme: a palette (which recolours everything) plus explicit
/// overrides for two tokens. Token names are Phoenix's own.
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
/// Write `example.json` into `dir` unless it already exists. Returns its path.
pub fn write_example_theme(dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = dir.join("example.json");
    if !path.exists() {
        fs::write(&path, EXAMPLE_THEME)?;
    }
    Ok(path)
}

// --------------------------------------------------------------- plugins ---

/// The plugin interface version Cinder runs (`cinder:plugin@0.1.0`).
pub const PLUGIN_API: &str = "0.1";

#[derive(Debug, Clone)]
pub struct PluginEntry {
    /// Folder name; what `Settings::enabled_plugins` stores.
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    /// The component to run (`main` in plugin.json, default `plugin.wasm`).
    pub main: PathBuf,
    /// Permissions the plugin asks for; the user grants them one by one.
    pub permissions: Vec<String>,
    /// Events the plugin wants (`*` for all).
    pub events: Vec<String>,
    /// Why it can't run, if it can't.
    pub problems: Vec<String>,
}

#[derive(Deserialize)]
struct PluginManifest {
    name: Option<String>,
    version: Option<String>,
    author: Option<String>,
    description: Option<String>,
    main: Option<String>,
    /// The plugin interface version it was built for, e.g. "0.1".
    api: Option<String>,
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    events: Vec<String>,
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

/// A plugin id is its folder name; it also names its storage file.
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
    match m.api.as_deref() {
        Some(PLUGIN_API) => {}
        Some(other) => entry.problems.push(format!(
            "made for plugin API {other}; this Cinder runs {PLUGIN_API}"
        )),
        None => entry.problems.push(format!(
            "plugin.json doesn't say which plugin API it uses (\"api\": \"{PLUGIN_API}\")"
        )),
    }
    // The component must be a file inside the plugin's own folder.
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

// ---------------------------------------------------------------- shared ---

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
        write_example_theme(dir.path()).unwrap();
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
    fn example_theme_is_not_overwritten() {
        let dir = TempDir::new("themes-example");
        let p = dir.path().join("example.json");
        fs::write(&p, "mine").unwrap();
        write_example_theme(dir.path()).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "mine");
    }

    #[test]
    fn plugins_need_a_manifest_and_their_component() {
        let dir = TempDir::new("plugins-scan");
        let good = dir.path().join("hello");
        fs::create_dir_all(&good).unwrap();
        fs::write(
            good.join("plugin.json"),
            br#"{"name":"Hello","version":"0.1.0","author":"me","api":"0.1","permissions":["future:thing"],"events":["cinder.theme-changed"]}"#,
        )
        .unwrap();
        fs::write(good.join("plugin.wasm"), b"").unwrap();
        fs::create_dir_all(dir.path().join("empty")).unwrap();
        fs::write(dir.path().join("stray.wasm"), b"").unwrap();
        let old = dir.path().join("old");
        fs::create_dir_all(&old).unwrap();
        fs::write(
            old.join("plugin.json"),
            br#"{"api":"9.0","main":"../escape.wasm"}"#,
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
        let old = plugins.iter().find(|p| p.id == "old").unwrap();
        assert_eq!(old.problems.len(), 2, "{:?}", old.problems);
        assert!(old.problems[0].contains("plugin API 9.0"));
        assert!(old.problems[1].contains("must be a file in the plugin's folder"));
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
