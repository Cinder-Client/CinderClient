//! "customize" on the themes page: changes on top of whatever theme is on, discord's
//! own colours too. part colours + accent go into the spec like a theme's, the sliders
//! run last over the finished colours

use super::{areas, mana, palette, ThemeSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tweaks {
    pub on: bool,
    /// area id -> "#rrggbb", see areas::AREAS
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub areas: BTreeMap<String, String>,
    /// replaces the accent (discord's blurple or the theme's)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    /// -100..100, darker or lighter backgrounds
    pub brightness: i32,
    /// -100..100, greyer or more colourful
    pub saturation: i32,
    /// -100..100, softer or crisper text
    pub contrast: i32,
    /// 0..100, how far the theme's palette goes. None = the theme's own
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strength: Option<u8>,
}

impl Tweaks {
    /// on and changing something
    pub fn active(&self) -> bool {
        self.on
            && (!self.areas.is_empty()
                || self.accent.is_some()
                || self.brightness != 0
                || self.saturation != 0
                || self.contrast != 0
                || self.strength.is_some())
    }

    /// out of range / unknown values dropped, for anything read from a file or a code
    pub fn cleaned(&self) -> Tweaks {
        let ok = |s: &String| mana::parse_color(s).is_some();
        Tweaks {
            on: self.on,
            areas: self
                .areas
                .iter()
                .filter(|(k, v)| areas::get(k).is_some() && ok(v))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            accent: self.accent.clone().filter(ok),
            brightness: self.brightness.clamp(-100, 100),
            saturation: self.saturation.clamp(-100, 100),
            contrast: self.contrast.clamp(-100, 100),
            strength: self.strength.map(|s| s.min(100)),
        }
    }
}

/// the sliders as fractions
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Adjust {
    pub brightness: f32,
    pub saturation: f32,
    pub contrast: f32,
}

impl Adjust {
    pub fn is_none(&self) -> bool {
        *self == Adjust::default()
    }
}

/// `spec` (None = discord's own) with the tweaks on top, None if nothing changes
pub fn apply(spec: Option<ThemeSpec>, t: &Tweaks) -> Option<ThemeSpec> {
    let t = t.cleaned();
    if !t.active() {
        return spec;
    }
    let mut spec = spec.unwrap_or(ThemeSpec {
        mode: None,
        palette: None,
        areas: BTreeMap::new(),
        colors: BTreeMap::new(),
        adjust: Adjust::default(),
    });
    for (k, v) in &t.areas {
        if let Some(c) = mana::parse_color(v) {
            spec.areas.insert(k.clone(), c);
        }
    }
    let accent = t.accent.as_deref().and_then(mana::parse_color);
    if accent.is_some() || t.strength.is_some() {
        let p = spec.palette.get_or_insert(palette::Palette {
            tint: None,
            accent: None,
            strength: palette::DEFAULT_STRENGTH,
        });
        if accent.is_some() {
            p.accent = accent;
        }
        if let Some(s) = t.strength {
            p.strength = s as f32 / 100.0;
        }
    }
    spec.adjust = Adjust {
        brightness: t.brightness as f32 / 100.0,
        saturation: t.saturation as f32 / 100.0,
        contrast: t.contrast as f32 / 100.0,
    };
    Some(spec)
}

const BACKGROUNDS: &[&str] = &["server-list", "channel-list", "chat", "message-box", "popouts"];
const TEXT: &[&str] = &["text", "muted-text"];

fn is_background(token: &str) -> bool {
    (token.starts_with("background-") && !token.starts_with("background-mod"))
        || BACKGROUNDS.iter().any(|a| areas::in_area(a, token))
}

fn is_text(token: &str) -> bool {
    token.starts_with("text-") || TEXT.iter().any(|a| areas::in_area(a, token))
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |v: u32, s: u32| ((v >> s) & 0xff) as f32;
    let m = |s: u32| ((ch(a, s) + (ch(b, s) - ch(a, s)) * t).round().clamp(0.0, 255.0) as u32) << s;
    m(24) | m(16) | m(8) | (a & 0xff)
}

fn saturate(v: u32, s: f32) -> u32 {
    let ch = |sh: u32| ((v >> sh) & 0xff) as f32;
    let (r, g, b) = (ch(24), ch(16), ch(8));
    let grey = 0.299 * r + 0.587 * g + 0.114 * b;
    let f = |c: f32| (grey + (c - grey) * (1.0 + s)).round().clamp(0.0, 255.0) as u32;
    f(r) << 24 | f(g) << 16 | f(b) << 8 | (v & 0xff)
}

/// the sliders over one finished colour
pub fn adjust(v: u32, token: &str, dark: bool, a: &Adjust) -> u32 {
    let mut v = v;
    if a.saturation != 0.0 {
        v = saturate(v, a.saturation);
    }
    if a.brightness != 0.0 && is_background(token) {
        let to = if a.brightness > 0.0 { 0xffff_ff00 } else { 0 };
        v = mix(v, to, a.brightness.abs() * 0.5);
    }
    if a.contrast != 0.0 && is_text(token) {
        // crisper = away from the background, softer = toward middle grey
        let to = match (a.contrast > 0.0, dark) {
            (true, true) => 0xffff_ff00,
            (true, false) => 0,
            (false, _) => 0x8080_8000,
        };
        v = mix(v, to, a.contrast.abs() * 0.7);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_on_changes_nothing() {
        let mut t = Tweaks {
            brightness: 40,
            ..Default::default()
        };
        assert!(apply(None, &t).is_none(), "switched off");
        t.on = true;
        t.brightness = 0;
        assert!(apply(None, &t).is_none(), "on but all neutral");
    }

    #[test]
    fn parts_and_accent_land_in_the_spec() {
        let t = Tweaks {
            on: true,
            areas: [
                ("chat".to_string(), "#112233".to_string()),
                ("nope".to_string(), "#ffffff".to_string()),
            ]
            .into(),
            accent: Some("#ff8a3d".into()),
            strength: Some(140),
            brightness: -300,
            ..Default::default()
        };
        let s = apply(None, &t).unwrap();
        assert_eq!(s.areas.len(), 1);
        assert_eq!(s.areas["chat"], 0x1122_33ff);
        let p = s.palette.unwrap();
        assert_eq!(p.accent, Some(0xff8a_3dff));
        assert_eq!(p.strength, 1.0);
        assert_eq!(s.adjust.brightness, -1.0);
    }

    #[test]
    fn sliders_touch_only_their_kind_of_colour() {
        let a = Adjust {
            brightness: 1.0,
            ..Default::default()
        };
        assert_eq!(adjust(0x0000_00ff, "background-base-lower", true, &a), 0x8080_80ff);
        assert_eq!(adjust(0x0000_00ff, "text-default", true, &a), 0x0000_00ff);
        let a = Adjust {
            contrast: 1.0,
            ..Default::default()
        };
        assert_eq!(adjust(0x6060_6080, "text-muted", true, &a), 0xcfcf_cf80, "alpha kept");
        assert_eq!(adjust(0x6060_60ff, "text-muted", false, &a), 0x1d1d_1dff);
        let a = Adjust {
            saturation: -1.0,
            ..Default::default()
        };
        let grey = adjust(0xff00_00ff, "control-primary-background-default", true, &a);
        assert_eq!(grey >> 24, (grey >> 16) & 0xff, "no colour left");
    }
}
