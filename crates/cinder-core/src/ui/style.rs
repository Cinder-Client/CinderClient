//! Visual style: colours taken from Phoenix's own theme tokens, as the active
//! Cinder theme changed them, so Cinder's pages look like part of Discord.

use eframe::egui::{self, Color32, CornerRadius, FontId, Stroke, TextStyle};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

// Phoenix Dark theme token values (from its embedded mana theme JSON): what
// the colours are until a Cinder theme changes Discord's (see `refresh`).
const DEFAULTS: [(&str, Color32); 8] = [
    ("app-frame-background", Color32::from_rgb(0x25, 0x26, 0x2a)),
    (
        "background-base-lowest",
        Color32::from_rgb(0x2c, 0x2d, 0x32),
    ),
    ("background-base-lower", Color32::from_rgb(0x32, 0x33, 0x39)),
    ("background-base-low", Color32::from_rgb(0x36, 0x37, 0x3e)),
    ("background-accent", Color32::from_rgb(0x41, 0x42, 0x4a)),
    ("background-brand", Color32::from_rgb(0x58, 0x65, 0xf2)),
    ("text-default", Color32::from_rgb(0xdb, 0xde, 0xe1)),
    ("text-muted", Color32::from_rgb(0x94, 0x9b, 0xa4)),
];
const FRAME_I: usize = 0;
const SIDEBAR_I: usize = 1;
const CONTENT_I: usize = 2;
const CARD_I: usize = 3;
const ACCENT_I: usize = 4;
const BRAND_I: usize = 5;
const TEXT_I: usize = 6;
const TEXT_MUTED_I: usize = 7;

/// The colours in use, as RGBA, in [`DEFAULTS`] order.
static COLORS: [AtomicU32; 8] = {
    let mut a = [const { AtomicU32::new(0) }; 8];
    let mut i = 0;
    while i < 8 {
        let [r, g, b, x] = DEFAULTS[i].1.to_array();
        a[i] = AtomicU32::new(u32::from_be_bytes([r, g, b, x]));
        i += 1;
    }
    a
};
/// The theme generation [`COLORS`] were read at (`u64::MAX`: never).
static SEEN: AtomicU64 = AtomicU64::new(u64::MAX);

fn color(i: usize) -> Color32 {
    let [r, g, b, _] = COLORS[i].load(Ordering::Relaxed).to_be_bytes();
    Color32::from_rgb(r, g, b)
}

pub fn frame_bg() -> Color32 {
    color(FRAME_I)
}
pub fn sidebar() -> Color32 {
    color(SIDEBAR_I)
}
/// The page background (Discord's `background-base-lower`).
pub fn content() -> Color32 {
    color(CONTENT_I)
}
pub fn card_bg() -> Color32 {
    color(CARD_I)
}
pub fn accent() -> Color32 {
    color(ACCENT_I)
}
pub fn brand() -> Color32 {
    color(BRAND_I)
}
pub fn text() -> Color32 {
    color(TEXT_I)
}
pub fn text_muted() -> Color32 {
    color(TEXT_MUTED_I)
}

/// Take Discord's colours as the active theme left them, and return the
/// theme generation they're from: each egui context re-applies [`apply`]
/// when it changes.
pub fn refresh() -> u64 {
    let generation = crate::themes::generation();
    if SEEN.load(Ordering::Relaxed) != generation {
        let names: Vec<&str> = DEFAULTS.iter().map(|d| d.0).collect();
        let now = crate::themes::current_colors(&names);
        for (i, (_, default)) in DEFAULTS.iter().enumerate() {
            let v = now.as_ref().and_then(|v| v[i]).unwrap_or_else(|| {
                let [r, g, b, a] = default.to_array();
                u32::from_be_bytes([r, g, b, a])
            });
            COLORS[i].store(v, Ordering::Relaxed);
        }
        SEEN.store(generation, Ordering::Relaxed);
    }
    generation
}

/// `a` moved `t` of the way to `b`.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

pub const WARN: Color32 = Color32::from_rgb(0xf0, 0xb2, 0x32);
pub const DANGER: Color32 = Color32::from_rgb(0xf2, 0x3f, 0x43);
pub const OK: Color32 = Color32::from_rgb(0x23, 0xa5, 0x59);

/// Fonts from Windows' own font folder for what egui's built-in fonts lack,
/// which Discord names often have: symbols (`︱`, `・`, `★`), emoji (in one
/// colour), Chinese and Japanese, and Korean. Read once; missing ones are
/// skipped.
fn fallback_fonts() -> &'static [(String, Arc<egui::FontData>)] {
    const FILES: [&str; 4] = ["seguisym.ttf", "seguiemj.ttf", "msyh.ttc", "malgun.ttf"];
    static FONTS: OnceLock<Vec<(String, Arc<egui::FontData>)>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let dir = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "C:\\Windows".into())
            .join("Fonts");
        FILES
            .iter()
            .filter_map(|f| {
                let bytes = std::fs::read(dir.join(f)).ok()?;
                Some((
                    format!("windows-{f}"),
                    Arc::new(egui::FontData::from_owned(bytes)),
                ))
            })
            .collect()
    })
}

