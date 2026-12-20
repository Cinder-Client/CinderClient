//! settings a plugin declares under "settings" in its plugin.json
//!
//! cinder draws them on the plugin's page, keeps the values in settings.json and
//! hands them to the plugin (setting-get + the cinder.settings-changed event).
//! values are always checked against the spec, a hand edited settings.json can't
//! give a plugin something its plugin.json doesn't allow

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_SETTINGS: usize = 64;
pub const MAX_TEXT: usize = 10_000;
const DEFAULT_TEXT: usize = 500;
const MAX_OPTIONS: usize = 64;
/// event a plugin gets when one of its settings changes
pub const CHANGED_EVENT: &str = "cinder.settings-changed";

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// a title between groups, no value
    Heading,
    Toggle {
        default: bool,
    },
    Text {
        default: String,
        max: usize,
        placeholder: String,
        multiline: bool,
    },
    /// a slider when both ends are set, a number box otherwise
    Number {
        default: f64,
        min: Option<f64>,
        max: Option<f64>,
        step: Option<f64>,
        unit: String,
    },
    Colour {
        default: String,
        alpha: bool,
    },
    Select {
        default: String,
        /// (value, label)
        options: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    /// empty for a heading
    pub id: String,
    pub label: String,
    pub help: String,
    pub kind: Kind,
}

impl Spec {
    pub fn default_value(&self) -> Value {
        match &self.kind {
            Kind::Heading => Value::Null,
            Kind::Toggle { default } => Value::Bool(*default),
            Kind::Text { default, .. } => Value::String(default.clone()),
            Kind::Number { default, .. } => number(*default),
            Kind::Colour { default, .. } => Value::String(default.clone()),
            Kind::Select { default, .. } => Value::String(default.clone()),
        }
    }

    /// `v` made to fit, None if it can't be (wrong type, unknown option...)
    pub fn check(&self, v: &Value) -> Option<Value> {
        match &self.kind {
            Kind::Heading => None,
            Kind::Toggle { .. } => v.as_bool().map(Value::Bool),
            Kind::Text { max, .. } => v.as_str().map(|s| Value::String(cut(s, *max))),
            Kind::Number { min, max, step, .. } => {
                let mut n = v.as_f64().filter(|n| n.is_finite())?;
                if let (Some(s), Some(lo)) = (step, min) {
                    n = lo + ((n - lo) / s).round() * s;
                } else if let Some(s) = step {
                    n = (n / s).round() * s;
                }
                if let Some(lo) = min {
                    n = n.max(*lo);
                }
                if let Some(hi) = max {
                    n = n.min(*hi);
                }
                Some(number(n))
            }
            Kind::Colour { alpha, .. } => v.as_str().and_then(|s| colour(s, *alpha)).map(Value::String),
            Kind::Select { options, .. } => v
                .as_str()
                .filter(|s| options.iter().any(|(o, _)| o == s))
                .map(|s| Value::String(s.to_string())),
        }
    }
}

