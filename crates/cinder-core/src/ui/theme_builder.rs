//! theme builder: make or edit a theme without touching json
//!
//! palette (background, accent, strength, mode), colours per area (server list, chat, ...)
//! and optional single colours, a mock discord drawn in the colours it would get (hover a
//! part to find its area, click to colour it), and a live preview in discord while
//! editing. saves a normal theme file in the themes folder

use super::style;
use super::widgets::{self as w, Icon, Kind};
use crate::catalog::{self, PaletteDraft, ThemeDraft};
use crate::themes::{areas::AREAS, ThemeSpec};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Rect, Stroke};
use std::time::{Duration, Instant};

/// changes settle this long before discord gets recoloured
const PREVIEW_AFTER: Duration = Duration::from_millis(450);
const MAX_MATCHES: usize = 8;

/// tokens the mock window is painted with, in Mock order
const MOCK_TOKENS: [&str; 12] = [
    "background-base-lowest",
    "background-base-lower",
    "chat-background",
    "background-surface-high",
    "background-mod-subtle",
    "text-default",
    "text-muted",
    "text-strong",
    "background-brand",
    "text-link",
    "channels-default",
    "chat-input-background",
];

pub(crate) enum Action {
    None,
    /// leave without saving
    Close,
    Save,
    Delete,
    /// show this unsaved theme in discord
    Preview(ThemeSpec),
    /// put back what's chosen in settings
    StopPreview,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Dark,
    Light,
    Both,
}

impl Mode {
    fn of(s: Option<&str>) -> Mode {
        match s {
            Some("light") => Mode::Light,
            None => Mode::Both,
            _ => Mode::Dark,
        }
    }

    fn file(self) -> Option<String> {
        match self {
            Mode::Dark => Some("dark".into()),
            Mode::Light => Some("light".into()),
            Mode::Both => None,
        }
    }
}

// colours

/// rgba as written, unmultiplied (egui's Color32 is premultiplied and rounds)
type Rgba = [u8; 4];

pub(crate) fn parse_hex(s: &str) -> Option<Rgba> {
    let h = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if !(h.len() == 6 || h.len() == 8) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let a = if h.len() == 8 { b(6)? } else { 255 };
    Some([b(0)?, b(2)?, b(4)?, a])
}

pub(crate) fn hex([r, g, b, a]: Rgba) -> String {
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

fn bytes(v: u32) -> Rgba {
    v.to_be_bytes()
}

fn color([r, g, b, a]: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn from_rgba(v: u32) -> Color32 {
    color(bytes(v))
}

fn hsl(h: f32, s: f32, l: f32) -> Color32 {
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let f = |t: f32| {
        let t = t.rem_euclid(1.0);
        let v = if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        };
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    Color32::from_rgb(f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0))
}

/// a text box with a visible frame, brand coloured while typing
pub(crate) fn input(ui: &mut egui::Ui, edit: egui::TextEdit<'_>) -> egui::Response {
    let id = ui.next_auto_id();
    let focused = ui.memory(|m| m.has_focus(id));
    let stroke = if focused {
        style::brand()
    } else {
        w::border_strong()
    };
    egui::Frame::new()
        .fill(w::mix(w::card_fill(), Color32::BLACK, 0.25))
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| ui.add(edit.id(id).frame(false)))
        .inner
}

/// a colour button and its hex, kept in step
#[derive(Clone)]
pub(crate) struct ColorField {
    v: Rgba,
    text: String,
}

impl ColorField {
    fn new(v: Rgba) -> ColorField {
        ColorField { v, text: hex(v) }
    }

    pub(crate) fn of(s: Option<&str>, or: Color32) -> ColorField {
        ColorField::new(s.and_then(parse_hex).unwrap_or(or.to_srgba_unmultiplied()))
    }

    fn c(&self) -> Color32 {
        color(self.v)
    }

    pub(crate) fn hex(&self) -> String {
        hex(self.v)
    }

    fn set(&mut self, c: Color32) {
        self.v = c.to_srgba_unmultiplied();
        self.text = hex(self.v);
    }

    fn set_v(&mut self, v: Rgba) {
        self.v = v;
        self.text = hex(v);
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, alpha: bool) -> bool {
        use egui::color_picker::{color_edit_button_srgba, Alpha};
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size = vec2(44.0, 30.0);
            let mut c = self.c();
            let a = if alpha {
                Alpha::OnlyBlend
            } else {
                Alpha::Opaque
            };
            if color_edit_button_srgba(ui, &mut c, a).changed() {
                self.set(c);
                changed = true;
            }
            let r = input(
                ui,
                egui::TextEdit::singleline(&mut self.text)
                    .desired_width(84.0)
                    .font(egui::FontId::monospace(14.0)),
            );
            if r.changed() {
                if let Some(mut v) = parse_hex(&self.text) {
                    if !alpha {
                        v[3] = 255;
                    }
                    self.v = v;
                    changed = true;
                }
            }
            if r.lost_focus() {
                self.text = hex(self.v);
            }
        });
        changed
    }
}

