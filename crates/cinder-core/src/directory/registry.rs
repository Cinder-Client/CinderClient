//! the site's registry: what's listed and what got taken down. one bad entry gets
//! skipped, it doesn't take the whole list with it

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Kind {
    Plugin,
    Theme,
}

impl Kind {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Kind::Plugin => "plugin",
            Kind::Theme => "theme",
        }
    }

    pub(crate) fn plural(self) -> &'static str {
        match self {
            Kind::Plugin => "plugins",
            Kind::Theme => "themes",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Registry {
    pub plugins: Vec<Item>,
    pub themes: Vec<Item>,
    pub removed: Vec<Removed>,
    /// entries that didn't parse
    pub skipped: usize,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Item {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub author_url: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub min_cinder_version: Option<String>,
    #[serde(default)]
    pub merged_sha: Option<String>,
    #[serde(default, deserialize_with = "ids")]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub official: bool,
    #[serde(default)]
    pub download: Option<Download>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub(crate) struct Download {
    pub url: String,
    pub format: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Removed {
    pub id: String,
    /// none = whichever has that id
    pub kind: Option<Kind>,
}

impl Removed {
    pub(crate) fn hits(&self, kind: Kind, id: &str) -> bool {
        self.kind.is_none_or(|k| k == kind) && self.id.eq_ignore_ascii_case(id)
    }
}

/// a list of ids, as plain strings or objects with an "id"
fn ids<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let v: Vec<Value> = Option::deserialize(d)?.unwrap_or_default();
    Ok(v.iter().filter_map(id_of).collect())
}

fn id_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("id")?.as_str().map(str::to_string),
        _ => None,
    }
}

fn kind_of(v: &Value) -> Option<Kind> {
    let o = v.as_object()?;
    let k = o.get("type").or_else(|| o.get("kind"))?.as_str()?;
    match k.to_ascii_lowercase().trim_end_matches('s') {
        "plugin" => Some(Kind::Plugin),
        "theme" => Some(Kind::Theme),
        _ => None,
    }
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Registry, String> {
    let v: Value =
        serde_json::from_slice(bytes).map_err(|e| format!("the list isn't valid JSON: {e}"))?;
    let schema = v.get("schemaVersion").and_then(Value::as_u64);
    if schema != Some(1) {
        return Err(format!(
            "the list uses schema {}, this Cinder reads schema 1",
            schema.map_or("(none)".into(), |s| s.to_string())
        ));
    }
    let mut r = Registry::default();
    let mut items = |key: &str| -> Vec<Item> {
        let list = v.get(key).and_then(Value::as_array);
        let mut out = Vec::new();
        for e in list.into_iter().flatten() {
            match Item::deserialize(e) {
                Ok(i) if crate::catalog::valid_plugin_id(&i.id) => out.push(i),
                _ => r.skipped += 1,
            }
        }
        out
    };
    let plugins = items("plugins");
    let themes = items("themes");
    r.plugins = plugins;
    r.themes = themes;
    // removed: ids, or {id, type} objects, or {plugins: [...], themes: [...]}
    match v.get("removed") {
        Some(Value::Array(a)) => {
            r.removed = a
                .iter()
                .filter_map(|e| {
                    Some(Removed {
                        id: id_of(e)?,
                        kind: kind_of(e),
                    })
                })
                .collect();
        }
        Some(Value::Object(o)) => {
            for (key, kind) in [("plugins", Kind::Plugin), ("themes", Kind::Theme)] {
                for e in o.get(key).and_then(Value::as_array).into_iter().flatten() {
                    if let Some(id) = id_of(e) {
                        r.removed.push(Removed {
                            id,
                            kind: Some(kind),
                        });
                    }
                }
            }
        }
        _ => {}
    }
    Ok(r)
}

impl Registry {
    pub(crate) fn items(&self, kind: Kind) -> &[Item] {
        match kind {
            Kind::Plugin => &self.plugins,
            Kind::Theme => &self.themes,
        }
    }

    pub(crate) fn find(&self, kind: Kind, id: &str) -> Option<&Item> {
        self.items(kind)
            .iter()
            .find(|i| i.id.eq_ignore_ascii_case(id))
    }

    pub(crate) fn is_removed(&self, kind: Kind, id: &str) -> bool {
        self.removed.iter().any(|r| r.hits(kind, id))
    }
}

/// "1.2.3", "v1.2", "1.2.3-beta" -> (1, 2, 3). the part after - or + is ignored
pub(crate) fn version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let s = s.split(['-', '+']).next()?;
    let mut parts = s.split('.');
    let mut n = || -> Option<u64> {
        match parts.next() {
            None => Some(0),
            Some(p) => p.parse().ok(),
        }
    };
    let v = (n()?, n()?, n()?);
    parts.next().is_none().then_some(v)
}

/// whether `a` is newer than `b`, false when either doesn't parse
pub(crate) fn newer(a: &str, b: &str) -> bool {
    matches!((version(a), version(b)), (Some(x), Some(y)) if x > y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: &str = r#"{"schemaVersion":1,"updatedAt":"2026-12-20T20:37:28.407Z","repository":{"owner":"Cinder-Client","name":"CinderClient","url":"https://github.com/Cinder-Client/CinderClient"},"plugins":[{"id":"anonymise-file-names","name":"Anonymise File Names","author":"Cinder","authorUrl":null,"summary":"Replace outgoing attachment filenames with randomized names while preserving their extensions.","version":"1.0.0","minCinderVersion":null,"mergedSha":null,"prNumber":null,"path":"plugins/anonymise-file-names/","dependencies":[],"official":true,"updatedAt":"2026-12-20T20:37:27.922Z","download":null}],"themes":[],"removed":[]}"#;

    #[test]
    fn reads_the_live_list() {
        let r = parse(LIVE.as_bytes()).unwrap();
        assert_eq!(r.plugins.len(), 1);
        let p = &r.plugins[0];
        assert_eq!(p.id, "anonymise-file-names");
        assert!(p.official && p.download.is_none() && p.author_url.is_none());
        assert_eq!(p.version.as_deref(), Some("1.0.0"));
        assert!(r.themes.is_empty() && r.removed.is_empty());
        assert_eq!(r.skipped, 0);
    }

    #[test]
    fn downloads_dependencies_and_removals() {
        let j = r#"{"schemaVersion":1,
          "plugins":[
            {"id":"a","name":"A","version":"1.2.0","minCinderVersion":"0.0.9","mergedSha":"0123456789abcdef0123456789abcdef01234567",
             "dependencies":["b",{"id":"c","version":"1"}],
             "download":{"url":"/api/plugins/a/commits/0123456789abcdef0123456789abcdef01234567/download","format":"zip","sha256":"ab","size":12}},
            {"id":"../bad","name":"Bad"},
            {"name":"no id"}],
          "themes":[{"id":"t","name":"T","download":{"url":"https://raw.githubusercontent.com/x","format":"json","sha256":null,"size":null}}],
          "removed":["old", {"id":"gone","type":"theme"}, 5]}"#;
        let r = parse(j.as_bytes()).unwrap();
        assert_eq!(r.skipped, 2, "a bad id and a missing id");
        let a = &r.plugins[0];
        assert_eq!(a.dependencies, ["b", "c"]);
        let d = a.download.as_ref().unwrap();
        assert_eq!((d.format.as_str(), d.size), ("zip", Some(12)));
        assert_eq!(r.themes[0].download.as_ref().unwrap().sha256, None);
        assert!(r.is_removed(Kind::Plugin, "old") && r.is_removed(Kind::Theme, "OLD"));
        assert!(r.is_removed(Kind::Theme, "gone") && !r.is_removed(Kind::Plugin, "gone"));
        assert!(r.find(Kind::Plugin, "A").is_some());
    }

    #[test]
    fn another_schema_is_refused() {
        assert!(parse(br#"{"schemaVersion":2,"plugins":[]}"#).is_err());
        assert!(parse(b"<html>").is_err());
    }

    #[test]
    fn versions_compare() {
        assert_eq!(version("1.2.3"), Some((1, 2, 3)));
        assert_eq!(version("v0.0.9"), Some((0, 0, 9)));
        assert_eq!(version("2"), Some((2, 0, 0)));
        assert_eq!(version("1.0.0-beta.1"), Some((1, 0, 0)));
        assert_eq!(version("1.x"), None);
        assert_eq!(version("1.2.3.4"), None);
        assert!(newer("0.0.10", "0.0.9"));
        assert!(!newer("1.0.0", "1.0.0"));
        assert!(!newer("junk", "1.0.0"));
    }
}