/// The font families for semibold and bold text (Segoe UI's, when Windows
/// has them; otherwise the regular font).
pub const SEMIBOLD: &str = "cinder-semibold";
pub const BOLD: &str = "cinder-bold";

/// A font loaded from Windows' font folder: its name and data.
type Font = (String, Arc<egui::FontData>);

/// Segoe UI, Windows' own interface font, in its regular, semibold and bold
/// weights: (font name, data) for each that loads.
fn segoe_fonts() -> &'static [Option<Font>; 3] {
    const FILES: [&str; 3] = ["segoeui.ttf", "seguisb.ttf", "segoeuib.ttf"];
    static FONTS: OnceLock<[Option<Font>; 3]> = OnceLock::new();
    FONTS.get_or_init(|| {
        let dir = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "C:\\Windows".into())
            .join("Fonts");
        FILES.map(|f| {
            let bytes = std::fs::read(dir.join(f)).ok()?;
            Some((format!("windows-{f}"), Arc::new(egui::FontData::from_owned(bytes))))
        })
    })
}

/// Add Segoe UI and [`fallback_fonts`] to `ctx`, once.
fn install_fonts(ctx: &egui::Context) {
    let done = egui::Id::new("cinder-fallback-fonts");
    if ctx.data(|d| d.get_temp::<bool>(done)).unwrap_or(false) {
        return;
    }
    let mut defs = egui::FontDefinitions::default();
    let [regular, semibold, bold] = segoe_fonts();
    if let Some((name, data)) = regular {
        defs.font_data.insert(name.clone(), data.clone());
        defs.families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, name.clone());
    }
    let base = defs
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for (family, font) in [(SEMIBOLD, semibold), (BOLD, bold)] {
        let mut list = base.clone();
        if let Some((name, data)) = font {
            defs.font_data.insert(name.clone(), data.clone());
            list.insert(0, name.clone());
        }
        defs.families
            .insert(egui::FontFamily::Name(family.into()), list);
    }
    for (name, data) in fallback_fonts() {
        defs.font_data.insert(name.clone(), data.clone());
        for family in [
            egui::FontFamily::Proportional,
            egui::FontFamily::Monospace,
            egui::FontFamily::Name(SEMIBOLD.into()),
            egui::FontFamily::Name(BOLD.into()),
        ] {
            defs.families.entry(family).or_default().push(name.clone());
        }
    }
    ctx.set_fonts(defs);
    ctx.data_mut(|d| d.insert_temp(done, true));
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    refresh();
    let (content, card, accent, brand, text) = (content(), card_bg(), accent(), brand(), text());
    let light = content.r() as u32 + content.g() as u32 + content.b() as u32 > 3 * 128;
    let mut v = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    v.panel_fill = content;
    v.window_fill = content;
    v.extreme_bg_color = frame_bg();
    v.faint_bg_color = card;
    v.override_text_color = Some(text);
    v.selection.bg_fill = brand;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.hyperlink_color = Color32::from_rgb(0x00, 0xa8, 0xfc);
    v.text_edit_bg_color = Some(if light {
        mix(content, Color32::BLACK, 0.04)
    } else {
        mix(content, Color32::WHITE, 0.035)
    });

    let r = CornerRadius::same(8);
    let hovered = mix(accent, text, 0.1);
    v.widgets.noninteractive.bg_fill = card;
    v.widgets.noninteractive.weak_bg_fill = card;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, accent);
    v.widgets.inactive.bg_fill = accent;
    v.widgets.inactive.weak_bg_fill = accent;
    v.widgets.inactive.corner_radius = r;
    v.widgets.hovered.bg_fill = hovered;
    v.widgets.hovered.weak_bg_fill = hovered;
    v.widgets.hovered.corner_radius = r;
    v.widgets.active.bg_fill = brand;
    v.widgets.active.weak_bg_fill = brand;
    v.widgets.active.corner_radius = r;
    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 7.0);
        s.spacing.interact_size.y = 30.0;
        s.text_styles.insert(
            TextStyle::Heading,
            FontId::new(22.0, egui::FontFamily::Name(BOLD.into())),
        );
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(15.0));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles
            .insert(TextStyle::Small, FontId::proportional(12.0));
    });
}

#[cfg(test)]
mod font_tests {
    #[test]
    fn windows_fallback_fonts_load() {
        let fonts = super::fallback_fonts();
        // Every Windows 10/11 has Segoe UI Symbol.
        assert!(
            fonts.iter().any(|(n, _)| n == "windows-seguisym.ttf"),
            "{:?}",
            fonts.iter().map(|f| &f.0).collect::<Vec<_>>()
        );
        let ctx = eframe::egui::Context::default();
        super::install_fonts(&ctx);
        super::install_fonts(&ctx); // once is enough; a second call is a no-op
        let _ = ctx.run(Default::default(), |ctx| {
            eframe::egui::CentralPanel::default()
                .show(ctx, |ui| ui.label("#🎮︱chat ・ 한국어 中文"));
        });
    }
}