// the builder

pub(crate) struct Builder {
    /// file stem when editing one of mine
    pub editing: Option<String>,
    name: String,
    author: String,
    description: String,
    mode: Mode,
    palette_on: bool,
    tint: ColorField,
    accent: ColorField,
    strength: f32,
    /// area id -> colour, in AREAS order
    areas: Vec<(&'static str, ColorField)>,
    /// area under the mouse, in the list or the mock (last frame's)
    hot_area: Option<&'static str>,
    next_hot: Option<&'static str>,
    /// picked from the mock, its row flashes
    picked: Option<(&'static str, Instant)>,
    colors: Vec<(String, ColorField)>,
    query: String,
    /// discord's colour names, None outside discord
    tokens: Option<Option<Vec<String>>>,
    pub live: bool,
    changed_at: Option<Instant>,
    previewed_json: Option<String>,
    /// discord shows something unsaved right now
    pub previewed: bool,
    confirm_delete: bool,
    copied_at: Option<Instant>,
    error: Option<String>,
    derived: Option<(String, Option<Vec<Option<u32>>>)>,
    seed: u64,
}

impl Builder {
    pub fn from_draft(d: &ThemeDraft, editing: Option<String>) -> Builder {
        let p = d.palette.clone();
        Builder {
            editing,
            name: d.name.clone(),
            author: d.author.clone().unwrap_or_default(),
            description: d.description.clone().unwrap_or_default(),
            mode: Mode::of(d.mode.as_deref()),
            palette_on: p.is_some(),
            tint: ColorField::of(
                p.as_ref().and_then(|p| p.tint.as_deref()),
                Color32::from_rgb(0x1b, 0x1f, 0x2a),
            ),
            accent: ColorField::of(
                p.as_ref().and_then(|p| p.accent.as_deref()),
                Color32::from_rgb(0xff, 0x8a, 0x3d),
            ),
            strength: p
                .as_ref()
                .and_then(|p| p.strength)
                .unwrap_or(crate::themes::palette::DEFAULT_STRENGTH)
                .clamp(0.0, 1.0),
            areas: AREAS
                .iter()
                .filter_map(|a| {
                    let v = d.areas.get(a.id).and_then(|v| parse_hex(v))?;
                    Some((a.id, ColorField::new(v)))
                })
                .collect(),
            hot_area: None,
            next_hot: None,
            picked: None,
            colors: d
                .colors
                .iter()
                .filter_map(|(k, v)| parse_hex(v).map(|c| (k.clone(), ColorField::new(c))))
                .collect(),
            query: String::new(),
            tokens: None,
            live: true,
            changed_at: Some(Instant::now()),
            previewed_json: None,
            previewed: false,
            confirm_delete: false,
            copied_at: None,
            error: None,
            derived: None,
            seed: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(1)
                | 1,
        }
    }

    /// a new theme, starting from `base`'s colours if given
    pub fn new(base: Option<&ThemeDraft>) -> Builder {
        let mut d = base.cloned().unwrap_or_default();
        d.name = String::new();
        d.author = None;
        d.description = None;
        if d.palette.is_none() && d.colors.is_empty() {
            d.mode = Some("dark".into());
            d.palette = Some(PaletteDraft::default());
        }
        Builder::from_draft(&d, None)
    }

    pub fn name(&self) -> &str {
        self.name.trim()
    }

    pub fn draft(&self) -> ThemeDraft {
        let opt = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
        ThemeDraft {
            name: self.name.trim().to_string(),
            author: opt(&self.author),
            description: opt(&self.description),
            mode: self.mode.file(),
            palette: self.palette_on.then(|| PaletteDraft {
                tint: Some(hex(self.tint.v)),
                accent: Some(hex(self.accent.v)),
                strength: Some((self.strength * 100.0).round() / 100.0),
            }),
            areas: self
                .areas
                .iter()
                .map(|(id, f)| (id.to_string(), hex(f.v)))
                .collect(),
            colors: self
                .colors
                .iter()
                .filter(|(k, _)| !k.trim().is_empty())
                .map(|(k, f)| (k.trim().to_string(), hex(f.v)))
                .collect(),
        }
    }

    fn spec(&self, json: &str) -> Option<ThemeSpec> {
        crate::themes::spec_from_bytes(json.as_bytes()).ok()
    }

    fn touch(&mut self) {
        self.changed_at = Some(Instant::now());
        self.confirm_delete = false;
        self.error = None;
    }

    fn random(&mut self) -> u64 {
        // xorshift, plenty for colours
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }

    fn unit(&mut self) -> f32 {
        (self.random() % 10_000) as f32 / 10_000.0
    }

    fn randomise(&mut self) {
        let h = self.unit();
        let light = self.mode == Mode::Light;
        let (s, l) = if light {
            (0.25 + 0.3 * self.unit(), 0.90 + 0.05 * self.unit())
        } else {
            (0.2 + 0.25 * self.unit(), 0.08 + 0.05 * self.unit())
        };
        self.tint.set(hsl(h, s, l));
        // accent opposite or next to the background's hue
        let off = if self.unit() < 0.5 {
            0.5
        } else {
            0.08 + 0.1 * self.unit()
        };
        let ah = h + off + 0.1 * (self.unit() - 0.5);
        let (s2, l2) = (0.7 + 0.25 * self.unit(), 0.55 + 0.1 * self.unit());
        self.accent.set(hsl(ah, s2, l2));
        self.palette_on = true;
    }

    fn start_from(&mut self, d: &ThemeDraft) {
        if let Some(p) = &d.palette {
            self.palette_on = true;
            if let Some(v) = p.tint.as_deref().and_then(parse_hex) {
                self.tint.set_v(v);
            }
            if let Some(v) = p.accent.as_deref().and_then(parse_hex) {
                self.accent.set_v(v);
            }
            self.strength = p
                .strength
                .unwrap_or(crate::themes::palette::DEFAULT_STRENGTH);
        }
        self.mode = Mode::of(d.mode.as_deref());
    }

    /// starts colouring `id` from what it looks like now
    fn add_area(&mut self, id: &'static str) {
        if self.areas.iter().any(|(a, _)| *a == id) {
            return;
        }
        let Some(area) = crate::themes::areas::get(id) else {
            return;
        };
        let now = area
            .tokens
            .iter()
            .filter(|t| !t.ends_with('*'))
            .find_map(|t| self.derived_one(t))
            .map(|mut v| {
                v[3] = 255;
                v
            })
            .unwrap_or(self.tint.v);
        let at = AREAS.iter().position(|a| a.id == id).unwrap_or(0);
        let i = self
            .areas
            .iter()
            .position(|(a, _)| AREAS.iter().position(|x| x.id == *a).unwrap_or(0) > at)
            .unwrap_or(self.areas.len());
        self.areas.insert(i, (id, ColorField::new(now)));
        self.touch();
    }

    fn tokens(&mut self) -> Option<&Vec<String>> {
        self.tokens
            .get_or_insert_with(crate::themes::token_names)
            .as_ref()
    }

    /// one frame. `busy` = a theme switch is still running
    pub fn show(&mut self, ui: &mut egui::Ui, busy: bool, builtins: &[(String, String)]) -> Action {
        let mut action = Action::None;
        if w::back_link(ui, "Themes").clicked() {
            return Action::Close;
        }
        ui.add_space(10.0);
        let title = if self.editing.is_some() {
            "Edit theme"
        } else {
            "Theme builder"
        };
        w::page_header(
            ui,
            title,
            "Pick a background and an accent and Cinder works out the rest of Discord's colours. Saved themes show up under Your themes.",
            |_| {},
        );

        let wide = ui.available_width() > 860.0;
        if wide {
            ui.columns(2, |cols| {
                cols[0].spacing_mut().item_spacing.y = 16.0;
                cols[1].spacing_mut().item_spacing.y = 16.0;
                self.controls(&mut cols[0], builtins);
                action = self.side(&mut cols[1], busy);
            });
        } else {
            ui.spacing_mut().item_spacing.y = 16.0;
            action = self.side(ui, busy);
            self.controls(ui, builtins);
        }

        self.hot_area = self.next_hot.take();
        if let Action::None = action {
            action = self.maybe_preview(busy);
        }
        if self.changed_at.is_some() || busy {
            ui.ctx().request_repaint_after(Duration::from_millis(120));
        }
        action
    }

    fn maybe_preview(&mut self, busy: bool) -> Action {
        if !self.live || busy {
            return Action::None;
        }
        let Some(t) = self.changed_at else {
            return Action::None;
        };
        if t.elapsed() < PREVIEW_AFTER {
            return Action::None;
        }
        self.changed_at = None;
        let json = self.draft().to_json();
        if self.previewed_json.as_deref() == Some(json.as_str()) {
            return Action::None;
        }
        let Some(spec) = self.spec(&json) else {
            return Action::None;
        };
        self.previewed_json = Some(json);
        self.previewed = true;
        Action::Preview(spec)
    }

    fn controls(&mut self, ui: &mut egui::Ui, builtins: &[(String, String)]) {
        let mut changed = false;
        w::titled_card(ui, "Details", |ui| {
            let field = |ui: &mut egui::Ui, label: &str, s: &mut String, hint: &str| {
                w::text_line(ui, label, w::semibold(13.5), style::text_muted());
                ui.add_space(2.0);
                input(
                    ui,
                    egui::TextEdit::singleline(s)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY)
                        .font(w::regular(15.0)),
                )
                .changed()
            };
            changed |= field(ui, "Name", &mut self.name, "Sunset Glow");
            ui.add_space(8.0);
            changed |= field(ui, "Author", &mut self.author, "Optional");
            ui.add_space(8.0);
            changed |= field(
                ui,
                "Description",
                &mut self.description,
                "Optional, shown on its card",
            );
        });

        w::titled_card(ui, "Colours", |ui| {
            let mut on = self.palette_on;
            if w::toggle_row(
                ui,
                "Recolour everything",
                "Works out all of Discord's colours from a background and an accent. Off: only the single colours below change.",
                &mut on,
                true,
            )
            .changed()
            {
                self.palette_on = on;
                changed = true;
            }
            if self.palette_on {
                ui.add_space(10.0);
                w::divider(ui);
                ui.add_space(10.0);
                let row = |ui: &mut egui::Ui, title: &str, help: &str, f: &mut ColorField| {
                    let mut ch = false;
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width((ui.available_width() - 150.0).max(120.0));
                            w::text_line(ui, title, w::semibold(15.0), w::heading_color());
                            w::paragraph(ui, help, w::regular(13.0), style::text_muted());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ch = f.ui(ui, false);
                        });
                    });
                    ch
                };
                changed |= row(
                    ui,
                    "Background",
                    "The hue of every surface.",
                    &mut self.tint,
                );
                ui.add_space(8.0);
                changed |= row(
                    ui,
                    "Accent",
                    "Takes the place of Discord's blurple.",
                    &mut self.accent,
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    w::text_line(ui, "Strength", w::semibold(15.0), w::heading_color());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        w::text_line(
                            ui,
                            &format!("{:.0}%", self.strength * 100.0),
                            w::semibold(14.0),
                            style::text_muted(),
                        );
                    });
                });
                ui.spacing_mut().slider_width = ui.available_width() - 8.0;
                changed |= ui
                    .add(egui::Slider::new(&mut self.strength, 0.0..=1.0).show_value(false))
                    .changed();
                w::paragraph(
                    ui,
                    "How far surfaces move toward the background colour.",
                    w::regular(13.0),
                    style::text_muted(),
                );
            }
            ui.add_space(10.0);
            w::divider(ui);
            ui.add_space(10.0);
            w::text_line(ui, "Mode", w::semibold(15.0), w::heading_color());
            w::paragraph(
                ui,
                "Which of Discord's themes it's built on. Both: Discord's own choice decides.",
                w::regular(13.0),
                style::text_muted(),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                for (m, label) in [
                    (Mode::Dark, "Dark"),
                    (Mode::Light, "Light"),
                    (Mode::Both, "Both"),
                ] {
                    let kind = if self.mode == m {
                        Kind::Primary
                    } else {
                        Kind::Secondary
                    };
                    if w::button_sized(ui, kind, None, label, 32.0).clicked() && self.mode != m {
                        self.mode = m;
                        changed = true;
                    }
                }
            });
            ui.add_space(12.0);
            w::text_line(ui, "Start from", w::semibold(15.0), w::heading_color());
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                if w::button_sized(ui, Kind::Secondary, Some(Icon::Sparkle), "Random", 30.0)
                    .clicked()
                {
                    self.randomise();
                    changed = true;
                }
                for (id, name) in builtins {
                    if w::button_sized(ui, Kind::Secondary, None, name, 30.0).clicked() {
                        if let Some(d) = crate::paths::themes_dir()
                            .and_then(|dir| catalog::load_draft(&dir, id).ok())
                        {
                            self.start_from(&d);
                            changed = true;
                        }
                    }
                }
            });
        });

        changed |= self.areas_card(ui);

        w::titled_card(ui, "Single colours", |ui| {
            w::paragraph(
                ui,
                "Set any of Discord's colours by name. These win over the background and accent.",
                w::regular(13.5),
                style::text_muted(),
            );
            let mut remove = None;
            for (i, (token, f)) in self.colors.iter_mut().enumerate() {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    w::text_line(ui, token, egui::FontId::monospace(13.5), style::text());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::button_sized(ui, Kind::Secondary, None, "Remove", 30.0).clicked() {
                            remove = Some(i);
                        }
                        changed |= f.ui(ui, true);
                    });
                });
            }
            if let Some(i) = remove {
                self.colors.remove(i);
                changed = true;
            }
            ui.add_space(10.0);
            input(
                ui,
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Find a colour, like background-base-lowest or text-link")
                    .desired_width(f32::INFINITY)
                    .font(w::regular(14.5)),
            );
            let q = self.query.trim().to_lowercase();
            if !q.is_empty() {
                let taken: Vec<String> = self.colors.iter().map(|(k, _)| k.clone()).collect();
                let matches: Option<Vec<String>> = self.tokens().map(|all| {
                    all.iter()
                        .filter(|t| t.contains(&q) && !taken.contains(t))
                        .take(MAX_MATCHES)
                        .cloned()
                        .collect()
                });
                let mut add = None;
                ui.add_space(6.0);
                match matches {
                    Some(m) if m.is_empty() => {
                        w::text_line(
                            ui,
                            "No colour by that name.",
                            w::regular(13.0),
                            style::text_muted(),
                        );
                    }
                    Some(m) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            for t in m {
                                if w::button_sized(ui, Kind::Secondary, Some(Icon::Plus), &t, 28.0)
                                    .clicked()
                                {
                                    add = Some(t);
                                }
                            }
                        });
                    }
                    None => {
                        // outside discord there's no list, take the name as typed
                        if w::button_sized(ui, Kind::Secondary, Some(Icon::Plus), &q, 28.0)
                            .clicked()
                        {
                            add = Some(q.clone());
                        }
                    }
                }
                if let Some(t) = add {
                    let now = self.derived_one(&t).unwrap_or(self.accent.v);
                    self.colors.push((t, ColorField::new(now)));
                    self.query.clear();
                    changed = true;
                }
            }
        });

        if changed {
            self.touch();
        }
    }

    fn areas_card(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let mut add = None;
        let mut remove = None;
        let flash = self
            .picked
            .filter(|(_, t)| t.elapsed() < Duration::from_millis(1600));
        w::titled_card(ui, "Areas", |ui| {
            w::paragraph(
                ui,
                "Colour one part of Discord at a time. Point at the preview to find a part, click it to colour it.",
                w::regular(13.5),
                style::text_muted(),
            );
            ui.add_space(6.0);
            for area in AREAS {
                let set = self.areas.iter().position(|(a, _)| *a == area.id);
                let hot = self.hot_area == Some(area.id);
                let flashing = flash.is_some_and(|(id, _)| id == area.id);
                let fill = if flashing || hot {
                    w::mix(w::card_fill(), style::brand(), if flashing { 0.22 } else { 0.1 })
                } else {
                    Color32::TRANSPARENT
                };
                let row = egui::Frame::new()
                    .fill(fill)
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width((ui.available_width() - 250.0).max(120.0));
                                w::text_line(ui, area.name, w::semibold(14.5), w::heading_color());
                                w::paragraph(ui, area.help, w::regular(12.5), style::text_muted());
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| match set {
                                    Some(i) => {
                                        if w::button_sized(ui, Kind::Secondary, None, "Reset", 30.0)
                                            .on_hover_text("Back to what the palette gives it")
                                            .clicked()
                                        {
                                            remove = Some(i);
                                        }
                                        changed |= self.areas[i].1.ui(ui, true);
                                    }
                                    None => {
                                        if w::button_sized(ui, Kind::Secondary, Some(Icon::Plus), "Colour it", 30.0)
                                            .clicked()
                                        {
                                            add = Some(area.id);
                                        }
                                    }
                                },
                            );
                        });
                    })
                    .response;
                if flashing && flash.is_some_and(|(_, t)| t.elapsed() < Duration::from_millis(100)) {
                    row.scroll_to_me(Some(egui::Align::Center));
                }
                if ui.rect_contains_pointer(row.rect) {
                    self.next_hot = Some(area.id);
                }
            }
        });
        if let Some(i) = remove {
            self.areas.remove(i);
            changed = true;
        }
        if let Some(id) = add {
            self.add_area(id);
            changed = true;
        }
        if flash.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(30));
        }
        changed
    }

    /// what `token` looks like with the theme so far
    fn derived_one(&self, token: &str) -> Option<Rgba> {
        let json = self.draft().to_json();
        let spec = self.spec(&json);
        crate::themes::derived_colors(spec.as_ref(), self.mode == Mode::Light, &[token])?
            .first()
            .copied()
            .flatten()
            .map(bytes)
    }

    fn mock(&mut self) -> Mock {
        let json = self.draft().to_json();
        let key = format!("{json}{}", self.mode == Mode::Light);
        if self.derived.as_ref().map(|d| &d.0) != Some(&key) {
            let spec = self.spec(&json);
            let got = crate::themes::derived_colors(
                spec.as_ref(),
                self.mode == Mode::Light,
                &MOCK_TOKENS,
            );
            self.derived = Some((key, got));
        }
        let fallback = Mock::guess(
            if self.palette_on {
                self.tint.c()
            } else {
                Color32::from_rgb(0x32, 0x33, 0x39)
            },
            if self.palette_on {
                self.accent.c()
            } else {
                Color32::from_rgb(0x58, 0x65, 0xf2)
            },
            self.mode == Mode::Light,
        );
        match self.derived.as_ref().and_then(|d| d.1.as_ref()) {
            Some(v) => fallback.with(v),
            None => {
                // outside discord: guesses plus the colours i know
                let mut m = fallback;
                for (id, f) in &self.areas {
                    let Some(area) = crate::themes::areas::get(id) else {
                        continue;
                    };
                    for (i, t) in MOCK_TOKENS.iter().enumerate() {
                        if area.tokens.contains(t) {
                            m.set(i, f.c());
                        }
                    }
                }
                for (k, f) in &self.colors {
                    if let Some(i) = MOCK_TOKENS.iter().position(|t| t == k) {
                        m.set(i, f.c());
                    }
                }
                m
            }
        }
    }

    fn side(&mut self, ui: &mut egui::Ui, busy: bool) -> Action {
        let mut action = Action::None;
        let mock = self.mock();
        w::titled_card(ui, "Preview", |ui| {
            let width = ui.available_width();
            let (rect, resp) = ui.allocate_exact_size(vec2(width, 300.0), egui::Sense::click());
            let parts = mock_discord(ui.painter(), rect, &mock, self.name(), self.hot_area);
            let under = resp
                .hover_pos()
                .and_then(|p| parts.iter().find(|(_, r)| r.contains(p)))
                .map(|(id, _)| *id);
            if let Some(id) = under {
                self.next_hot = Some(id);
                let name = crate::themes::areas::get(id).map_or(id, |a| a.name);
                let resp = resp.on_hover_text(format!("{name}: click to colour it"));
                if resp.clicked() {
                    self.add_area(id);
                    self.picked = Some((id, Instant::now()));
                }
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.add_space(12.0);
            let mut live = self.live;
            if w::toggle_row(
                ui,
                "Show it in Discord while I edit",
                "Discord itself changes colour as you go. Leaving without saving puts your theme back.",
                &mut live,
                true,
            )
            .changed()
            {
                self.live = live;
                if live {
                    self.previewed_json = None;
                    self.changed_at = Some(Instant::now());
                } else if self.previewed {
                    self.previewed = false;
                    self.previewed_json = None;
                    action = Action::StopPreview;
                }
            }
            if self.live && (busy || self.changed_at.is_some()) {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    w::text_line(
                        ui,
                        "Updating Discord\u{2026}",
                        w::regular(13.0),
                        style::text_muted(),
                    );
                });
            }
        });

        w::titled_card(ui, "Save", |ui| {
            if let Some(e) = &self.error {
                w::banner(ui, Icon::Warning, style::DANGER, e);
                ui.add_space(10.0);
            }
            let file = match &self.editing {
                Some(stem) => format!("Saved as themes\\{stem}.json."),
                None => format!(
                    "Saved as themes\\{}.json in %LocalAppData%\\Cinder.",
                    catalog::slug(&self.name)
                ),
            };
            w::paragraph(ui, &file, w::regular(13.0), style::text_muted());
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                let label = if self.editing.is_some() {
                    "Save changes"
                } else {
                    "Save and apply"
                };
                if w::button(ui, Kind::Primary, Some(Icon::Check), label).clicked() {
                    if self.name().is_empty() {
                        self.error = Some("Give it a name first.".into());
                    } else if !self.palette_on && self.colors.is_empty() && self.areas.is_empty() {
                        self.error = Some(
                            "Switch on \"Recolour everything\", colour an area or add a single colour first."
                                .into(),
                        );
                    } else {
                        action = Action::Save;
                    }
                }
                let copied = self
                    .copied_at
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(2));
                if w::button(
                    ui,
                    Kind::Secondary,
                    None,
                    if copied { "Copied" } else { "Copy as JSON" },
                )
                .on_hover_text("For sharing: others save it as a .json file in their themes folder")
                .clicked()
                {
                    ui.ctx().copy_text(self.draft().to_json());
                    self.copied_at = Some(Instant::now());
                }
                if w::button(ui, Kind::Secondary, None, "Cancel").clicked() {
                    action = Action::Close;
                }
                if self.editing.is_some() {
                    let label = if self.confirm_delete {
                        "Click again to delete"
                    } else {
                        "Delete"
                    };
                    if w::button(ui, Kind::Danger, None, label).clicked() {
                        if self.confirm_delete {
                            action = Action::Delete;
                        } else {
                            self.confirm_delete = true;
                        }
                    }
                }
            });
        });
        action
    }

    pub fn fail(&mut self, e: String) {
        self.error = Some(e);
    }
}