/// whole numbers stay whole in the json
fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        json!(n as i64)
    } else {
        // trims float noise from step rounding (0.30000000000000004)
        let n = (n * 1e9).round() / 1e9;
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// "#rrggbb" / "#rrggbbaa" (alpha only if allowed), lowercased
pub fn colour(s: &str, alpha: bool) -> Option<String> {
    let h = s.trim().strip_prefix('#')?;
    let ok = h.bytes().all(|b| b.is_ascii_hexdigit());
    match h.len() {
        6 if ok => Some(format!("#{}", h.to_ascii_lowercase())),
        8 if ok && alpha => Some(format!("#{}", h.to_ascii_lowercase())),
        8 if ok => Some(format!("#{}", h[..6].to_ascii_lowercase())),
        _ => None,
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn text(o: &Map<String, Value>, key: &str) -> String {
    o.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

fn opt_f64(o: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite())
            .map(Some)
            .ok_or_else(|| format!("\"{key}\" must be a number")),
    }
}

/// the "settings" list of a plugin.json
pub fn parse(v: &Value) -> Result<Vec<Spec>, String> {
    let list = v.as_array().ok_or("\"settings\" must be a list")?;
    if list.len() > MAX_SETTINGS {
        return Err(format!("\"settings\" can have up to {MAX_SETTINGS} entries"));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (i, item) in list.iter().enumerate() {
        let spec = parse_one(item).map_err(|e| format!("setting {}: {e}", i + 1))?;
        if !spec.id.is_empty() && !seen.insert(spec.id.clone()) {
            return Err(format!("setting \"{}\" is listed twice", spec.id));
        }
        out.push(spec);
    }
    Ok(out)
}

fn parse_one(v: &Value) -> Result<Spec, String> {
    let o = v.as_object().ok_or("must be an object")?;
    let ty = text(o, "type");
    let label = text(o, "label");
    let help = text(o, "help");
    if ty == "heading" {
        if label.is_empty() {
            return Err("a heading needs a \"label\"".into());
        }
        return Ok(Spec {
            id: String::new(),
            label,
            help,
            kind: Kind::Heading,
        });
    }
    let id = text(o, "id");
    if !valid_id(&id) {
        return Err(format!(
            "\"id\" must be letters, digits, '-', '_' or '.' (got \"{id}\")"
        ));
    }
    let label = if label.is_empty() { id.clone() } else { label };
    let default = o.get("default");
    let kind = match ty.as_str() {
        "toggle" => Kind::Toggle {
            default: match default {
                None => false,
                Some(d) => d.as_bool().ok_or("\"default\" must be true or false")?,
            },
        },
        "text" => {
            let max = match o.get("max") {
                None => DEFAULT_TEXT,
                Some(m) => m
                    .as_u64()
                    .filter(|m| (1..=MAX_TEXT as u64).contains(m))
                    .ok_or(format!("\"max\" must be 1 to {MAX_TEXT}"))? as usize,
            };
            let default = match default {
                None => String::new(),
                Some(d) => d.as_str().ok_or("\"default\" must be text")?.to_string(),
            };
            Kind::Text {
                default: cut(&default, max),
                max,
                placeholder: text(o, "placeholder"),
                multiline: o.get("multiline").and_then(Value::as_bool).unwrap_or(false),
            }
        }
        "number" | "slider" => {
            let (min, max, step) = (opt_f64(o, "min")?, opt_f64(o, "max")?, opt_f64(o, "step")?);
            if let (Some(lo), Some(hi)) = (min, max) {
                if lo >= hi {
                    return Err("\"min\" must be below \"max\"".into());
                }
            }
            if step.is_some_and(|s| s <= 0.0) {
                return Err("\"step\" must be above 0".into());
            }
            let d = match default {
                None => min.unwrap_or(0.0),
                Some(d) => d
                    .as_f64()
                    .filter(|n| n.is_finite())
                    .ok_or("\"default\" must be a number")?,
            };
            if min.is_some_and(|lo| d < lo) || max.is_some_and(|hi| d > hi) {
                return Err("\"default\" is outside min..max".into());
            }
            Kind::Number {
                default: d,
                min,
                max,
                step,
                unit: text(o, "unit"),
            }
        }
        "colour" | "color" => {
            let alpha = o.get("alpha").and_then(Value::as_bool).unwrap_or(false);
            let default = match default {
                None => "#ffffff".to_string(),
                Some(d) => d
                    .as_str()
                    .and_then(|s| colour(s, alpha))
                    .ok_or("\"default\" must be a colour like \"#ff8a3d\"")?,
            };
            Kind::Colour { default, alpha }
        }
        "select" => {
            let raw = o
                .get("options")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
                .ok_or("a select needs \"options\"")?;
            if raw.len() > MAX_OPTIONS {
                return Err(format!("up to {MAX_OPTIONS} options"));
            }
            let mut options: Vec<(String, String)> = Vec::new();
            for opt in raw {
                // "value" or {"value": .., "label": ..}
                let (value, label) = match opt {
                    Value::String(s) => (s.clone(), s.clone()),
                    Value::Object(m) => {
                        let value = text(m, "value");
                        let label = text(m, "label");
                        let label = if label.is_empty() { value.clone() } else { label };
                        (value, label)
                    }
                    _ => return Err("options must be text or {\"value\", \"label\"}".into()),
                };
                if value.is_empty() || options.iter().any(|(v, _)| *v == value) {
                    return Err("option values must be set and different".into());
                }
                options.push((value, label));
            }
            let default = match default {
                None => options[0].0.clone(),
                Some(d) => {
                    let d = d.as_str().ok_or("\"default\" must be one of the options")?;
                    if !options.iter().any(|(v, _)| v == d) {
                        return Err("\"default\" must be one of the options".into());
                    }
                    d.to_string()
                }
            };
            Kind::Select { default, options }
        }
        "" => return Err("missing \"type\"".into()),
        other => {
            return Err(format!(
                "unknown type \"{other}\" (toggle, text, number, slider, colour, select or heading)"
            ))
        }
    };
    Ok(Spec {
        id,
        label,
        help,
        kind,
    })
}

/// every setting's value: the stored one if it still fits, else the default
pub fn values(specs: &[Spec], stored: Option<&BTreeMap<String, Value>>) -> BTreeMap<String, Value> {
    specs
        .iter()
        .filter(|s| !s.id.is_empty())
        .map(|s| {
            let v = stored
                .and_then(|m| m.get(&s.id))
                .and_then(|v| s.check(v))
                .unwrap_or_else(|| s.default_value());
            (s.id.clone(), v)
        })
        .collect()
}

/// payload of the changed event
pub fn changed_event(id: &str, value: &Value) -> String {
    json!({ "id": id, "value": value }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn specs() -> Vec<Spec> {
        parse(&json!([
            {"type": "heading", "label": "Look"},
            {"id": "on", "type": "toggle", "label": "On", "default": true},
            {"id": "name", "type": "text", "max": 5, "default": "hi"},
            {"id": "size", "type": "slider", "min": 0, "max": 10, "step": 0.5, "default": 4},
            {"id": "tint", "type": "color", "default": "#FF8A3D"},
            {"id": "mode", "type": "select", "options": ["a", {"value": "b", "label": "Bee"}]}
        ]))
        .unwrap()
    }

    #[test]
    fn a_full_list_parses() {
        let s = specs();
        assert_eq!(s.len(), 6);
        assert_eq!(s[0].kind, Kind::Heading);
        assert_eq!(s[2].label, "name");
        assert!(matches!(&s[4].kind, Kind::Colour { default, .. } if default == "#ff8a3d"));
        assert!(matches!(&s[5].kind, Kind::Select { default, options } if default == "a" && options[1].1 == "Bee"));
    }

    #[test]
    fn bad_lists_say_what_is_wrong() {
        for (v, part) in [
            (json!({}), "must be a list"),
            (json!([{"type": "toggle"}]), "\"id\""),
            (json!([{"id": "a", "type": "dial"}]), "unknown type"),
            (json!([{"id": "a", "type": "toggle"}, {"id": "a", "type": "text"}]), "twice"),
            (json!([{"id": "a", "type": "slider", "min": 5, "max": 1}]), "below"),
            (json!([{"id": "a", "type": "slider", "min": 0, "max": 1, "default": 3}]), "outside"),
            (json!([{"id": "a", "type": "select", "options": ["x"], "default": "y"}]), "one of"),
            (json!([{"id": "a", "type": "colour", "default": "red"}]), "colour"),
        ] {
            let e = parse(&v).unwrap_err();
            assert!(e.contains(part), "{e} should mention {part}");
        }
    }

    #[test]
    fn stored_values_are_checked_against_the_spec() {
        let s = specs();
        let stored: BTreeMap<String, Value> = [
            ("on", json!("yes")),
            ("name", json!("toolongname")),
            ("size", json!(7.3)),
            ("tint", json!("#12345678")),
            ("mode", json!("zzz")),
            ("gone", json!(1)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let v = values(&s, Some(&stored));
        assert_eq!(v.len(), 5);
        assert_eq!(v["on"], json!(true));
        assert_eq!(v["name"], json!("toolo"));
        assert_eq!(v["size"], json!(7.5));
        assert_eq!(v["tint"], json!("#123456"));
        assert_eq!(v["mode"], json!("a"));
        assert_eq!(values(&s, None)["size"], json!(4));
    }

    #[test]
    fn the_event_carries_id_and_value() {
        assert_eq!(changed_event("size", &json!(2)), r#"{"id":"size","value":2}"#);
    }
}