// the mock window

#[derive(Clone, Copy, Debug, PartialEq)]
struct Mock {
    rail: Color32,
    list: Color32,
    chat: Color32,
    card: Color32,
    selected: Color32,
    text: Color32,
    muted: Color32,
    strong: Color32,
    brand: Color32,
    link: Color32,
    channel: Color32,
    input: Color32,
}

impl Mock {
    fn guess(tint: Color32, accent: Color32, light: bool) -> Mock {
        let (shade, lift) = if light {
            (Color32::WHITE, Color32::BLACK)
        } else {
            (Color32::BLACK, Color32::WHITE)
        };
        let ink = if light {
            Color32::from_rgb(0x31, 0x33, 0x38)
        } else {
            Color32::from_rgb(0xdb, 0xde, 0xe1)
        };
        Mock {
            rail: w::mix(tint, shade, 0.35),
            list: w::mix(tint, shade, 0.15),
            chat: tint,
            card: w::mix(tint, lift, 0.07),
            selected: w::mix(tint, lift, 0.12),
            text: ink,
            muted: w::mix(ink, tint, 0.4),
            strong: if light {
                Color32::BLACK
            } else {
                Color32::WHITE
            },
            brand: accent,
            link: w::mix(accent, lift, 0.25),
            channel: w::mix(ink, tint, 0.3),
            input: w::mix(tint, lift, 0.05),
        }
    }

    fn set(&mut self, i: usize, c: Color32) {
        let solid = |under: Color32| {
            let [r, g, b, a] = c.to_srgba_unmultiplied();
            w::mix(under, Color32::from_rgb(r, g, b), a as f32 / 255.0)
        };
        match i {
            0 => self.rail = solid(Color32::BLACK),
            1 => self.list = solid(self.rail),
            2 => self.chat = solid(self.list),
            3 => self.card = solid(self.chat),
            4 => self.selected = solid(self.list),
            5 => self.text = solid(self.chat),
            6 => self.muted = solid(self.chat),
            7 => self.strong = solid(self.chat),
            8 => self.brand = solid(self.chat),
            9 => self.link = solid(self.chat),
            10 => self.channel = solid(self.list),
            11 => self.input = solid(self.chat),
            _ => {}
        }
    }

    fn with(mut self, v: &[Option<u32>]) -> Mock {
        for (i, c) in v.iter().enumerate() {
            if let Some(c) = c {
                self.set(i, from_rgba(*c));
            }
        }
        self
    }
}

/// paints the mock, returns each part's area (smallest first) and outlines `hot`'s
fn mock_discord(
    p: &egui::Painter,
    r: Rect,
    m: &Mock,
    name: &str,
    hot: Option<&str>,
) -> Vec<(&'static str, Rect)> {
    let p = p.with_clip_rect(r);
    let mut parts: Vec<(&'static str, Rect)> = Vec::new();
    p.rect_filled(r, 12, m.rail);
    let font = |s: f32| egui::FontId::proportional(s);

    // server rail
    let rail_w = 58.0;
    for i in 0..5 {
        let c = pos2(r.left() + rail_w / 2.0, r.top() + 34.0 + i as f32 * 46.0);
        let fill = if i == 0 { m.brand } else { m.card };
        p.circle_filled(c, 17.0, fill);
        if i == 1 {
            p.rect_filled(
                Rect::from_center_size(pos2(r.left() + 2.0, c.y), vec2(4.0, 30.0)),
                2,
                m.strong,
            );
        }
    }
    let rail = Rect::from_min_max(r.min, pos2(r.left() + rail_w, r.bottom()));

    // channel list
    let list_w = (r.width() * 0.3).clamp(110.0, 170.0);
    let list = Rect::from_min_max(
        pos2(r.left() + rail_w, r.top() + 8.0),
        pos2(r.left() + rail_w + list_w, r.bottom()),
    );
    p.rect_filled(
        list,
        egui::CornerRadius {
            nw: 10,
            ..Default::default()
        },
        m.list,
    );
    let title = if name.is_empty() { "My server" } else { name };
    p.text(
        list.min + vec2(14.0, 16.0),
        Align2::LEFT_CENTER,
        title,
        font(13.5),
        m.strong,
    );
    p.hline(
        list.x_range(),
        list.top() + 32.0,
        Stroke::new(1.0_f32, w::mix(m.list, m.rail, 0.6)),
    );
    for (i, ch) in ["general", "themes", "memes", "music", "off-topic"]
        .iter()
        .enumerate()
    {
        let y = list.top() + 52.0 + i as f32 * 30.0;
        let row = Rect::from_min_max(
            pos2(list.left() + 8.0, y - 12.0),
            pos2(list.right() - 8.0, y + 12.0),
        );
        let color = if i == 1 {
            p.rect_filled(row, 6, m.selected);
            parts.push(("hover", row));
            m.strong
        } else {
            m.channel
        };
        let t = p.text(
            pos2(row.left() + 8.0, y),
            Align2::LEFT_CENTER,
            format!("# {ch}"),
            font(13.0),
            color,
        );
        if i != 1 {
            parts.push(("muted-text", t.expand(3.0)));
        }
    }

    // chat
    let chat = Rect::from_min_max(pos2(list.right(), r.top() + 8.0), r.max);
    p.rect_filled(chat, 0, m.chat);
    p.text(
        chat.min + vec2(16.0, 16.0),
        Align2::LEFT_CENTER,
        "# themes",
        font(13.5),
        m.strong,
    );
    p.hline(
        chat.x_range(),
        chat.top() + 32.0,
        Stroke::new(1.0_f32, w::mix(m.chat, m.rail, 0.6)),
    );
    let messages: [(&str, &str, bool); 3] = [
        ("Ava", "made a new theme, look at this", false),
        ("Kit", "the accent is so good", false),
        ("Ava", "here it is: my-theme.json", true),
    ];
    for (i, (who, text, link)) in messages.iter().enumerate() {
        let y = chat.top() + 56.0 + i as f32 * 50.0;
        let av = pos2(chat.left() + 30.0, y + 8.0);
        p.circle_filled(av, 15.0, if i == 1 { m.card } else { m.brand });
        let n = p.text(
            pos2(chat.left() + 54.0, y),
            Align2::LEFT_CENTER,
            *who,
            font(13.5),
            m.strong,
        );
        let t = p.text(
            pos2(chat.left() + 54.0, y + 18.0),
            Align2::LEFT_CENTER,
            *text,
            font(13.0),
            if *link { m.link } else { m.text },
        );
        parts.push(("text", n.expand(3.0)));
        parts.push((if *link { "links" } else { "text" }, t.expand(3.0)));
    }
    // message box
    let input = Rect::from_min_max(
        pos2(chat.left() + 14.0, chat.bottom() - 52.0),
        pos2(chat.right() - 14.0, chat.bottom() - 14.0),
    );
    p.rect_filled(input, 8, m.input);
    p.text(
        pos2(input.left() + 14.0, input.center().y),
        Align2::LEFT_CENTER,
        "Message #themes",
        font(13.0),
        m.muted,
    );
    let send = Rect::from_center_size(
        pos2(input.right() - 22.0, input.center().y),
        vec2(26.0, 26.0),
    );
    p.rect_filled(send, 6, m.brand);

    parts.insert(0, ("buttons", send));
    parts.insert(1, ("message-box", input));
    parts.extend([("server-list", rail), ("channel-list", list), ("chat", chat)]);
    if let Some(hot) = hot {
        let glow = style::brand();
        for (_, rect) in parts.iter().filter(|(id, _)| *id == hot) {
            p.rect_stroke(
                rect.shrink(1.0),
                6,
                Stroke::new(2.0_f32, glow),
                egui::StrokeKind::Inside,
            );
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        assert_eq!(hex(parse_hex("#1B1F2A").unwrap()), "#1b1f2a");
        assert_eq!(hex(parse_hex("ff8a3d80").unwrap()), "#ff8a3d80");
        assert!(parse_hex("#12345").is_none());
        assert!(parse_hex("#zzzzzz").is_none());
    }

    #[test]
    fn a_draft_comes_back_the_same() {
        let d = ThemeDraft {
            name: "Sunset".into(),
            author: Some("me".into()),
            description: None,
            mode: Some("light".into()),
            palette: Some(PaletteDraft {
                tint: Some("#f4ece8".into()),
                accent: Some("#e8590c".into()),
                strength: Some(0.6),
            }),
            colors: [("text-link".to_string(), "#c2410c".to_string())].into(),
            areas: [("chat".to_string(), "#fff4ee".to_string())].into(),
        };
        let b = Builder::from_draft(&d, Some("sunset".into()));
        assert_eq!(b.draft(), d);
        assert!(b.spec(&b.draft().to_json()).is_some());
    }

    #[test]
    fn a_new_theme_needs_a_name_and_keeps_the_base_colours() {
        let base = catalog::load_draft(std::path::Path::new("."), "builtin:ember").unwrap();
        let b = Builder::new(Some(&base));
        assert!(b.name().is_empty());
        assert!(b.editing.is_none());
        assert_eq!(
            b.draft().palette,
            base.palette.map(|mut p| {
                p.strength = p
                    .strength
                    .or(Some(crate::themes::palette::DEFAULT_STRENGTH));
                p
            })
        );
    }

    #[test]
    fn random_palettes_stay_dark_or_light() {
        let mut b = Builder::new(None);
        for _ in 0..50 {
            b.randomise();
            let [r, g, bl, _] = b.tint.v;
            assert!((r as u32 + g as u32 + bl as u32) < 3 * 70, "dark tint");
        }
        b.mode = Mode::Light;
        b.randomise();
        let [r, g, bl, _] = b.tint.v;
        assert!((r as u32 + g as u32 + bl as u32) > 3 * 200, "light tint");
    }

    #[test]
    fn the_mock_uses_discords_colours_when_known() {
        let m = Mock::guess(Color32::from_rgb(20, 20, 30), Color32::RED, false);
        let v = vec![
            Some(0x010203ff),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(0x00ff00ff),
        ];
        let got = m.with(&v);
        assert_eq!(got.rail, Color32::from_rgb(1, 2, 3));
        assert_eq!(got.brand, Color32::from_rgb(0, 255, 0));
        assert_eq!(got.list, m.list, "unknown stays guessed");
    }
}
