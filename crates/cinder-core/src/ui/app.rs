//! settings pages: plugins grid + per plugin page, message log, themes, about

use super::widgets::{self as w, Icon, Kind};
use super::{style, Page};
use crate::catalog::{self, PluginEntry, ThemeEntry};
use crate::settings::Settings;
use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, Rect, RichText, Sense, Stroke, StrokeKind, UiBuilder,
};
use super::theme_builder::ColorField;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

mod desktop_icon;
mod directory;
mod toasts;

const RESCAN_EVERY: Duration = Duration::from_secs(2);
/// a plugin colour is saved once the picker sits still this long
const SETTLE: Duration = Duration::from_millis(300);
/// page column max width, min side room, top gap. discord settings vs own window
const EMBEDDED_WIDTH: f32 = 1080.0;
const EMBEDDED_SIDE: f32 = 40.0;
const EMBEDDED_TOP: f32 = 48.0;
const WINDOW_SIDE: f32 = 32.0;
const WINDOW_TOP: f32 = 30.0;
const GAP: f32 = 16.0;
const PLUGIN_CARD_H: f32 = 262.0;
const THEME_CARD_H: f32 = 268.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Enabled,
    Running,
    Disabled,
}

enum CardAction {
    Toggle(bool),
    Open,
}

pub struct SettingsApp {
    page: Page,
    settings: Settings,
    themes: Vec<ThemeEntry>,
    plugins: Vec<PluginEntry>,
    last_scan: Option<Instant>,
    /// one line feedback at the top, eg a failed save
    message: Option<(String, egui::Color32)>,
    builtins: Vec<ThemeEntry>,
    /// live theme switch in flight: theme id + where the result lands
    live_pending: Option<(Option<String>, Receiver<LiveOutcome>)>,
    live_last: Option<(Option<String>, LiveOutcome)>,
    style_generation: u64,
    log_open: bool,
    log_entries: Vec<crate::message_log::Entry>,
    log_generation: u64,
    plugin_open: Option<String>,
    query: String,
    filter: Filter,
    show_format: bool,
    /// the theme builder replaces the themes page while open
    builder: Option<super::theme_builder::Builder>,
    icon_picker: desktop_icon::Picker,
    /// builder preview switch in flight
    preview_pending: Option<Receiver<LiveOutcome>>,
    /// plugin settings being edited, (plugin, setting) -> what's typed / dragged / picked
    plugin_text: HashMap<(String, String), String>,
    plugin_num: HashMap<(String, String), f64>,
    plugin_colours: HashMap<(String, String), ColorField>,
    /// last colour change not saved yet (pickers change every frame)
    plugin_dirty: Option<Instant>,
    /// customize changed, applied live once it sits still
    tweak_dirty: Option<Instant>,
    /// share code box on the about page + what it would import
    share_text: String,
    share_preview: Option<Result<crate::share::Bundle, String>>,
    share_copied: Option<Instant>,
    /// the directory list instead of what's installed
    browse: Option<crate::directory::Kind>,
    dir_query: String,
}

type LiveOutcome = Result<crate::themes::LiveResult, String>;

/// an old one-line message as a notification: "couldn't x: why" splits in two
fn split_message(msg: &str, kind: crate::notifications::Kind) -> (String, String) {
    use crate::notifications::Kind as N;
    if let Some((head, rest)) = msg.split_once(": ") {
        if head.chars().count() <= 60 && !rest.trim().is_empty() {
            return (head.to_string(), rest.to_string());
        }
    }
    if msg.chars().count() <= 60 {
        return (msg.to_string(), String::new());
    }
    let title = match kind {
        N::Error => "Something went wrong",
        N::Warning => "Heads up",
        N::Success => "Done",
        N::Info => "Cinder",
    };
    (title.to_string(), msg.to_string())
}

impl SettingsApp {
    pub fn new() -> SettingsApp {
        SettingsApp {
            page: Page::Plugins,
            settings: Settings::load(),
            themes: Vec::new(),
            plugins: Vec::new(),
            last_scan: None,
            message: None,
            builtins: catalog::builtin_themes(),
            live_pending: None,
            live_last: None,
            style_generation: u64::MAX,
            log_open: false,
            log_entries: Vec::new(),
            log_generation: u64::MAX,
            plugin_open: None,
            query: String::new(),
            filter: Filter::All,
            show_format: false,
            builder: None,
            icon_picker: Default::default(),
            preview_pending: None,
            plugin_text: HashMap::new(),
            plugin_num: HashMap::new(),
            plugin_colours: HashMap::new(),
            plugin_dirty: None,
            tweak_dirty: None,
            share_text: String::new(),
            share_preview: None,
            share_copied: None,
            browse: None,
            dir_query: String::new(),
        }
    }

    fn rescan(&mut self) {
        self.flush_plugin_settings();
        let tweaking = self.tweak_dirty.map(|_| self.settings.theme_tweaks.clone());
        // discord settings page and the window each hold a copy, saves are instant so reload keeps both in sync
        self.settings = Settings::load();
        if let Some(t) = tweaking {
            self.settings.theme_tweaks = t;
        }
        self.themes = crate::paths::themes_dir()
            .map(|d| catalog::scan_themes(&d))
            .unwrap_or_default();
        self.plugins = crate::paths::plugins_dir()
            .map(|d| catalog::scan_plugins(&d))
            .unwrap_or_default();
        self.last_scan = Some(Instant::now());
    }

    fn save(&mut self) {
        // keep what got toggled elsewhere (composer toggle) as it is on disk
        let disk = Settings::load();
        self.settings.anonymise_paused = disk.anonymise_paused;
        self.settings.spotify_folded = disk.spotify_folded;
        match self.settings.save() {
            Ok(()) => {}
            Err(e) => {
                log::warn!("settings: save failed: {e}");
                self.message = Some((format!("Couldn't save settings: {e}"), style::DANGER));
            }
        }
    }

    fn open_folder(&mut self, dir: Option<PathBuf>) {
        let Some(dir) = dir else { return };
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| {
            std::process::Command::new("explorer")
                .arg(&dir)
                .spawn()
                .map(|_| ())
        }) {
            self.message = Some((
                format!("Couldn't open {}: {e}", dir.display()),
                style::DANGER,
            ));
        }
    }

    fn set_plugin(&mut self, id: &str, on: bool) {
        if on && crate::directory::taken_down(crate::directory::Kind::Plugin, id) {
            self.message = Some((
                "This plugin was taken down from the Cinder directory, so it stays off.".into(),
                style::DANGER,
            ));
            return;
        }
        if on {
            self.settings.enabled_plugins.insert(id.to_string());
        } else {
            self.settings.enabled_plugins.remove(id);
        }
        self.save();
        crate::plugins::sync();
    }

    fn plugin_state(&self, p: &PluginEntry) -> (Color32, String) {
        use crate::plugins::Status;
        if !p.problems.is_empty() {
            return (style::DANGER, "Can't load".into());
        }
        if !self.settings.enabled_plugins.contains(&p.id) {
            return (style::text_muted(), "Disabled".into());
        }
        match crate::plugins::status(&p.id) {
            Status::Running => (style::OK, "Running".into()),
            Status::Starting => (style::WARN, "Starting\u{2026}".into()),
            Status::Off => (style::text_muted(), "Waiting to start\u{2026}".into()),
            Status::Failed(_) => (style::DANGER, "Stopped".into()),
        }
    }

    fn refresh_log(&mut self) {
        if let Some((g, entries)) = crate::message_log::entries_since(self.log_generation) {
            self.log_generation = g;
            self.log_entries = entries;
        }
    }
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // a panic in ui code must never reach winit and discord. skip the frame and log it
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.frame(ctx)));
        if result.is_err() {
            log::error!("settings: a UI frame panicked; skipped");
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(style::content()).to_array()
    }
}

impl SettingsApp {
    fn restyle(&mut self, ctx: &egui::Context) {
        let generation = style::refresh();
        if generation != self.style_generation {
            self.style_generation = generation;
            style::apply(ctx);
        }
    }

    fn frame(&mut self, ctx: &egui::Context) {
        self.restyle(ctx);
        if let Some(page) = super::take_requested_page() {
            self.go_to(page);
        }
        // hide on close, only one event loop per process
        let close = ctx.input(|i| i.viewport().close_requested());
        let typing = ctx.memory(|m| m.focused().is_some());
        let esc = !typing && ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if close || esc {
            super::hide();
        }

        if self.last_scan.is_none_or(|t| t.elapsed() >= RESCAN_EVERY) {
            self.rescan();
        }
        ctx.request_repaint_after(RESCAN_EVERY);

        self.sidebar(ctx);
        self.centred_page(ctx, WINDOW_SIDE, WINDOW_TOP);
        // over discord buttons draws them, here only while this window is in front
        if super::settings_in_front() || cfg!(test) {
            toasts::show(ctx);
        }
    }

    fn go_to(&mut self, page: Page) {
        if self.page != page {
            self.plugin_open = None;
            self.log_open = false;
            self.browse = None;
        }
        self.page = page;
    }

    /// centred scrolling column with the glow behind
    fn centred_page(&mut self, ctx: &egui::Context, side: f32, top: f32) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(style::content()))
            .show(ctx, |ui| {
                w::page_glow(ui.painter(), ui.max_rect());
                // measure out here, the scroll area's inner width isn't the visible width and wide stuff gets clipped
                let full = ui.available_width();
                let column = (full - 2.0 * side).clamp(200.0, EMBEDDED_WIDTH);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(top);
                        ui.horizontal(|ui| {
                            ui.add_space(((full - column) / 2.0).max(0.0));
                            ui.vertical(|ui| {
                                // room for the scroll bar
                                ui.set_width((column - 12.0).max(200.0));
                                self.page_body(ui);
                            });
                        });
                        ui.add_space(top + 16.0);
                    });
            });
    }

    fn page_body(&mut self, ui: &mut egui::Ui) {
        if let Some((msg, color)) = self.message.take() {
            let (title, text) = split_message(&msg, toasts::kind_of(color));
            crate::notifications::cinder(&title, &text, toasts::kind_of(color));
            ui.ctx().request_repaint();
        }
        match self.page {
            Page::Plugins => self.plugins_page(ui),
            Page::Themes => self.themes_page(ui),
            Page::About => self.about_page(ui),
        }
    }

    /// one frame of a page inside discord settings, the whole egui screen is discord's page area
    pub(crate) fn embedded(&mut self, ctx: &egui::Context, page: Page) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.embedded_frame(ctx, page)
        }));
        if result.is_err() {
            log::error!("page: a UI frame panicked; skipped");
        }
    }

    fn embedded_frame(&mut self, ctx: &egui::Context, page: Page) {
        self.restyle(ctx);
        self.go_to(page);
        if self.last_scan.is_none_or(|t| t.elapsed() >= RESCAN_EVERY) {
            self.rescan();
        }
        ctx.request_repaint_after(RESCAN_EVERY);
        self.centred_page(ctx, EMBEDDED_SIDE, EMBEDDED_TOP);
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        let fill = style::sidebar();
        egui::SidePanel::left("cinder-sidebar")
            .resizable(false)
            .exact_width(236.0)
            .frame(
                egui::Frame::new()
                    .fill(fill)
                    .stroke(Stroke::new(1.0_f32, w::border()))
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 14,
                        top: 22,
                        bottom: 16,
                    }),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    w::icon_tile(ui, Icon::Sparkle, 38.0);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        w::text_line(ui, "Cinder", w::bold(18.0), w::heading_color());
                        w::text_line(
                            ui,
                            &format!("v{}", env!("CARGO_PKG_VERSION")),
                            w::regular(12.5),
                            style::text_muted(),
                        );
                    });
                });
                ui.add_space(22.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    w::text_line(ui, "SETTINGS", w::semibold(12.0), style::text_muted());
                });
                ui.add_space(4.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                for (page, icon, label) in [
                    (Page::Plugins, Icon::Puzzle, "Plugins"),
                    (Page::Themes, Icon::Palette, "Themes"),
                    (Page::About, Icon::Info, "About"),
                ] {
                    if nav_item(ui, icon, label, self.page == page).clicked() {
                        self.go_to(page);
                        // back to the list
                        self.plugin_open = None;
                        self.log_open = false;
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.vertical(|ui| {
                            w::paragraph(
                                ui,
                                &format!("{} opens and closes this window.", super::HOTKEY_LABEL),
                                w::regular(12.5),
                                style::text_muted(),
                            );
                        });
                    });
                });
            });
    }

    // plugins

    fn plugins_page(&mut self, ui: &mut egui::Ui) {
        if self.log_open {
            self.message_log_page(ui);
            return;
        }
        if let Some(id) = self.plugin_open.clone() {
            if let Some(p) = self.plugins.iter().find(|p| p.id == id).cloned() {
                self.plugin_page(ui, &p);
                return;
            }
            self.plugin_open = None;
        }
        if self.browse == Some(crate::directory::Kind::Plugin) {
            self.directory_page(ui, crate::directory::Kind::Plugin);
            return;
        }

        let (mut open, mut refresh, mut browse) = (false, false, false);
        w::page_header(
            ui,
            "Plugins",
            "Add features to Discord. Plugins run in a sandbox and get no permissions unless you grant them.",
            |ui| {
                browse = w::button(ui, Kind::Primary, Some(Icon::Search), "Browse").clicked();
                open = w::button(ui, Kind::Secondary, Some(Icon::Folder), "Open plugins folder")
                    .clicked();
                refresh = w::button(ui, Kind::Secondary, Some(Icon::Refresh), "Refresh").clicked();
            },
        );
        if browse {
            self.browse = Some(crate::directory::Kind::Plugin);
            directory_refresh();
        }
        if open {
            self.open_folder(crate::paths::plugins_dir());
        }
        if refresh {
            self.rescan();
        }

        let states: Vec<(Color32, String)> =
            self.plugins.iter().map(|p| self.plugin_state(p)).collect();
        let enabled = |p: &PluginEntry| self.settings.enabled_plugins.contains(&p.id);
        let count_all = self.plugins.len();
        let count_on = self.plugins.iter().filter(|p| enabled(p)).count();
        let count_running = states.iter().filter(|s| s.0 == style::OK).count();
        let counts = [
            (Filter::All, "All", count_all),
            (Filter::Enabled, "Enabled", count_on),
            (Filter::Running, "Running", count_running),
            (Filter::Disabled, "Disabled", count_all - count_on),
        ];

        let width = ui.available_width();
        let wide = width >= 760.0;
        let mut filter = self.filter;
        let mut chips = |ui: &mut egui::Ui| {
            for (f, label, n) in counts {
                if w::chip(ui, label, n, filter == f).clicked() {
                    filter = f;
                }
            }
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let search_w = if wide { width - 424.0 } else { width };
            w::search(
                ui,
                &mut self.query,
                "Search plugins by name or feature",
                search_w,
            );
            if wide {
                ui.add_space(6.0);
                chips(ui);
            }
        });
        if !wide {
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| chips(ui));
        }
        self.filter = filter;
        ui.add_space(16.0);
        w::banner(
            ui,
            Icon::Info,
            style::brand(),
            "Put each plugin in its own folder in the plugins folder: a plugin.json and the plugin's .wasm file. \
             Switched-on plugins start within a few seconds, and restart when their files change.",
        );
        ui.add_space(20.0);

        let query = self.query.trim().to_lowercase();
        let shown: Vec<usize> = (0..self.plugins.len())
            .filter(|&i| {
                let p = &self.plugins[i];
                let on = enabled(p);
                let keep = match self.filter {
                    Filter::All => true,
                    Filter::Enabled => on,
                    Filter::Running => states[i].0 == style::OK,
                    Filter::Disabled => !on,
                };
                keep && (query.is_empty()
                    || p.name.to_lowercase().contains(&query)
                    || p.id.contains(&query)
                    || p.description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&query)))
            })
            .collect();
        let add_card = self.filter == Filter::All && query.is_empty();

        if shown.is_empty() && !add_card {
            w::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                w::text_line(ui, "No plugins match", w::bold(17.0), w::heading_color());
                ui.add_space(4.0);
                w::paragraph(
                    ui,
                    "Try another search, or pick All.",
                    w::regular(14.0),
                    style::text_muted(),
                );
            });
        }

        let mut action: Option<(String, CardAction)> = None;
        let mut add_clicked = false;
        let n = shown.len() + add_card as usize;
        grid(ui, n, 260.0, PLUGIN_CARD_H, |ui, i, rect| {
            if let Some(&pi) = shown.get(i) {
                let p = &self.plugins[pi];
                if let Some(a) = plugin_card(ui, rect, p, enabled(p), &states[pi]) {
                    action = Some((p.id.clone(), a));
                }
            } else {
                let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
                add_clicked = w::dashed_card(
                    &mut child,
                    rect.size(),
                    "Add a plugin",
                    "Put its folder in the plugins folder. It shows up here.",
                )
                .clicked();
            }
        });
        match action {
            Some((id, CardAction::Toggle(on))) => self.set_plugin(&id, on),
            Some((id, CardAction::Open)) => self.plugin_open = Some(id),
            None => {}
        }
        if add_clicked {
            self.open_folder(crate::paths::plugins_dir());
        }
        // plugins change state on their own thread
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }

    fn plugin_page(&mut self, ui: &mut egui::Ui, p: &PluginEntry) {
        if w::back_link(ui, "All plugins").clicked() {
            self.plugin_open = None;
            return;
        }
        ui.add_space(18.0);
        let (color, state) = self.plugin_state(p);
        let mut on = self.settings.enabled_plugins.contains(&p.id);
        let mut toggled = false;
        ui.horizontal(|ui| {
            w::icon_tile(ui, w::plugin_icon(&p.id), 76.0);
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.add_space(6.0);
                w::text_line(ui, &p.name, w::bold(28.0), w::heading_color());
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if let Some(v) = &p.version {
                        w::pill(ui, &format!("v{v}"));
                    }
                    if let Some(a) = &p.author {
                        w::text_line(
                            ui,
                            &format!("by {a}"),
                            w::regular(14.5),
                            style::text_muted(),
                        );
                    }
                    w::status(ui, color, &state);
                });
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::Frame::new()
                    .fill(w::raised())
                    .stroke(Stroke::new(1.0_f32, w::border()))
                    .corner_radius(24)
                    .inner_margin(egui::Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            w::text_line(
                                ui,
                                if on { "Enabled" } else { "Disabled" },
                                w::semibold(15.0),
                                w::heading_color(),
                            );
                            ui.add_space(6.0);
                            toggled =
                                w::toggle_enabled(ui, &mut on, p.problems.is_empty()).changed();
                        });
                    });
            });
        });
        if toggled {
            self.set_plugin(&p.id, on);
        }
        ui.add_space(24.0);

        let width = ui.available_width();
        if width >= 820.0 {
            let right = (width * 0.34).clamp(280.0, 360.0);
            let left = width - right - GAP;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(GAP, GAP);
                ui.vertical(|ui| {
                    ui.set_width(left);
                    self.plugin_main(ui, p);
                });
                ui.vertical(|ui| {
                    ui.set_width(right);
                    self.plugin_side(ui, p);
                });
            });
        } else {
            ui.spacing_mut().item_spacing.y = GAP;
            self.plugin_main(ui, p);
            self.plugin_side(ui, p);
        }
        if self.plugin_dirty.is_some_and(|t| t.elapsed() >= SETTLE) {
            self.flush_plugin_settings();
        }
        let wait = if self.plugin_dirty.is_some() { SETTLE } else { Duration::from_millis(500) };
        ui.ctx().request_repaint_after(wait);
    }

    fn flush_plugin_settings(&mut self) {
        if self.plugin_dirty.take().is_some() {
            self.save();
            crate::plugins::sync();
        }
    }

    /// the settings a plugin declares in its plugin.json
    fn plugin_settings_card(&mut self, ui: &mut egui::Ui, p: &PluginEntry) {
        use crate::plugin_settings::{values, Kind};
        if p.settings.is_empty() {
            return;
        }
        let stored = self.settings.plugin_settings.get(&p.id);
        let current = values(&p.settings, stored);
        let changed: Vec<String> = stored.map(|m| m.keys().cloned().collect()).unwrap_or_default();
        // (setting, new value or None = back to default, save right away)
        let mut commits: Vec<(String, Option<Value>, bool)> = Vec::new();
        let (texts, nums, colours) = (
            &mut self.plugin_text,
            &mut self.plugin_num,
            &mut self.plugin_colours,
        );
        let dirty = self.plugin_dirty.is_some();
        w::titled_card(ui, "Options", |ui| {
            let mut gap = false;
            for spec in &p.settings {
                if spec.kind == Kind::Heading {
                    if gap {
                        ui.add_space(16.0);
                    }
                    w::text_line(ui, &spec.label.to_uppercase(), w::bold(12.0), style::text_muted());
                    if !spec.help.is_empty() {
                        ui.add_space(2.0);
                        w::paragraph(ui, &spec.help, w::regular(13.0), style::text_muted());
                    }
                    ui.add_space(8.0);
                    gap = false;
                    continue;
                }
                if gap {
                    ui.add_space(6.0);
                    w::divider(ui);
                    ui.add_space(6.0);
                }
                gap = true;
                let key = (p.id.clone(), spec.id.clone());
                let now = current.get(&spec.id).cloned().unwrap_or(Value::Null);
                let is_changed = changed.contains(&spec.id);
                let reset = |ui: &mut egui::Ui, commits: &mut Vec<(String, Option<Value>, bool)>| {
                    if is_changed && w::link(ui, "Reset").clicked() {
                        commits.push((spec.id.clone(), None, true));
                    }
                };
                match &spec.kind {
                    Kind::Heading => {}
                    Kind::Toggle { .. } => {
                        let mut on = now.as_bool().unwrap_or(false);
                        let help = if spec.help.is_empty() { " " } else { &spec.help };
                        if w::toggle_row(ui, &spec.label, help, &mut on, true).changed() {
                            commits.push((spec.id.clone(), Some(Value::Bool(on)), true));
                        }
                    }
                    Kind::Text {
                        max,
                        placeholder,
                        multiline,
                        ..
                    } => {
                        let shown = now.as_str().unwrap_or("").to_string();
                        let buf = texts.entry(key).or_insert_with(|| shown.clone());
                        let mut edit = |ui: &mut egui::Ui, wide: bool, commits: &mut Vec<(String, Option<Value>, bool)>| {
                            let e = if *multiline {
                                egui::TextEdit::multiline(buf).desired_rows(3)
                            } else {
                                egui::TextEdit::singleline(buf)
                            };
                            let width = if wide { ui.available_width() - 20.0 } else { 220.0 };
                            let r = super::theme_builder::input(
                                ui,
                                e.char_limit(*max)
                                    .desired_width(width)
                                    .hint_text(placeholder.as_str()),
                            );
                            if r.lost_focus() {
                                if *buf != shown {
                                    commits.push((spec.id.clone(), Some(Value::String(buf.clone())), true));
                                }
                            } else if !r.has_focus() && *buf != shown {
                                // changed somewhere else (reset, import)
                                *buf = shown.clone();
                            }
                        };
                        if *multiline {
                            setting_row(ui, &spec.label, &spec.help, 60.0, |ui| reset(ui, &mut commits));
                            ui.add_space(6.0);
                            edit(ui, true, &mut commits);
                        } else {
                            setting_row(ui, &spec.label, &spec.help, 300.0, |ui| {
                                edit(ui, false, &mut commits);
                                reset(ui, &mut commits);
                            });
                        }
                    }
                    Kind::Number {
                        min,
                        max,
                        step,
                        unit,
                        ..
                    } => {
                        let shown = now.as_f64().unwrap_or(0.0);
                        let buf = nums.entry(key).or_insert(shown);
                        // whole steps and ends: no decimals shown
                        let whole = step.is_some_and(|s| s.fract() == 0.0)
                            && min.is_none_or(|m| m.fract() == 0.0);
                        setting_row(ui, &spec.label, &spec.help, 320.0, |ui| {
                            let suffix = if unit.is_empty() { String::new() } else { format!(" {unit}") };
                            let r = match (min, max) {
                                (Some(lo), Some(hi)) => {
                                    ui.spacing_mut().slider_width = 170.0;
                                    let mut s = egui::Slider::new(buf, *lo..=*hi).suffix(suffix);
                                    if let Some(st) = step {
                                        s = s.step_by(*st);
                                    }
                                    if whole {
                                        s = s.fixed_decimals(0);
                                    }
                                    ui.add(s)
                                }
                                _ => {
                                    let speed = step.unwrap_or(0.1);
                                    let mut d = egui::DragValue::new(buf).speed(speed).suffix(suffix);
                                    if whole {
                                        d = d.fixed_decimals(0);
                                    }
                                    if let Some(lo) = min {
                                        d = d.range(*lo..=f64::INFINITY);
                                    }
                                    if let Some(hi) = max {
                                        d = d.range(f64::NEG_INFINITY..=*hi);
                                    }
                                    ui.add(d)
                                }
                            };
                            let busy = r.dragged() || r.has_focus();
                            if (r.drag_stopped() || (r.changed() && !busy) || r.lost_focus())
                                && *buf != shown
                            {
                                commits.push((spec.id.clone(), Some(serde_json::json!(*buf)), true));
                            } else if !busy && !r.changed() && *buf != shown {
                                *buf = shown;
                            }
                            reset(ui, &mut commits);
                        });
                    }
                    Kind::Colour { alpha, .. } => {
                        let shown = now.as_str().unwrap_or("#ffffff").to_string();
                        let field = colours
                            .entry(key)
                            .or_insert_with(|| ColorField::of(Some(&shown), Color32::WHITE));
                        if !dirty && field.hex() != shown {
                            *field = ColorField::of(Some(&shown), Color32::WHITE);
                        }
                        setting_row(ui, &spec.label, &spec.help, 230.0, |ui| {
                            if field.ui(ui, *alpha) {
                                commits.push((spec.id.clone(), Some(Value::String(field.hex())), false));
                            }
                            reset(ui, &mut commits);
                        });
                    }
                    Kind::Select { options, .. } => {
                        let shown = now.as_str().unwrap_or("").to_string();
                        let label = options
                            .iter()
                            .find(|(v, _)| *v == shown)
                            .map_or(shown.as_str(), |(_, l)| l.as_str());
                        setting_row(ui, &spec.label, &spec.help, 280.0, |ui| {
                            egui::ComboBox::from_id_salt(("plugin-select", &p.id, &spec.id))
                                .selected_text(label)
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    for (v, l) in options {
                                        if ui.selectable_label(*v == shown, l).clicked() && *v != shown {
                                            commits.push((spec.id.clone(), Some(Value::String(v.clone())), true));
                                        }
                                    }
                                });
                            reset(ui, &mut commits);
                        });
                    }
                }
            }
        });
        if commits.is_empty() {
            return;
        }
        let mut now = false;
        for (id, v, right_away) in commits {
            let Some(spec) = p.settings.iter().find(|s| s.id == id) else {
                continue;
            };
            let key = (p.id.clone(), id.clone());
            let map = self.settings.plugin_settings.entry(p.id.clone()).or_default();
            match v.and_then(|v| spec.check(&v)) {
                Some(v) if v != spec.default_value() => {
                    map.insert(id, v);
                }
                _ => {
                    map.remove(&id);
                    self.plugin_text.remove(&key);
                    self.plugin_num.remove(&key);
                    self.plugin_colours.remove(&key);
                }
            }
            if map.is_empty() {
                self.settings.plugin_settings.remove(&p.id);
            }
            now |= right_away;
            self.plugin_dirty = Some(Instant::now());
        }
        if now {
            self.flush_plugin_settings();
        }
    }

    fn plugin_main(&mut self, ui: &mut egui::Ui, p: &PluginEntry) {
        w::titled_card(ui, "About", |ui| {
            let about = p
                .description
                .as_deref()
                .unwrap_or("This plugin doesn't describe itself.");
            w::paragraph(ui, about, w::regular(15.0), style::text());
            for problem in &p.problems {
                ui.add_space(8.0);
                w::banner(ui, Icon::Warning, style::DANGER, problem);
            }
            if let crate::plugins::Status::Failed(e) = crate::plugins::status(&p.id) {
                if p.problems.is_empty() {
                    ui.add_space(8.0);
                    w::banner(
                        ui,
                        Icon::Warning,
                        style::DANGER,
                        &format!("It stopped: {e}. Restart it, or switch it off and on."),
                    );
                }
            }
        });

        for (id, card) in crate::plugin_page::of(&p.id) {
            plugin_page_card(ui, &p.id, id, &card);
        }
        if p.id == "message-logger" || crate::message_log::held_by(&p.id) {
            self.message_log_card(ui);
        }
        if p.id == "relations-manager" || crate::relations::held_by(&p.id) {
            self.relations_card(ui);
        }
        if p.id == "custom-sounds" || crate::sounds::held_by(&p.id) {
            self.sounds_card(ui);
        }

        self.plugin_settings_card(ui, p);

        let mut rows: Vec<(&str, &str, bool, bool, Setting)> = Vec::new();
        match p.id.as_str() {
            "message-logger" => {
                let can = crate::message_log::can_keep_in_chat();
                rows.push((
                    "Keep deleted messages in chat",
                    if can {
                        "Discord shows them again with their text in red, until it reloads the channel. Off: they're only in the log."
                    } else {
                        "Not available in this Discord build."
                    },
                    can && !self.settings.message_log_hide_in_chat,
                    can,
                    Setting::InChat,
                ));
                rows.push((
                    "Save log to disk",
                    "Keep the log after Discord closes, in %LocalAppData%\\Cinder\\message-log.json. Switching this off deletes the saved copy.",
                    self.settings.message_log_on_disk,
                    true,
                    Setting::OnDisk,
                ));
            }
            "anonymise-file-names" => rows.push((
                "Rename files I send",
                "Off pauses renaming without switching the plugin off. The eye button by the message box does the same.",
                !crate::uploads::paused(),
                true,
                Setting::Anonymise,
            )),
            _ => {}
        }
        if rows.is_empty() {
            return;
        }
        let mut change = None;
        w::titled_card(ui, "Settings", |ui| {
            for (i, (title, help, on, enabled, which)) in rows.into_iter().enumerate() {
                if i > 0 {
                    ui.add_space(6.0);
                    w::divider(ui);
                    ui.add_space(6.0);
                }
                let mut v = on;
                if w::toggle_row(ui, title, help, &mut v, enabled).changed() {
                    change = Some((which, v));
                }
            }
        });
        match change {
            Some((Setting::InChat, v)) => {
                self.settings.message_log_hide_in_chat = !v;
                self.save();
                crate::message_log::set_in_chat(v);
            }
            Some((Setting::OnDisk, v)) => {
                self.settings.message_log_on_disk = v;
                self.save();
                crate::message_log::set_on_disk(v);
            }
            Some((Setting::Anonymise, v)) => crate::uploads::set_paused(!v),
            None => {}
        }
    }

    fn message_log_card(&mut self, ui: &mut egui::Ui) {
        use crate::message_log as ml;
        self.refresh_log();
        let deleted = self
            .log_entries
            .iter()
            .filter(|e| e.deleted_at.is_some())
            .count();
        let edited = self
            .log_entries
            .iter()
            .filter(|e| !e.edits.is_empty())
            .count();
        let live = ml::capturing() || !self.log_entries.is_empty();
        let number = |n: usize| {
            if live {
                n.to_string()
            } else {
                "\u{2014}".into()
            }
        };
        let (remembered, dropped) = ml::stats();
        let (mut view, mut export, mut clear) = (false, false, false);
        w::titled_card(ui, "Message log", |ui| {
            let status = if ml::capturing() {
                format!("Watching {remembered} recent message(s) for deletes and edits.")
            } else {
                "Not logging. Switch the plugin on to start.".to_string()
            };
            w::paragraph(ui, &status, w::regular(14.0), style::text_muted());
            ui.add_space(12.0);
            let tile = (ui.available_width() - 24.0) / 3.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                w::stat(ui, tile, &number(deleted), "Deleted");
                w::stat(ui, tile, &number(edited), "Edited");
                let place = if self.settings.message_log_on_disk {
                    "Disk"
                } else {
                    "Memory"
                };
                w::stat(ui, tile, place, "Stored in");
            });
            if dropped > 0 {
                ui.add_space(10.0);
                w::banner(
                    ui,
                    Icon::Warning,
                    style::WARN,
                    &format!("{dropped} event(s) came faster than Cinder could read them and were missed."),
                );
            }
            ui.add_space(14.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                view = w::button(ui, Kind::Primary, Some(Icon::Chat), "View message log").clicked();
                export = w::button(ui, Kind::Secondary, Some(Icon::Folder), "Save log to file")
                    .clicked();
                clear = w::button(ui, Kind::Danger, None, "Clear log").clicked();
            });
        });
        if view {
            self.log_open = true;
        }
        if export {
            self.export_log();
        }
        if clear {
            ml::clear();
        }
    }

    /// relations manager: friend count, who removed me, a test toast
    fn relations_card(&mut self, ui: &mut egui::Ui) {
        use crate::relations as rel;
        let info = rel::info();
        let on = rel::watching();
        let (mut test, mut open) = (false, None);
        w::titled_card(ui, "Friends", |ui| {
            let status = match (on, info.friends) {
                (false, _) => "Not watching. Switch the plugin on to start.",
                (true, Some(_)) => {
                    "Watching your friend list. When someone removes you, you get a Windows notification, also for removals while Discord was closed."
                }
                (true, None) => "Waiting for Discord's friend list.",
            };
            w::paragraph(ui, status, w::regular(14.0), style::text_muted());
            if let Some(p) = &info.problem {
                ui.add_space(10.0);
                w::banner(ui, Icon::Warning, style::WARN, p);
            }
            ui.add_space(12.0);
            let tile = (ui.available_width() - 24.0) / 3.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let friends = info
                    .friends
                    .map_or("\u{2014}".to_string(), |n| n.to_string());
                w::stat(ui, tile, &friends, "Friends");
                w::stat(ui, tile, &info.removals.len().to_string(), "Removed you");
                w::stat(ui, tile, "Disk", "Saved in");
            });
            ui.add_space(14.0);
            test = w::button(
                ui,
                Kind::Secondary,
                Some(Icon::Bell),
                "Send a test notification",
            )
            .clicked();
        });
        if !info.removals.is_empty() {
            ui.add_space(16.0);
            let now = now_ms();
            w::titled_card(ui, "Removed you", |ui| {
                for (i, r) in info.removals.iter().take(20).enumerate() {
                    if i > 0 {
                        ui.add_space(6.0);
                        w::divider(ui);
                        ui.add_space(6.0);
                    }
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            w::text_line(
                                ui,
                                r.friend.display(),
                                w::semibold(15.0),
                                w::heading_color(),
                            );
                            let when = if r.offline {
                                format!("{} \u{b7} while Discord was closed", r.friend.handle())
                            } else {
                                format!("{} \u{b7} {}", r.friend.handle(), ago(now, r.at))
                            };
                            w::text_line(ui, &when, w::regular(13.0), style::text_muted());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if w::button_sized(ui, Kind::Secondary, None, "View profile", 30.0)
                                .clicked()
                            {
                                open = Some(r.friend.id);
                            }
                        });
                    });
                }
                if info.removals.len() > 20 {
                    ui.add_space(8.0);
                    w::text_line(
                        ui,
                        &format!("And {} more.", info.removals.len() - 20),
                        w::regular(13.0),
                        style::text_muted(),
                    );
                }
            });
        }
        if test {
            rel::test_notification();
        }
        if let Some(id) = open {
            self.open_link(&rel::profile_link(id));
        }
        ui.ctx().request_repaint_after(Duration::from_millis(1000));
    }

    /// custom sounds: a pick per discord sound + imported files
    fn sounds_card(&mut self, ui: &mut egui::Ui) {
        use crate::sounds::{self as snd, Choice};
        if let Some(r) = snd::take_import() {
            self.message = Some(match r {
                Ok(name) => (format!("Imported {name}"), style::OK),
                Err(e) => (format!("Couldn't import it: {e}"), style::DANGER),
            });
        }
        let status = snd::status();
        let on = snd::active();
        let files = snd::imported();
        let mut pick: Option<(&'static str, Option<Choice>)> = None;
        let mut play: Option<Result<(), String>> = None;
        let mut remove: Option<String> = None;
        let (mut import, mut folder) = (false, false);

        w::titled_card(ui, "Sounds", |ui| {
            let line = if !on {
                "Off. Switch the plugin on and Discord plays the sounds picked here.".to_string()
            } else if status.swapped == 0 {
                "On. Pick a sound for anything below, the rest stay Discord's own.".to_string()
            } else {
                "On. Most changes play right away, if Discord still plays its old sound restart Discord.".to_string()
            };
            w::paragraph(ui, &line, w::regular(14.0), style::text_muted());
            if on && status.found == 0 {
                ui.add_space(10.0);
                w::banner(
                    ui,
                    Icon::Warning,
                    style::WARN,
                    "Discord's sounds weren't found in this version, nothing gets changed.",
                );
            }
            if let Some(p) = &status.problem {
                ui.add_space(10.0);
                w::banner(ui, Icon::Warning, style::WARN, p);
            }
            for group in snd::GROUPS {
                ui.add_space(16.0);
                w::text_line(ui, group, w::semibold(13.0), style::text_muted());
                for s in snd::SLOTS.iter().filter(|s| s.group == *group) {
                    ui.add_space(6.0);
                    let current = self
                        .settings
                        .sounds
                        .get(s.id)
                        .and_then(|c| Choice::parse(c));
                    ui.horizontal(|ui| {
                        w::text_line(ui, s.label, w::regular(14.5), w::heading_color());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if w::button_sized(ui, Kind::Secondary, Some(Icon::Play), "", 30.0)
                                .on_hover_text("Play")
                                .clicked()
                            {
                                play = Some(match &current {
                                    Some(c) => snd::preview(c),
                                    None => snd::preview_default(s.id),
                                });
                            }
                            let shown = current
                                .as_ref()
                                .map_or("Discord default".to_string(), |c| c.label());
                            egui::ComboBox::from_id_salt(("sound", s.id))
                                .width(190.0)
                                .selected_text(shown)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(current.is_none(), "Discord default")
                                        .clicked()
                                    {
                                        pick = Some((s.id, None));
                                    }
                                    let mut section =
                                        |ui: &mut egui::Ui, title: &str, list: Vec<Choice>| {
                                            if list.is_empty() {
                                                return;
                                            }
                                            ui.separator();
                                            ui.label(egui::RichText::new(title).small().weak());
                                            for c in list {
                                                let sel = current.as_ref() == Some(&c);
                                                if ui.selectable_label(sel, c.label()).clicked() {
                                                    pick = Some((s.id, Some(c)));
                                                }
                                            }
                                        };
                                    section(ui, "Made for this", snd::builtins(s.kind).collect());
                                    section(
                                        ui,
                                        "Your sounds",
                                        files
                                            .iter()
                                            .map(|f| Choice::File(f.name.clone()))
                                            .collect(),
                                    );
                                    section(
                                        ui,
                                        "More built in",
                                        snd::other_builtins(s.kind).collect(),
                                    );
                                });
                        });
                    });
                }
            }
        });

        ui.add_space(16.0);
        w::titled_card(ui, "Your sounds", |ui| {
            w::paragraph(
                ui,
                "Import mp3 or wav files (up to 15 MB) and pick them above. They're copied to %LocalAppData%\\Cinder\\sounds.",
                w::regular(14.0),
                style::text_muted(),
            );
            for f in &files {
                ui.add_space(6.0);
                w::divider(ui);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    w::text_line(ui, &f.name, w::regular(14.5), w::heading_color());
                    w::text_line(
                        ui,
                        &format!("{:.1} MB", f.bytes as f64 / 1_048_576.0),
                        w::regular(13.0),
                        style::text_muted(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::button_sized(ui, Kind::Danger, None, "Delete", 30.0).clicked() {
                            remove = Some(f.name.clone());
                        }
                        if w::button_sized(ui, Kind::Secondary, Some(Icon::Play), "", 30.0)
                            .clicked()
                        {
                            play = Some(snd::preview(&Choice::File(f.name.clone())));
                        }
                    });
                });
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                import =
                    w::button(ui, Kind::Primary, Some(Icon::Plus), "Import mp3 or wav").clicked();
                folder = w::button(
                    ui,
                    Kind::Secondary,
                    Some(Icon::Folder),
                    "Open sounds folder",
                )
                .clicked();
            });
        });

        if let Some((slot, c)) = pick {
            match c {
                Some(c) => self.settings.sounds.insert(slot.to_string(), c.key()),
                None => self.settings.sounds.remove(slot),
            };
            self.save();
            if let Err(e) = snd::refresh(&self.settings.sounds) {
                self.message = Some((format!("Couldn't change the sound: {e}"), style::DANGER));
            }
        }
        if let Some(Err(e)) = play {
            self.message = Some((format!("Couldn't play it: {e}"), style::DANGER));
        }
        if let Some(name) = remove {
            let key = Choice::File(name.clone()).key();
            let before = self.settings.sounds.len();
            self.settings.sounds.retain(|_, v| *v != key);
            if self.settings.sounds.len() != before {
                self.save();
                let _ = snd::refresh(&self.settings.sounds);
            }
            if let Err(e) = snd::delete_file(&name) {
                self.message = Some((format!("Couldn't delete {name}: {e}"), style::DANGER));
            }
        }
        if import {
            snd::start_import();
        }
        if folder {
            self.open_folder(snd::sounds_dir());
        }
    }

    fn open_link(&mut self, url: &str) {
        if let Err(e) = std::process::Command::new("explorer").arg(url).spawn() {
            self.message = Some((format!("Couldn't open the link: {e}"), style::DANGER));
        }
    }

    fn plugin_side(&mut self, ui: &mut egui::Ui, p: &PluginEntry) {
        let mut grant = None;
        let p_running = crate::plugins::status(&p.id) == crate::plugins::Status::Running;
        w::titled_card(ui, "Permissions", |ui| {
            if p.permissions.is_empty() {
                w::paragraph(
                    ui,
                    "Asks for no permissions. It can only use what every plugin gets.",
                    w::regular(14.0),
                    style::text_muted(),
                );
                return;
            }
            let granted = self.settings.plugin_permissions.get(&p.id);
            for (i, perm) in p.permissions.iter().enumerate() {
                if i > 0 {
                    ui.add_space(4.0);
                    w::divider(ui);
                    ui.add_space(4.0);
                }
                let mut on = granted.is_some_and(|g| g.contains(perm));
                let (title, about) = crate::catalog::permission_text(perm);
                if w::toggle_row(ui, &title, about, &mut on, true).changed() {
                    grant = Some((perm.clone(), on));
                }
            }
            if crate::catalog::could_share_data(&p.permissions) {
                ui.add_space(8.0);
                w::paragraph(
                    ui,
                    "With both allowed it can send what it sees to those sites.",
                    w::regular(14.0),
                    style::text_muted(),
                );
            }
            // discord only sends all of it when it starts
            let looks = granted.is_some_and(crate::catalog::needs_startup_data);
            if looks && p_running && !crate::discord_data::ready() {
                ui.add_space(8.0);
                w::paragraph(
                    ui,
                    "Waiting for Discord's data. If this doesn't go away, restart Discord once.",
                    w::regular(14.0),
                    style::text_muted(),
                );
            }
        });
        if let Some((perm, on)) = grant {
            let set = self
                .settings
                .plugin_permissions
                .entry(p.id.clone())
                .or_default();
            if on {
                set.insert(perm);
            } else {
                set.remove(&perm);
            }
            self.save();
            crate::plugins::sync();
        }

        let (color, state) = self.plugin_state(p);
        w::titled_card(ui, "Details", |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            let text = |ui: &mut egui::Ui, s: &str| {
                w::text_line(ui, s, w::semibold(14.5), w::heading_color());
            };
            w::key_value(ui, "Author", |ui| {
                text(ui, p.author.as_deref().unwrap_or("Unknown"))
            });
            w::key_value(ui, "Version", |ui| {
                text(ui, p.version.as_deref().unwrap_or("\u{2014}"))
            });
            w::key_value(ui, "Status", |ui| w::status(ui, color, &state));
            let file = p
                .main
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            w::key_value(ui, "Files", |ui| text(ui, &format!("plugin.json, {file}")));
            w::key_value(ui, "Folder", |ui| text(ui, &p.id));
        });

        let on = self.settings.enabled_plugins.contains(&p.id);
        let (mut restart, mut folder) = (false, false);
        w::titled_card(ui, "Manage", |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.add_enabled_ui(on, |ui| {
                restart =
                    w::button(ui, Kind::Secondary, Some(Icon::Refresh), "Restart plugin").clicked();
            });
            folder = w::button(
                ui,
                Kind::Secondary,
                Some(Icon::Folder),
                "Open plugin folder",
            )
            .clicked();
        });
        if restart {
            crate::plugins::restart(&p.id);
            self.message = Some((format!("Restarting {}\u{2026}", p.name), style::OK));
        }
        if folder {
            self.open_folder(p.main.parent().map(|d| d.to_path_buf()));
        }
    }

    /// dump the log to a txt in downloads
    fn export_log(&mut self) {
        self.refresh_log();
        if self.log_entries.is_empty() {
            self.message = Some(("The log is empty: nothing to save.".into(), style::WARN));
            return;
        }
        let now = now_ms();
        let dir = std::env::var_os("USERPROFILE")
            .map(|h| PathBuf::from(h).join("Downloads"))
            .filter(|d| d.is_dir())
            .or_else(crate::paths::root);
        let Some(dir) = dir else { return };
        let path = dir.join(format!("cinder-message-log-{}.txt", file_stamp(now)));
        let mut out = format!("Cinder message log, saved {} (UTC)\r\n", utc(now));
        for e in &self.log_entries {
            out.push_str("\r\n");
            let what = match e.deleted_at {
                Some(t) => format!("Deleted {}", utc(t)),
                None => format!("Edited {}", utc(e.last)),
            };
            out.push_str(&format!("[{what}] {} in {}\r\n", e.author, place(e)));
            for ed in &e.edits {
                out.push_str(&format!("  before: {}\r\n", or_no_text(&ed.content)));
            }
            out.push_str(&format!("  {}\r\n", or_no_text(&e.content)));
            for a in &e.attachments {
                out.push_str(&format!("  attachment: {a}\r\n"));
            }
        }
        match std::fs::write(&path, out) {
            Ok(()) => {
                let _ = std::process::Command::new("explorer")
                    .arg(format!("/select,{}", path.display()))
                    .spawn();
                self.message = Some((format!("Saved to {}", path.display()), style::OK));
            }
            Err(e) => {
                self.message = Some((format!("Couldn't save the log: {e}"), style::DANGER));
            }
        }
    }

    // message log

    fn message_log_page(&mut self, ui: &mut egui::Ui) {
        use crate::message_log as ml;
        /// newest shown, the log keeps more
        const SHOW: usize = 200;
        self.refresh_log();
        if w::back_link(ui, "Message Logger").clicked() {
            self.log_open = false;
            return;
        }
        ui.add_space(18.0);
        let n = self.log_entries.len();
        let (mut export, mut clear) = (false, false);
        w::page_header(
            ui,
            "Message log",
            "Messages that were deleted or edited while Message Logger was on.",
            |ui| {
                if n > 0 {
                    clear = w::button(ui, Kind::Danger, None, "Clear log").clicked();
                    export = w::button(ui, Kind::Secondary, Some(Icon::Folder), "Save log to file")
                        .clicked();
                }
            },
        );
        if export {
            self.export_log();
        }
        if clear {
            ml::clear();
        }
        if !ml::capturing() {
            w::banner(
                ui,
                Icon::Info,
                style::brand(),
                "Not logging right now. Switch Message Logger on in Plugins.",
            );
            ui.add_space(14.0);
        }

        if n == 0 {
            w::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                w::text_line(ui, "Nothing logged yet", w::bold(17.0), w::heading_color());
                ui.add_space(4.0);
                w::paragraph(
                    ui,
                    "When someone deletes or edits a message Cinder saw arrive, it shows up here.",
                    w::regular(14.0),
                    style::text_muted(),
                );
            });
            ui.ctx().request_repaint_after(Duration::from_millis(500));
            return;
        }

        let now = now_ms();
        let mut remove = None;
        ui.spacing_mut().item_spacing.y = 10.0;
        for e in self.log_entries.iter().take(SHOW) {
            let deleted = e.deleted_at.is_some();
            let mut frame = w::card().inner_margin(egui::Margin::symmetric(20, 16));
            if deleted {
                frame = frame
                    .fill(w::mix(w::card_fill(), style::DANGER, 0.08))
                    .stroke(Stroke::new(1.0_f32, style::DANGER.gamma_multiply(0.4)));
            }
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    w::text_line(ui, &e.author, w::semibold(15.5), w::heading_color());
                    w::text_line(ui, &place(e), w::regular(13.5), style::text_muted());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::button_sized(ui, Kind::Secondary, None, "Remove", 30.0).clicked() {
                            remove = Some(e.id);
                        }
                    });
                });
                let edits = e.edits.len();
                let what = match e.deleted_at {
                    Some(t) if edits > 0 => {
                        format!("Deleted {} \u{b7} edited {edits}\u{d7}", ago(now, t))
                    }
                    Some(t) => format!("Deleted {}", ago(now, t)),
                    None => format!("Edited {edits}\u{d7}, last {}", ago(now, e.last)),
                };
                w::status(ui, if deleted { style::DANGER } else { style::WARN }, &what);
                ui.add_space(2.0);
                for ed in &e.edits {
                    ui.label(
                        RichText::new(or_no_text(&ed.content))
                            .strikethrough()
                            .color(style::text_muted()),
                    );
                }
                ui.label(
                    RichText::new(or_no_text(&e.content))
                        .size(15.0)
                        .color(if deleted {
                            w::mix(style::DANGER, Color32::WHITE, 0.25)
                        } else {
                            style::text()
                        }),
                );
                for a in &e.attachments {
                    ui.label(
                        RichText::new(format!("Attachment: {a}"))
                            .small()
                            .color(style::text_muted()),
                    );
                }
                for x in &e.extras {
                    ui.label(RichText::new(x).small().color(style::text_muted()));
                }
            });
        }
        if n > SHOW {
            w::text_line(
                ui,
                &format!("Showing the newest {SHOW} of {n}."),
                w::regular(13.0),
                style::text_muted(),
            );
        }
        if let Some(id) = remove {
            ml::remove(id);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }

    // themes

    fn themes_page(&mut self, ui: &mut egui::Ui) {
        if self.builder.is_some() {
            self.builder_page(ui);
            return;
        }
        if self.browse == Some(crate::directory::Kind::Theme) {
            self.directory_page(ui, crate::directory::Kind::Theme);
            return;
        }
        let (mut open, mut refresh, mut browse) = (false, false, false);
        w::page_header(
            ui,
            "Themes",
            "Change Discord's colours. Themes apply straight away, no restart needed.",
            |ui| {
                browse = w::button(ui, Kind::Primary, Some(Icon::Search), "Browse").clicked();
                open = w::button(ui, Kind::Secondary, Some(Icon::Folder), "Open themes folder")
                    .clicked();
                refresh = w::button(ui, Kind::Secondary, Some(Icon::Refresh), "Refresh").clicked();
            },
        );
        if browse {
            self.browse = Some(crate::directory::Kind::Theme);
            directory_refresh();
        }
        if open {
            self.open_folder(crate::paths::themes_dir());
        }
        if refresh {
            self.rescan();
        }

        self.poll_live();
        self.theme_status(ui);
        ui.add_space(24.0);

        let busy = self.live_pending.is_some();
        let mut selected = self.settings.active_theme.clone();

        section(ui, "BUILT-IN");
        let default_entry = ThemeEntry {
            id: String::new(),
            name: "Discord default".into(),
            author: None,
            description: Some("Discord's own colours.".into()),
            mode: None,
            colors: 0,
            palette: false,
            builtin: true,
            swatch: vec!["#323339".into(), "#5865f2".into()],
            problems: Vec::new(),
        };
        let mut cards: Vec<(&ThemeEntry, bool, bool)> =
            vec![(&default_entry, selected.is_none(), !busy)];
        for t in &self.builtins {
            cards.push((t, selected.as_deref() == Some(t.id.as_str()), !busy));
        }
        let mut clicked = None;
        let mut edit = None;
        grid(ui, cards.len(), 250.0, THEME_CARD_H, |ui, i, rect| {
            let (t, sel, enabled) = cards[i];
            match theme_card(ui, rect, t, sel, enabled) {
                ThemeClick::Apply => clicked = Some(i),
                ThemeClick::Edit => edit = Some(t.id.clone()),
                ThemeClick::None => {}
            }
        });
        if let Some(i) = clicked {
            selected = (i > 0).then(|| self.builtins[i - 1].id.clone());
        }

        ui.add_space(28.0);
        section(ui, "YOUR THEMES");
        let cards: Vec<(&ThemeEntry, bool, bool)> = self
            .themes
            .iter()
            .map(|t| {
                let usable = t.problems.is_empty() || t.colors > 0 || t.palette;
                (
                    t,
                    selected.as_deref() == Some(t.id.as_str()),
                    !busy && usable,
                )
            })
            .collect();
        let mut clicked = None;
        let mut create = false;
        grid(ui, cards.len() + 1, 250.0, THEME_CARD_H, |ui, i, rect| {
            if let Some(&(t, sel, enabled)) = cards.get(i) {
                match theme_card(ui, rect, t, sel, enabled) {
                    ThemeClick::Apply => clicked = Some(i),
                    ThemeClick::Edit => edit = Some(t.id.clone()),
                    ThemeClick::None => {}
                }
            } else {
                let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
                create = w::dashed_card(
                    &mut child,
                    rect.size(),
                    "Create a theme",
                    "Pick colours in the theme builder and save it with a name.",
                )
                .clicked();
            }
        });
        if let Some(i) = clicked {
            selected = Some(self.themes[i].id.clone());
        }
        if create {
            self.open_builder(None);
            return;
        }
        if let Some(id) = edit {
            self.open_builder(Some(&id));
            return;
        }

        // active theme whose file is gone
        if let Some(id) = &self.settings.active_theme {
            let known = self
                .themes
                .iter()
                .chain(self.builtins.iter())
                .any(|t| &t.id == id);
            if !known {
                ui.add_space(12.0);
                w::banner(
                    ui,
                    Icon::Warning,
                    style::WARN,
                    &format!("The active theme \"{id}\" is missing from the themes folder."),
                );
            }
        }

        let down = selected
            .as_deref()
            .is_some_and(|id| crate::directory::taken_down(crate::directory::Kind::Theme, id));
        if down {
            self.message = Some((
                "This theme was taken down from the Cinder directory, so it can't be used.".into(),
                style::DANGER,
            ));
        } else if selected != self.settings.active_theme {
            self.settings.active_theme = selected.clone();
            self.save();
            self.start_live(ui.ctx(), selected);
        }

        ui.add_space(28.0);
        self.customize_card(ui);

        ui.add_space(28.0);
        let mut toggle = false;
        w::titled_card(ui, "Theme file format", |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            w::paragraph(
                ui,
                "A palette recolours everything: \"tint\" sets the background hue, \"accent\" replaces Discord's blurple, and \"strength\" (0 to 1) says how far to go. \"mode\" picks Discord's dark or light themes.",
                w::regular(14.5),
                style::text(),
            );
            w::paragraph(
                ui,
                "You can also set single colours under \"colors\", using the names of Discord's own colour tokens such as background-base-lowest. Values are #rrggbb or #rrggbbaa.",
                w::regular(14.5),
                style::text(),
            );
            toggle = w::link(
                ui,
                if self.show_format {
                    "Hide the example"
                } else {
                    "Show an example"
                },
            )
            .clicked();
            if self.show_format {
                egui::Frame::new()
                    .fill(w::mix(style::content(), Color32::BLACK, 0.2))
                    .stroke(Stroke::new(1.0_f32, w::border()))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(catalog::EXAMPLE_THEME)
                                .monospace()
                                .size(13.0)
                                .color(style::text()),
                        );
                    });
            }
        });
        if toggle {
            self.show_format = !self.show_format;
        }
    }

    // theme builder

    /// `id`: edit that theme (a copy for built-ins). None: a new one from the active theme
    fn open_builder(&mut self, id: Option<&str>) {
        use super::theme_builder::Builder;
        let dir = crate::paths::themes_dir().unwrap_or_default();
        let b = match id {
            Some(id) => match catalog::load_draft(&dir, id) {
                Ok(mut d) if id.starts_with(crate::themes::builtin::PREFIX) => {
                    d.name = format!("{} (custom)", d.name);
                    d.author = None;
                    Builder::from_draft(&d, None)
                }
                Ok(d) => Builder::from_draft(&d, Some(id.to_string())),
                Err(e) => {
                    self.message = Some((format!("Couldn't open that theme: {e}"), style::DANGER));
                    return;
                }
            },
            None => {
                let base = self
                    .settings
                    .active_theme
                    .as_deref()
                    .and_then(|a| catalog::load_draft(&dir, a).ok());
                Builder::new(base.as_ref())
            }
        };
        self.builder = Some(b);
    }

    fn builder_page(&mut self, ui: &mut egui::Ui) {
        use super::theme_builder::Action;
        self.poll_live();
        self.poll_preview();
        let busy = self.live_pending.is_some() || self.preview_pending.is_some();
        let names: Vec<(String, String)> = self
            .builtins
            .iter()
            .map(|t| (t.id.clone(), t.name.clone()))
            .collect();
        let Some(b) = self.builder.as_mut() else {
            return;
        };
        match b.show(ui, busy, &names) {
            Action::None => {}
            Action::Close => self.close_builder(ui.ctx()),
            Action::StopPreview => self.restore_theme(ui.ctx()),
            Action::Preview(spec) => self.start_preview(ui.ctx(), spec),
            Action::Save => self.save_builder(ui.ctx()),
            Action::Delete => self.delete_builder(ui.ctx()),
        }
        if self.builder.is_some() {
            ui.add_space(16.0);
            self.desktop_icon_card(ui);
        }
    }

    /// back to what settings say, after any preview still running lands
    fn restore_theme(&mut self, ctx: &egui::Context) {
        if let Some(rx) = self.preview_pending.take() {
            let _ = rx.recv_timeout(Duration::from_secs(3));
        }
        let active = self.settings.active_theme.clone();
        self.start_live(ctx, active);
    }

    fn close_builder(&mut self, ctx: &egui::Context) {
        if let Some(b) = self.builder.take() {
            if b.previewed {
                self.restore_theme(ctx);
            }
        }
    }

    fn start_preview(&mut self, ctx: &egui::Context, spec: crate::themes::ThemeSpec) {
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("cinder-theme-preview".into())
            .spawn(move || {
                let result =
                    crate::breaker::guard("themes.preview", || crate::themes::preview_live(&spec))
                        .unwrap_or_else(|()| {
                            Err("Cinder hit an internal error; see the log".into())
                        });
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => self.preview_pending = Some(rx),
            Err(e) => {
                if let Some(b) = self.builder.as_mut() {
                    b.fail(format!("Couldn't show it in Discord: {e}"));
                }
            }
        }
    }

    fn poll_preview(&mut self) {
        let Some(rx) = &self.preview_pending else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(_)) => self.preview_pending = None,
            Ok(Err(e)) => {
                self.preview_pending = None;
                if let Some(b) = self.builder.as_mut() {
                    b.fail(format!("Couldn't show it in Discord: {e}"));
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.preview_pending = None,
        }
    }

    fn save_builder(&mut self, ctx: &egui::Context) {
        let Some(dir) = crate::paths::themes_dir() else {
            return;
        };
        let Some(b) = self.builder.as_mut() else {
            return;
        };
        let d = b.draft();
        match catalog::save_draft(&dir, b.editing.as_deref(), &d) {
            Ok(stem) => {
                if let Some(rx) = self.preview_pending.take() {
                    let _ = rx.recv_timeout(Duration::from_secs(3));
                }
                self.builder = None;
                self.rescan();
                self.settings.active_theme = Some(stem.clone());
                self.save();
                self.start_live(ctx, Some(stem));
                self.message = Some((format!("Saved \"{}\" and applied it.", d.name), style::OK));
            }
            Err(e) => b.fail(format!("Couldn't save the theme: {e}")),
        }
    }

    fn delete_builder(&mut self, ctx: &egui::Context) {
        let Some(dir) = crate::paths::themes_dir() else {
            return;
        };
        let Some(stem) = self.builder.as_ref().and_then(|b| b.editing.clone()) else {
            return;
        };
        if let Err(e) = catalog::delete_theme(&dir, &stem) {
            if let Some(b) = self.builder.as_mut() {
                b.fail(format!("Couldn't delete it: {e}"));
            }
            return;
        }
        let previewed = self.builder.take().is_some_and(|b| b.previewed);
        let name = self.theme_name(&stem);
        self.rescan();
        if self.settings.active_theme.as_deref() == Some(stem.as_str()) {
            self.settings.active_theme = None;
            self.save();
            self.restore_theme(ctx);
        } else if previewed {
            self.restore_theme(ctx);
        }
        self.message = Some((format!("Deleted \"{name}\"."), style::OK));
    }

    /// switch theme on a worker, result picked up in poll_live
    fn start_live(&mut self, ctx: &egui::Context, id: Option<String>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        let wanted = id.clone();
        let spawned = std::thread::Builder::new()
            .name("cinder-theme".into())
            .spawn(move || {
                let result = crate::breaker::guard("themes.live", || {
                    crate::themes::apply_live(wanted.as_deref())
                })
                .unwrap_or_else(|()| Err("Cinder hit an internal error; see the log".into()));
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => {
                self.live_pending = Some((id, rx));
                self.live_last = None;
            }
            Err(e) => {
                let r = Err(format!("couldn't start the theme switch: {e}"));
                self.tell_live(id.as_deref(), &r);
                self.live_last = Some((id, r));
            }
        }
    }

    fn poll_live(&mut self) {
        let Some((id, rx)) = &self.live_pending else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                let id = id.clone();
                self.tell_live(id.as_deref(), &result);
                self.live_last = Some((id, result));
                self.live_pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let id = id.clone();
                let r = Err("the theme switch stopped unexpectedly".into());
                self.tell_live(id.as_deref(), &r);
                self.live_last = Some((id, r));
                self.live_pending = None;
            }
        }
    }

    /// a theme switch finished, say so as a notification
    fn tell_live(&self, id: Option<&str>, r: &LiveOutcome) {
        use crate::notifications::{cinder, Kind as N};
        let name = id
            .map(|i| self.theme_name(i))
            .unwrap_or_else(|| "Discord default".into());
        match r {
            Ok(_) if id.is_none() => cinder("Back to Discord's own colours", "", N::Success),
            Ok(r) => {
                let text = if r.tokens > 0 {
                    format!(
                        "{} colour{} changed in Discord's {} theme{}.",
                        r.tokens,
                        if r.tokens == 1 { "" } else { "s" },
                        r.themes.join(", "),
                        if r.themes.len() == 1 { "" } else { "s" }
                    )
                } else {
                    String::new()
                };
                cinder(&format!("\"{name}\" is applied"), &text, N::Success);
            }
            Err(e) => cinder(
                &format!("Couldn't apply \"{name}\" now"),
                &format!("{e}. Restart Discord to apply it."),
                N::Error,
            ),
        }
    }

    fn theme_name(&self, id: &str) -> String {
        self.builtins
            .iter()
            .chain(self.themes.iter())
            .find(|t| t.id == id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| id.to_string())
    }

    fn theme_status(&self, ui: &mut egui::Ui) {
        use crate::themes::StartupTheme;
        let title = |ui: &mut egui::Ui, s: &str, c: Color32| {
            w::text_line(ui, s, w::semibold(15.0), c);
        };
        let body =
            |ui: &mut egui::Ui, s: &str| w::paragraph(ui, s, w::regular(14.0), style::text());

        if let Some((id, _)) = &self.live_pending {
            let name = id
                .as_deref()
                .map(|i| self.theme_name(i))
                .unwrap_or_else(|| "Discord default".into());
            w::callout(ui, Icon::Palette, style::brand(), |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    body(ui, &format!("Applying \"{name}\"\u{2026}"));
                });
            });
            return;
        }

        let effective = crate::themes::effective_theme();
        let wanted = self.settings.active_theme.clone();

        if effective == wanted {
            let Some(id) = &wanted else {
                w::banner(
                    ui,
                    Icon::Palette,
                    style::brand(),
                    "Using Discord's own colours. Pick a theme below to apply it.",
                );
                return;
            };
            // applying it pops up a notification, here only what got skipped
            let name = self.theme_name(id);
            let unknown = match (&self.live_last, crate::themes::startup_result()) {
                (Some((_, Ok(r))), _) => r.unknown.clone(),
                (_, Some(StartupTheme::Applied { unknown, .. })) => unknown.clone(),
                _ => Vec::new(),
            };
            if !unknown.is_empty() {
                w::callout(ui, Icon::Warning, style::WARN, |ui| {
                    title(ui, &format!("Part of \"{name}\" was skipped"), style::WARN);
                    body(
                        ui,
                        &format!(
                            "Not in this Discord build: {}",
                            unknown.join(", ")
                        ),
                    );
                });
            }
            return;
        }

        // applied != chosen, say why
        let reason = match (&self.live_last, crate::themes::startup_result()) {
            (Some((_, Err(e))), _) => Some(e.clone()),
            (_, Some(StartupTheme::Failed { reason, .. })) => Some(reason.clone()),
            _ => None,
        };
        w::callout(ui, Icon::Warning, style::WARN, |ui| {
            title(ui, "Restart Discord to apply your change", style::WARN);
            if let Some(r) = reason {
                body(
                    ui,
                    &format!("It couldn't be applied while Discord runs: {r}"),
                );
            }
            body(
                ui,
                "Quit Discord fully (tray icon > Quit Discord), then start it with cinder-launcher.",
            );
        });
    }

    // about

    fn about_page(&mut self, ui: &mut egui::Ui) {
        w::page_header(
            ui,
            "About Cinder",
            "An open-source client mod for Discord's native desktop app.",
            |_| {},
        );

        ui.spacing_mut().item_spacing.y = GAP;
        w::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                w::icon_tile(ui, Icon::Sparkle, 64.0);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        w::text_line(ui, "Cinder", w::bold(22.0), w::heading_color());
                        w::pill(ui, &format!("v{}", env!("CARGO_PKG_VERSION")));
                    });
                    w::text_line(
                        ui,
                        "Plugins and themes for Discord, without touching its files.",
                        w::regular(14.5),
                        style::text_muted(),
                    );
                });
            });
            ui.add_space(14.0);
            w::divider(ui);
            ui.add_space(12.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            let value = |ui: &mut egui::Ui, s: &str| {
                w::text_line(ui, s, w::semibold(14.5), w::heading_color());
            };
            w::key_value(ui, "Version", |ui| value(ui, env!("CARGO_PKG_VERSION")));
            w::key_value(ui, "Discord process", |ui| {
                value(ui, &format!("pid {}", std::process::id()))
            });
            w::key_value(ui, "Settings window", |ui| value(ui, super::HOTKEY_LABEL));
        });

        self.share_card(ui);
        self.experiments(ui);

        let (mut cinder, mut logs) = (false, false);
        w::titled_card(ui, "Files", |ui| {
            w::paragraph(
                ui,
                "Plugins, themes, settings and logs live in %LocalAppData%\\Cinder.",
                w::regular(14.0),
                style::text_muted(),
            );
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                cinder = w::button(
                    ui,
                    Kind::Secondary,
                    Some(Icon::Folder),
                    "Open Cinder folder",
                )
                .clicked();
                logs =
                    w::button(ui, Kind::Secondary, Some(Icon::Folder), "Open log folder").clicked();
            });
        });
        if cinder {
            self.open_folder(crate::paths::root());
        }
        if logs {
            self.open_folder(crate::paths::logs_dir());
        }
    }

    fn experiments(&mut self, ui: &mut egui::Ui) {
        use crate::overlay::OverlayState;
        use crate::sidebar::SidebarState;
        let sidebar = crate::sidebar::startup_state();
        let overlay = crate::overlay::startup_state();
        let auto_off =
            "Switched off automatically: Discord crashed twice in a row right after starting while it was on.";
        let (side_note, side_color) = match &sidebar {
            SidebarState::Off => (None, style::text_muted()),
            SidebarState::Applied => (Some("Added at start-up.".to_string()), style::OK),
            SidebarState::Failed(e) => (Some(format!("Not added: {e}")), style::DANGER),
            SidebarState::AutoDisabled => (Some(auto_off.to_string()), style::WARN),
        };
        let (over_note, over_color) = match &overlay {
            OverlayState::Off => (None, style::text_muted()),
            OverlayState::Applied => {
                let (n, fw, fh) = crate::overlay::frames_drawn();
                let t = if n == 0 {
                    "On; nothing drawn yet.".to_string()
                } else {
                    format!("On; drawn into {n} frames ({fw}x{fh}).")
                };
                (Some(t), style::OK)
            }
            OverlayState::Failed(e) => (Some(format!("Not on: {e}")), style::DANGER),
            OverlayState::AutoDisabled => (Some(auto_off.to_string()), style::WARN),
        };
        let side_restart = self.settings.experimental_sidebar != (sidebar == SidebarState::Applied);
        let over_restart = self.settings.experimental_overlay != (overlay == OverlayState::Applied);

        let (mut side, mut over) = (
            self.settings.experimental_sidebar,
            self.settings.experimental_overlay,
        );
        let (mut side_changed, mut over_changed) = (false, false);
        let note = |ui: &mut egui::Ui, text: Option<String>, color: Color32, restart: bool| {
            if let Some(t) = text {
                ui.add_space(4.0);
                w::status(ui, color, &t);
            }
            if restart {
                ui.add_space(4.0);
                w::status(ui, style::WARN, "Restart Discord for this to take effect.");
            }
        };
        w::titled_card(ui, "Inside Discord", |ui| {
            side_changed = w::toggle_row(
                ui,
                "Cinder in Discord's settings sidebar",
                "Adds a \"Cinder\" section with Plugins and Themes to Discord's own settings. If Discord crashes twice in a row right after starting, this switches itself off.",
                &mut side,
                true,
            )
            .changed();
            note(ui, side_note, side_color, side_restart);
            ui.add_space(8.0);
            w::divider(ui);
            ui.add_space(8.0);
            over_changed = w::toggle_row(
                ui,
                "Cinder's pages inside Discord's settings",
                "Clicking Plugins or Themes in Discord's settings shows the page right there instead of opening Cinder's window. Takes effect when Discord next starts.",
                &mut over,
                true,
            )
            .changed();
            note(ui, over_note, over_color, over_restart);
        });
        if side_changed || over_changed {
            self.settings.experimental_sidebar = side;
            self.settings.experimental_overlay = over;
            self.save();
        }
    }
}

#[derive(Clone, Copy)]
enum Setting {
    InChat,
    OnDisk,
    Anonymise,
}

/// opening browse always asks for a fresh list. with the etag an unchanged one is
/// an empty 304
fn directory_refresh() {
    crate::directory::refresh(true);
}

fn section(ui: &mut egui::Ui, title: &str) {
    w::text_line(ui, title, w::semibold(12.5), style::text_muted());
    ui.add_space(10.0);
}

/// n cards h tall, up to 3 columns min_w wide
fn grid(
    ui: &mut egui::Ui,
    n: usize,
    min_w: f32,
    h: f32,
    mut card: impl FnMut(&mut egui::Ui, usize, Rect),
) {
    if n == 0 {
        return;
    }
    let width = ui.available_width();
    let cols = (((width + GAP) / (min_w + GAP)).floor() as usize).clamp(1, 3);
    let cw = (width - GAP * (cols - 1) as f32) / cols as f32;
    let rows = n.div_ceil(cols);
    let total = rows as f32 * h + (rows - 1) as f32 * GAP;
    let (area, _) = ui.allocate_exact_size(vec2(width, total), Sense::hover());
    for i in 0..n {
        let (r, c) = (i / cols, i % cols);
        let min = area.min + vec2(c as f32 * (cw + GAP), r as f32 * (h + GAP));
        card(ui, i, Rect::from_min_size(min, vec2(cw, h)));
    }
}

/// card that lifts on hover. returns rect, response, hover amount 0..1
fn lifting_card(
    ui: &mut egui::Ui,
    rect: Rect,
    id: egui::Id,
    sense: Sense,
    selected: bool,
) -> (Rect, egui::Response, f32) {
    let resp = ui.interact(rect, id, sense);
    let hover = ui
        .ctx()
        .animate_bool_with_time(id.with("hover"), resp.contains_pointer(), 0.15);
    let sel = ui
        .ctx()
        .animate_bool_with_time(id.with("sel"), selected, 0.2);
    let rect = rect.translate(vec2(0.0, -2.0 * hover));
    let p = ui.painter();
    w::card_shadow(p, rect, hover);
    p.rect_filled(
        rect,
        14,
        w::mix(w::card_fill(), w::card_hover_fill(), hover),
    );
    let edge = w::mix(w::border(), style::brand().gamma_multiply(0.7), hover);
    let edge = w::mix(edge, style::brand(), sel);
    p.rect_stroke(rect, 14, Stroke::new(1.0 + sel, edge), StrokeKind::Inside);
    if resp.hovered() && sense.senses_click() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (rect, resp, hover)
}

fn plugin_card(
    ui: &mut egui::Ui,
    rect: Rect,
    p: &PluginEntry,
    on: bool,
    state: &(Color32, String),
) -> Option<CardAction> {
    let id = egui::Id::new(("cinder-plugin-card", p.id.as_str()));
    let (rect, resp, _) = lifting_card(ui, rect, id, Sense::click(), false);
    let painter = ui.painter().clone();
    let inner = rect.shrink(20.0);
    let mut action = None;

    w::paint_icon_tile(
        &painter,
        Rect::from_min_size(inner.min, vec2(48.0, 48.0)),
        w::plugin_icon(&p.id),
    );
    let switch = Rect::from_min_size(
        pos2(inner.right() - 42.0, inner.top() + 2.0),
        vec2(42.0, 24.0),
    );
    let mut child = ui.new_child(UiBuilder::new().max_rect(switch).id_salt(("switch", &p.id)));
    let mut now = on;
    if w::toggle_enabled(&mut child, &mut now, p.problems.is_empty()).changed() {
        action = Some(CardAction::Toggle(now));
    }

    let mut y = inner.top() + 60.0;
    let name = w::clipped(
        &painter,
        &p.name,
        w::bold(17.0),
        w::heading_color(),
        inner.width(),
        1,
    );
    let name_h = name.size().y;
    painter.galley(pos2(inner.left(), y), name, w::heading_color());
    y += name_h + 6.0;

    let mut x = inner.left();
    if let Some(v) = &p.version {
        let g = painter.layout_no_wrap(format!("v{v}"), w::semibold(12.5), style::text());
        let r = Rect::from_min_size(pos2(x, y), g.size() + vec2(14.0, 6.0));
        painter.rect_filled(r, 6, w::raised());
        painter.galley(r.min + vec2(7.0, 3.0), g, style::text());
        x = r.right() + 8.0;
    }
    if let Some(a) = &p.author {
        let g = painter.layout_no_wrap(format!("by {a}"), w::regular(13.5), style::text_muted());
        let gy = y + 11.0 - g.size().y / 2.0;
        painter.galley(pos2(x, gy), g, style::text_muted());
    }
    y += 32.0;

    let (text, color) = match p.problems.first() {
        Some(problem) => (problem.as_str(), style::DANGER),
        None => (p.description.as_deref().unwrap_or(""), style::text()),
    };
    let desc = w::clipped(&painter, text, w::regular(14.0), color, inner.width(), 3);
    painter.galley(pos2(inner.left(), y), desc, color);

    let line_y = inner.bottom() - 34.0;
    painter.hline(inner.x_range(), line_y, Stroke::new(1.0_f32, w::border()));
    let footer = Rect::from_min_max(pos2(inner.left(), line_y + 12.0), inner.right_bottom());
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(footer)
            .id_salt(("footer", &p.id))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    w::status(&mut child, state.0, &state.1);
    child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if w::link(ui, "Configure").clicked() {
            action = Some(CardAction::Open);
        }
    });
    if action.is_none() && resp.clicked() {
        action = Some(CardAction::Open);
    }
    action
}

/// theme card with a tiny discord in its colours, returns clicked
enum ThemeClick {
    None,
    Apply,
    Edit,
}

fn theme_card(
    ui: &mut egui::Ui,
    rect: Rect,
    t: &ThemeEntry,
    selected: bool,
    enabled: bool,
) -> ThemeClick {
    let id = egui::Id::new(("cinder-theme-card", t.id.as_str(), t.builtin));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp, hover) = lifting_card(ui, rect, id, sense, selected);
    let painter = ui.painter().clone();
    let tint = t
        .swatch
        .first()
        .and_then(|c| hex_color(c))
        .unwrap_or(style::content());
    let accent = t
        .swatch
        .get(1)
        .and_then(|c| hex_color(c))
        .unwrap_or(style::brand());
    let preview = Rect::from_min_size(
        rect.min + vec2(12.0, 12.0),
        vec2(rect.width() - 24.0, 112.0),
    );
    discord_preview(&painter, preview, tint, accent);

    let inner = Rect::from_min_max(
        pos2(rect.left() + 18.0, preview.bottom() + 14.0),
        rect.max - vec2(18.0, 16.0),
    );
    let mut right = inner.right();
    if let Some(m) = &t.mode {
        let g = painter.layout_no_wrap(m.to_string(), w::semibold(12.0), style::text());
        let r = Rect::from_min_size(
            pos2(inner.right() - g.size().x - 14.0, inner.top() + 1.0),
            g.size() + vec2(14.0, 6.0),
        );
        painter.rect_filled(r, 6, w::raised());
        painter.galley(r.min + vec2(7.0, 3.0), g, style::text());
        right = r.left() - 8.0;
    }
    let name = w::clipped(
        &painter,
        &t.name,
        w::bold(16.5),
        w::heading_color(),
        right - inner.left(),
        1,
    );
    let name_h = name.size().y;
    painter.galley(inner.min, name, w::heading_color());

    let mut meta = String::new();
    if !t.builtin {
        if let Some(a) = &t.author {
            meta = format!("by {a} \u{b7} ");
        }
        meta.push_str(&format!("{}.json", t.id));
    }
    let (text, color) = match t.problems.first() {
        Some(problem) => (problem.clone(), style::DANGER),
        None => {
            let d = t.description.clone().unwrap_or_default();
            (
                if meta.is_empty() {
                    d
                } else {
                    format!("{meta}\n{d}")
                },
                style::text_muted(),
            )
        }
    };
    let desc = w::clipped(&painter, &text, w::regular(13.5), color, inner.width(), 2);
    painter.galley(pos2(inner.left(), inner.top() + name_h + 6.0), desc, color);

    let line_y = inner.bottom() - 30.0;
    painter.hline(inner.x_range(), line_y, Stroke::new(1.0_f32, w::border()));
    let fy = inner.bottom() - 10.0;
    // edit mine, customise a copy of a built-in
    let mut edit = false;
    let edit_label = match (t.id.is_empty(), t.builtin) {
        (true, _) => None,
        (false, true) => Some("Customise"),
        (false, false) => Some("Edit"),
    };
    if let Some(label) = edit_label {
        let size = painter
            .layout_no_wrap(label.into(), w::semibold(13.5), style::text_muted())
            .size();
        let er = Rect::from_min_size(
            pos2(inner.right() - size.x - 8.0, fy - size.y / 2.0 - 4.0),
            size + vec2(8.0, 8.0),
        );
        let r = ui
            .interact(er, id.with("edit"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let c = if r.hovered() {
            w::heading_color()
        } else {
            style::text_muted()
        };
        let g = painter.layout_no_wrap(label.into(), w::semibold(13.5), c);
        painter.galley(er.min + vec2(4.0, 4.0), g, c);
        edit = r.clicked();
    }
    if selected {
        let c = style::OK;
        painter.circle_filled(pos2(inner.left() + 8.0, fy), 8.0, c.gamma_multiply(0.25));
        w::draw_icon(
            &painter,
            Rect::from_center_size(pos2(inner.left() + 8.0, fy), vec2(10.0, 10.0)),
            Icon::Check,
            c,
        );
        let g = painter.layout_no_wrap("Active".into(), w::semibold(14.0), c);
        painter.galley(pos2(inner.left() + 22.0, fy - g.size().y / 2.0), g, c);
    } else if enabled {
        let c = w::mix(w::brand_text(), w::heading_color(), hover * 0.6);
        let g = painter.layout_no_wrap("Apply".into(), w::semibold(14.0), c);
        let gw = g.size().x;
        painter.galley(pos2(inner.left(), fy - g.size().y / 2.0), g, c);
        w::draw_icon(
            &painter,
            Rect::from_center_size(
                pos2(inner.left() + gw + 10.0 + 2.0 * hover, fy),
                vec2(10.0, 10.0),
            ),
            Icon::ChevronRight,
            c,
        );
    } else {
        let g =
            painter.layout_no_wrap("Can't apply".into(), w::semibold(14.0), style::text_muted());
        painter.galley(
            pos2(inner.left(), fy - g.size().y / 2.0),
            g,
            style::text_muted(),
        );
    }
    if edit {
        ThemeClick::Edit
    } else if enabled && resp.clicked() {
        ThemeClick::Apply
    } else {
        ThemeClick::None
    }
}

/// mini discord: server icons, channel list, a few messages
fn discord_preview(p: &egui::Painter, r: Rect, tint: Color32, accent: Color32) {
    let p = p.with_clip_rect(r);
    let light = tint.r() as u32 + tint.g() as u32 + tint.b() as u32 > 3 * 128;
    let shade = |t: f32| {
        if light {
            w::mix(tint, Color32::BLACK, t * 0.35)
        } else {
            w::mix(tint, Color32::BLACK, t)
        }
    };
    let ink = |a: f32| {
        if light {
            Color32::BLACK.gamma_multiply(a)
        } else {
            Color32::WHITE.gamma_multiply(a)
        }
    };
    p.rect_filled(r, 10, shade(0.32));
    for i in 0..4 {
        let c = pos2(r.left() + 16.0, r.top() + 18.0 + i as f32 * 24.0);
        let fill = if i == 0 {
            accent
        } else {
            w::mix(shade(0.1), ink(1.0), 0.08)
        };
        p.circle_filled(c, 8.5, fill);
    }
    let list_w = (r.width() * 0.3).clamp(48.0, 90.0);
    let list = Rect::from_min_max(
        pos2(r.left() + 32.0, r.top() + 8.0),
        pos2(r.left() + 32.0 + list_w, r.bottom()),
    );
    p.rect_filled(
        list,
        CornerRadius {
            nw: 8,
            ne: 0,
            sw: 0,
            se: 0,
        },
        shade(0.16),
    );
    for i in 0..5 {
        let y = list.top() + 14.0 + i as f32 * 15.0;
        let wdt = list.width() * [0.7, 0.5, 0.62, 0.45, 0.55][i];
        let c = if i == 1 { ink(0.55) } else { ink(0.22) };
        if i == 1 {
            p.rect_filled(
                Rect::from_min_size(
                    pos2(list.left() + 5.0, y - 5.0),
                    vec2(list.width() - 10.0, 12.0),
                ),
                4,
                ink(0.08),
            );
        }
        p.rect_filled(
            Rect::from_min_size(pos2(list.left() + 10.0, y - 2.0), vec2(wdt - 14.0, 4.0)),
            2,
            c,
        );
    }
    let chat = Rect::from_min_max(pos2(list.right(), r.top() + 8.0), r.max);
    p.rect_filled(chat, 0, tint);
    for i in 0..2 {
        let y = chat.top() + 18.0 + i as f32 * 30.0;
        p.circle_filled(
            pos2(chat.left() + 16.0, y + 4.0),
            7.0,
            if i == 0 {
                w::mix(accent, ink(1.0), 0.2)
            } else {
                ink(0.3)
            },
        );
        p.rect_filled(
            Rect::from_min_size(
                pos2(chat.left() + 30.0, y - 1.0),
                vec2(chat.width() * 0.25, 4.0),
            ),
            2,
            ink(0.5),
        );
        p.rect_filled(
            Rect::from_min_size(
                pos2(chat.left() + 30.0, y + 7.0),
                vec2(chat.width() * [0.55, 0.4][i], 4.0),
            ),
            2,
            ink(0.22),
        );
    }
    let input = Rect::from_min_max(
        pos2(chat.left() + 10.0, chat.bottom() - 26.0),
        pos2(chat.right() - 10.0, chat.bottom() - 8.0),
    );
    p.rect_filled(input, 6, shade(0.12));
    p.rect_filled(
        Rect::from_min_max(
            pos2(input.right() - 26.0, input.top() + 3.0),
            pos2(input.right() - 4.0, input.bottom() - 3.0),
        ),
        4,
        accent,
    );
    p.rect_stroke(r, 10, Stroke::new(1.0_f32, ink(0.08)), StrokeKind::Inside);
}

fn nav_item(ui: &mut egui::Ui, icon: Icon, label: &str, selected: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.12);
    let sel = ui
        .ctx()
        .animate_bool_with_time(r.id.with("sel"), selected, 0.18);
    let p = ui.painter();
    let fill = w::mix(
        w::raised().gamma_multiply(hover),
        style::brand().gamma_multiply(0.2),
        sel,
    );
    p.rect_filled(rect, 10, fill);
    if sel > 0.01 {
        let h = 20.0 * sel;
        p.rect_filled(
            Rect::from_center_size(pos2(rect.left() + 1.5, rect.center().y), vec2(3.0, h)),
            2,
            style::brand(),
        );
    }
    let ic = w::mix(style::text_muted(), w::brand_text(), sel);
    w::draw_icon(
        p,
        Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(17.0, 17.0)),
        icon,
        ic,
    );
    let tc = w::mix(style::text(), w::heading_color(), sel.max(hover * 0.6));
    let g = p.layout_no_wrap(label.to_owned(), w::semibold(15.0), tc);
    p.galley(
        pos2(rect.left() + 42.0, rect.center().y - g.size().y / 2.0),
        g,
        tc,
    );
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn place(e: &crate::message_log::Entry) -> String {
    match (&e.channel, &e.guild, e.guild_id) {
        (Some(c), Some(g), _) => format!("#{c} \u{b7} {g}"),
        (Some(c), None, Some(_)) => format!("#{c}"),
        (Some(c), None, None) => format!("DM with {c}"),
        (None, Some(g), _) => format!("a channel in {g}"),
        (None, None, Some(_)) => "a server channel".to_string(),
        (None, None, None) => "a DM".to_string(),
    }
}

fn or_no_text(s: &str) -> &str {
    if s.is_empty() {
        "(no text)"
    } else {
        s
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn ago(now: i64, then: i64) -> String {
    let s = (now - then).max(0) / 1000;
    match s {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86_400),
    }
}

/// utc (y, mo, d, h, mi, s) from epoch ms
fn civil(ms: i64) -> (i64, u32, u32, u32, u32, u32) {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // howard hinnant's days-to-civil
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        (rem % 3600 / 60) as u32,
        (rem % 60) as u32,
    )
}

fn utc(ms: i64) -> String {
    let (y, mo, d, h, mi, _) = civil(ms);
    format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

fn file_stamp(ms: i64) -> String {
    let (y, mo, d, h, mi, s) = civil(ms);
    format!("{y}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// customize on the themes page + sharing on the about page
impl SettingsApp {
    fn customize_card(&mut self, ui: &mut egui::Ui) {
        use crate::themes::areas::AREAS;
        let before = self.settings.theme_tweaks.clone();
        let mut t = before.clone();
        let palette = self.settings.active_theme.as_ref().is_some_and(|id| {
            self.themes
                .iter()
                .chain(self.builtins.iter())
                .any(|e| &e.id == id && e.palette)
        });
        let colours = &mut self.plugin_colours;
        let mut start: Option<&'static str> = None;
        let mut start_accent = false;
        let mut reset_all = false;
        w::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let room = ui.available_width();
                ui.vertical(|ui| {
                    ui.set_width((room - 80.0).max(200.0));
                    w::text_line(ui, "Customize", w::bold(18.0), w::heading_color());
                    ui.add_space(2.0);
                    w::paragraph(
                        ui,
                        "Sliders and colours for parts of Discord, on top of whichever theme is picked (Discord's own too).",
                        w::regular(14.0),
                        style::text_muted(),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    w::toggle_enabled(ui, &mut t.on, true);
                });
            });
            if !t.on {
                return;
            }
            ui.add_space(16.0);
            w::text_line(ui, "ADJUST", w::bold(12.0), style::text_muted());
            ui.add_space(8.0);
            let slider = |ui: &mut egui::Ui, title: &str, help: &str, v: &mut i32| {
                setting_row(ui, title, help, 330.0, |ui| {
                    ui.spacing_mut().slider_width = 190.0;
                    ui.add(egui::Slider::new(v, -100..=100));
                    if *v != 0 && w::link(ui, "Reset").clicked() {
                        *v = 0;
                    }
                });
            };
            slider(ui, "Brightness", "Darker or lighter backgrounds.", &mut t.brightness);
            ui.add_space(8.0);
            slider(ui, "Saturation", "Greyer or more colourful, everywhere.", &mut t.saturation);
            ui.add_space(8.0);
            slider(ui, "Text contrast", "Softer or crisper text.", &mut t.contrast);
            if palette || t.accent.is_some() || t.strength.is_some() {
                ui.add_space(8.0);
                let help = if t.strength.is_some() {
                    "How far the theme's colours go."
                } else {
                    "How far the theme's colours go. Using the theme's own."
                };
                setting_row(ui, "Theme strength", help, 330.0, |ui| {
                    ui.spacing_mut().slider_width = 190.0;
                    let mut v = t.strength.unwrap_or(85) as i32;
                    if ui.add(egui::Slider::new(&mut v, 0..=100)).changed() {
                        t.strength = Some(v as u8);
                    }
                    if t.strength.is_some() && w::link(ui, "Reset").clicked() {
                        t.strength = None;
                    }
                });
            }
            ui.add_space(8.0);
            setting_row(ui, "Accent colour", "Buttons, links, switches and other highlights.", 230.0, |ui| {
                let mut on = t.accent.is_some();
                if w::toggle_enabled(ui, &mut on, true).changed() {
                    if on {
                        start_accent = true;
                    } else {
                        t.accent = None;
                    }
                }
                if let Some(hex) = &t.accent {
                    let field = colours
                        .entry(("#tweaks".into(), "accent".into()))
                        .or_insert_with(|| ColorField::of(Some(hex), Color32::WHITE));
                    if field.hex() != *hex {
                        *field = ColorField::of(Some(hex), Color32::WHITE);
                    }
                    ui.add_space(8.0);
                    if field.ui(ui, false) {
                        t.accent = Some(field.hex());
                    }
                }
            });

            ui.add_space(18.0);
            w::text_line(ui, "PARTS OF DISCORD", w::bold(12.0), style::text_muted());
            ui.add_space(8.0);
            for (i, a) in AREAS.iter().enumerate() {
                if i > 0 {
                    ui.add_space(5.0);
                    w::divider(ui);
                    ui.add_space(5.0);
                }
                setting_row(ui, a.name, a.help, 230.0, |ui| {
                    let mut on = t.areas.contains_key(a.id);
                    if w::toggle_enabled(ui, &mut on, true).changed() {
                        if on {
                            start = Some(a.id);
                        } else {
                            t.areas.remove(a.id);
                        }
                    }
                    if let Some(hex) = t.areas.get(a.id).cloned() {
                        let field = colours
                            .entry(("#tweaks".into(), a.id.into()))
                            .or_insert_with(|| ColorField::of(Some(&hex), Color32::WHITE));
                        if field.hex() != hex {
                            *field = ColorField::of(Some(&hex), Color32::WHITE);
                        }
                        ui.add_space(8.0);
                        if field.ui(ui, false) {
                            t.areas.insert(a.id.into(), field.hex());
                        }
                    }
                });
            }
            ui.add_space(14.0);
            reset_all = w::link(ui, "Reset everything").clicked();
        });
        if reset_all {
            t = crate::themes::tweaks::Tweaks {
                on: true,
                ..Default::default()
            };
        }
        // a part / the accent starts from the colour it has right now
        if let Some(id) = start {
            t.areas.insert(id.into(), self.colour_now(id));
        }
        if start_accent {
            t.accent = Some(self.colour_now("buttons"));
        }
        if t != before {
            self.settings.theme_tweaks = t;
            self.tweak_dirty = Some(Instant::now());
        }
        if let Some(at) = self.tweak_dirty {
            if at.elapsed() >= Duration::from_millis(400) && self.live_pending.is_none() {
                self.tweak_dirty = None;
                self.save();
                self.start_live(ui.ctx(), self.settings.active_theme.clone());
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
        }
    }

    /// what an area's first plain token looks like now, #rrggbb
    fn colour_now(&self, area: &str) -> String {
        let fallback = "#808080".to_string();
        let Some(a) = crate::themes::areas::get(area) else {
            return fallback;
        };
        let spec = crate::themes::effective_spec(self.settings.active_theme.as_deref())
            .ok()
            .flatten();
        let light = spec.as_ref().and_then(|s| s.mode.as_deref()) == Some("light");
        let tokens: Vec<&str> = a.tokens.iter().copied().filter(|t| !t.ends_with('*')).collect();
        crate::themes::derived_colors(spec.as_ref(), light, &tokens)
            .and_then(|v| v.into_iter().flatten().next())
            .map(|c| format!("#{:06x}", c >> 8))
            .unwrap_or(fallback)
    }

    fn share_card(&mut self, ui: &mut egui::Ui) {
        let (mut copy, mut file, mut paste, mut apply, mut cancel) =
            (false, false, false, false, false);
        let copied = self
            .share_copied
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        let mut typed = false;
        w::titled_card(ui, "Share your setup", |ui| {
            w::paragraph(
                ui,
                "One code with your theme and its customizations, the plugins you have on and their options. Send it to someone with Cinder and they paste it below. Permissions, imported sound files and the message log stay on this PC.",
                w::regular(14.0),
                style::text_muted(),
            );
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                copy = w::button(
                    ui,
                    Kind::Primary,
                    Some(if copied { Icon::Check } else { Icon::Sparkle }),
                    if copied { "Copied" } else { "Copy share code" },
                )
                .clicked();
                file = w::button(ui, Kind::Secondary, Some(Icon::Folder), "Save as JSON file")
                    .clicked();
            });
            ui.add_space(14.0);
            w::divider(ui);
            ui.add_space(12.0);
            w::text_line(ui, "Use someone's setup", w::semibold(15.0), w::heading_color());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let room = ui.available_width();
                let r = super::theme_builder::input(
                    ui,
                    egui::TextEdit::singleline(&mut self.share_text)
                        .desired_width((room - 110.0).max(160.0))
                        .hint_text("Paste a code (CINDER1-...) or a settings JSON"),
                );
                typed = r.changed();
                paste = w::button(ui, Kind::Secondary, None, "Paste").clicked();
            });
            match &self.share_preview {
                Some(Ok(b)) => {
                    ui.add_space(10.0);
                    let lines = crate::share::describe(b, &self.plugins, &self.builtins);
                    w::callout(ui, Icon::Info, style::brand(), |ui| {
                        w::text_line(ui, "This replaces your:", w::semibold(14.0), w::heading_color());
                        for l in &lines {
                            w::paragraph(ui, &format!("\u{2022} {l}"), w::regular(14.0), style::text());
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        apply = w::button(ui, Kind::Primary, Some(Icon::Check), "Use this setup")
                            .clicked();
                        cancel = w::button(ui, Kind::Secondary, None, "Cancel").clicked();
                    });
                }
                Some(Err(e)) => {
                    ui.add_space(10.0);
                    w::banner(ui, Icon::Warning, style::DANGER, e);
                }
                None => {}
            }
        });
        if paste {
            if let Some(text) = crate::clipboard::get() {
                self.share_text = text.trim().to_string();
                typed = true;
            }
        }
        if typed {
            let text = self.share_text.trim();
            self.share_preview = (!text.is_empty()).then(|| crate::share::decode(text));
        }
        if cancel {
            self.share_text.clear();
            self.share_preview = None;
        }
        if copy || file {
            let b = crate::share::collect(&self.settings, crate::paths::themes_dir().as_deref());
            if copy {
                crate::clipboard::set(&crate::share::encode(&b));
                self.share_copied = Some(Instant::now());
            } else {
                self.save_share_file(&crate::share::to_json(&b));
            }
        }
        if apply {
            if let Some(Ok(b)) = self.share_preview.take() {
                self.use_setup(ui.ctx(), &b);
            }
        }
        if copied {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    fn save_share_file(&mut self, json: &str) {
        let dir = std::env::var_os("USERPROFILE")
            .map(|h| PathBuf::from(h).join("Downloads"))
            .filter(|d| d.is_dir())
            .or_else(crate::paths::root);
        let Some(dir) = dir else { return };
        let path = dir.join(format!("cinder-settings-{}.json", file_stamp(now_ms())));
        match std::fs::write(&path, json) {
            Ok(()) => {
                self.message = Some((format!("Saved to {}", path.display()), style::OK));
                let _ = std::process::Command::new("explorer")
                    .arg(format!("/select,{}", path.display()))
                    .spawn();
            }
            Err(e) => self.message = Some((format!("Couldn't save the file: {e}"), style::DANGER)),
        }
    }

    fn use_setup(&mut self, ctx: &egui::Context, b: &crate::share::Bundle) {
        self.rescan();
        let plugins = self.plugins.clone();
        let dir = crate::paths::themes_dir();
        let out = match crate::share::apply(b, &mut self.settings, &plugins, dir.as_deref()) {
            Ok(out) => out,
            Err(e) => {
                self.message = Some((format!("Couldn't use that setup: {e}"), style::DANGER));
                return;
            }
        };
        // these keep their own copy, the save below reads the paused flag back from disk
        crate::uploads::set_paused(self.settings.anonymise_paused);
        crate::message_log::set_in_chat(!self.settings.message_log_hide_in_chat);
        self.save();
        if let Err(e) = crate::sounds::refresh(&self.settings.sounds) {
            log::warn!("sounds: {e}");
        }
        crate::plugins::sync();
        self.plugin_text.clear();
        self.plugin_num.clear();
        self.plugin_colours.clear();
        self.tweak_dirty = None;
        self.start_live(ctx, self.settings.active_theme.clone());
        self.rescan();
        self.share_text.clear();
        let mut msg = "Setup imported.".to_string();
        if let Some(t) = &out.theme_added {
            msg.push_str(&format!(" Added the theme \"{t}\"."));
        }
        if !out.missing.is_empty() {
            msg.push_str(&format!(
                " Not installed: {}. Get them on the Plugins page and import again.",
                out.missing.join(", ")
            ));
        }
        if !out.need_permissions.is_empty() {
            msg.push_str(&format!(
                " {} asks for permissions: allow them on its page.",
                out.need_permissions.join(", ")
            ));
        }
        let colour = if out.missing.is_empty() && out.need_permissions.is_empty() {
            style::OK
        } else {
            style::WARN
        };
        self.message = Some((msg, colour));
    }
}

/// title + help on the left, `control` on the right (`right` px for it)
fn setting_row(
    ui: &mut egui::Ui,
    title: &str,
    help: &str,
    right: f32,
    control: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        let room = ui.available_width();
        ui.vertical(|ui| {
            ui.set_width((room - right - 12.0).max(120.0));
            w::text_line(ui, title, w::semibold(15.0), w::heading_color());
            if !help.is_empty() {
                ui.add_space(2.0);
                w::paragraph(ui, help, w::regular(13.5), style::text_muted());
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
    });
}

fn hex_color(s: &str) -> Option<egui::Color32> {
    let v = crate::themes::mana::parse_color(s)?;
    let [r, g, b, _a] = v.to_be_bytes();
    Some(egui::Color32::from_rgb(r, g, b))
}

/// a card a plugin put on its page: rows of text, maybe a button under them
fn plugin_page_card(
    ui: &mut egui::Ui,
    plugin: &str,
    id: u32,
    card: &crate::plugin_page::Section,
) {
    w::titled_card(ui, &card.title, |ui| {
        if card.rows.is_empty() && !card.empty.is_empty() {
            w::paragraph(ui, &card.empty, w::regular(14.5), style::text_muted());
        }
        for (i, row) in card.rows.iter().enumerate() {
            if i > 0 {
                ui.add_space(6.0);
            }
            w::paragraph(ui, &row.text, w::regular(14.5), style::text());
            if !row.detail.is_empty() {
                w::text_line(ui, &row.detail, w::regular(12.5), style::text_muted());
            }
        }
        if let Some(b) = &card.button {
            ui.add_space(12.0);
            if w::button_sized(ui, Kind::Secondary, None, b, 34.0).clicked() {
                crate::plugin_page::clicked(plugin, id);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// screenshots every page as .bmp into CINDER_UI_PREVIEW (no-op without it)
    /// CINDER_UI_PREVIEW_SIZE=w,h sets the window size
    #[test]
    #[ignore]
    fn ui_preview() {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        let Some(out) = std::env::var_os("CINDER_UI_PREVIEW").map(PathBuf::from) else {
            return;
        };
        let size = std::env::var("CINDER_UI_PREVIEW_SIZE")
            .ok()
            .and_then(|s| {
                let (w, h) = s.split_once(',')?;
                Some([w.parse().ok()?, h.parse().ok()?])
            })
            .unwrap_or([1180.0_f32, 800.0]);
        struct Preview {
            app: SettingsApp,
            step: usize,
            frames: u32,
            out: PathBuf,
        }
        // (file, page, plugin or "builder", log open, zoom: below 1 to see all of it)
        const SHOTS: [(&str, Page, Option<&str>, bool, f32); 17] = [
            ("notifications", Page::Themes, Some("notices"), false, 1.0),
            ("plugins", Page::Plugins, None, false, 1.0),
            ("browse-plugins", Page::Plugins, Some("browse"), false, 1.0),
            ("browse-themes", Page::Themes, Some("browse"), false, 1.0),
            ("plugin-logger", Page::Plugins, Some("message-logger"), false, 1.0),
            ("message-log", Page::Plugins, None, true, 1.0),
            ("themes", Page::Themes, None, false, 1.0),
            ("themes-all", Page::Themes, None, false, 0.42),
            // scrolled to the bottom: customize
            ("themes-mid", Page::Themes, None, false, 0.7),
            ("themes-bottom", Page::Themes, None, false, 0.7),
            ("theme-builder", Page::Themes, Some("builder"), false, 1.0),
            ("theme-builder-all", Page::Themes, Some("builder"), false, 0.42),
            ("plugin-relations", Page::Plugins, Some("relations-manager"), false, 1.0),
            ("plugin-sounds", Page::Plugins, Some("custom-sounds"), false, 1.0),
            ("plugin-options", Page::Plugins, Some("demo-options"), false, 0.62),
            ("about", Page::About, None, false, 1.0),
            ("about-all", Page::About, None, false, 0.6),
        ];
        impl eframe::App for Preview {
            fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
                // -bottom scrolls all the way, -mid about two screens
                let name = SHOTS.get(self.step).map_or("", |s| s.0);
                let per_frame = if name.ends_with("-bottom") {
                    2000.0
                } else if name.ends_with("-mid") {
                    60.0
                } else {
                    0.0
                };
                if per_frame > 0.0 && self.frames < 20 {
                    raw.events.push(egui::Event::PointerMoved(pos2(700.0, 400.0)));
                    raw.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0.0, -per_frame),
                        modifiers: Default::default(),
                    });
                }
            }

            fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
                let shot = ctx.input(|i| {
                    i.events.iter().find_map(|e| match e {
                        egui::Event::Screenshot { image, .. } => Some(image.clone()),
                        _ => None,
                    })
                });
                if let Some(img) = shot {
                    let name = SHOTS[self.step].0;
                    save_bmp(&self.out.join(format!("{name}.bmp")), &img);
                    crate::notifications::clear();
                    self.step += 1;
                    self.frames = 0;
                }
                if self.step >= SHOTS.len() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                let (_, page, plugin, log, zoom) = SHOTS[self.step];
                // demo state lives in memory only, nothing here is ever saved
                self.app.last_scan = Some(Instant::now());
                self.app.go_to(page);
                if plugin == Some("builder") {
                    if self.app.builder.is_none() {
                        let mut d = catalog::load_draft(std::path::Path::new("."), "builtin:ember")
                            .unwrap();
                        d.name = "Sunset Glow".into();
                        d.colors.insert("text-link".into(), "#ffb199".into());
                        d.areas.insert("chat".into(), "#24171c".into());
                        d.areas.insert("buttons".into(), "#ff8a3d".into());
                        let mut b = super::super::theme_builder::Builder::from_draft(&d, None);
                        b.live = false;
                        self.app.builder = Some(b);
                    }
                } else if plugin == Some("notices") {
                    if self.frames == 0 {
                        use crate::notifications::{push, Kind as N};
                        let _ = push("\"Star\" is applied", "539 colours changed in Discord's dark theme.", N::Success, None);
                        let _ = push("Stretch break", "", N::Info, Some("Ghost Hour"));
                        let _ = push("Couldn't install Translate", "it needs quick-reactions, which couldn't be installed: the download didn't match its checksum", N::Error, None);
                    }
                } else if plugin == Some("browse") {
                    self.app.builder = None;
                    self.app.plugin_open = None;
                    self.app.browse = Some(match page {
                        Page::Themes => crate::directory::Kind::Theme,
                        _ => crate::directory::Kind::Plugin,
                    });
                } else {
                    self.app.builder = None;
                    self.app.plugin_open = plugin.map(String::from);
                    self.app.browse = None;
                }
                ctx.set_zoom_factor(zoom);
                self.app.log_open = log;
                self.app.frame(ctx);
                self.frames += 1;
                if self.frames == 30 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                }
                ctx.request_repaint();
            }
        }
        let _ = std::fs::create_dir_all(&out);
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title("Cinder preview")
                .with_inner_size(size),
            run_and_return: true,
            event_loop_builder: Some(Box::new(|b| {
                b.with_any_thread(true);
            })),
            ..Default::default()
        };
        eframe::run_native(
            "Cinder preview",
            options,
            Box::new(move |cc| {
                style::apply(&cc.egui_ctx);
                let mut app = SettingsApp::new();
                app.rescan();
                demo(&mut app);
                Ok(Box::new(Preview {
                    app,
                    step: 0,
                    frames: 0,
                    out,
                }))
            }),
        )
        .expect("the preview window runs");
    }

    /// a plugin with every kind of option, customize in use, a pasted share code
    fn demo(app: &mut SettingsApp) {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let dl = |id: &str| {
            serde_json::json!({"url": format!("/api/plugins/{id}/commits/{sha}/download"),
                "format": "zip", "sha256": "0".repeat(64), "size": 1000})
        };
        let list = serde_json::json!({"schemaVersion": 1,
            "plugins": [
                {"id": "message-logger", "name": "Message Logger", "author": "Cinder", "official": true,
                 "summary": "Retain edits and deletions of messages received while the plugin is active.", "version": "1.0.0"},
                {"id": "quick-reactions", "name": "Quick Reactions", "author": "fluxxy", "version": "1.2.0",
                 "summary": "Adds your five most used emoji as one-click reactions under every message.", "download": dl("quick-reactions")},
                {"id": "translate", "name": "Translate", "author": "someone", "version": "0.3.1",
                 "summary": "Translates messages into your language with a button in the message box.",
                 "dependencies": ["quick-reactions"], "download": dl("translate")},
                {"id": "future-thing", "name": "Future Thing", "author": "someone", "version": "2.0.0",
                 "minCinderVersion": "99.0.0", "summary": "Needs a newer Cinder than this one.", "download": dl("future-thing")},
                {"id": "broken", "name": "Broken Download", "author": "someone", "version": "1.0.0",
                 "summary": "Its download didn't match the checksum.", "download": dl("broken")}],
            "themes": [
                {"id": "ember-night", "name": "Ember Night", "author": "Cinder", "official": true, "version": "1.0.0",
                 "summary": "Warm dark theme with orange accents.",
                 "download": {"url": format!("/api/themes/ember-night/commits/{sha}/download"), "format": "json", "sha256": "0".repeat(64), "size": 900}}],
            "removed": []});
        crate::directory::preview(
            &list.to_string(),
            &["translate"],
            &[("broken", "the download doesn't match the site's checksum")],
        );
        let manifest = serde_json::json!([
            {"type": "heading", "label": "Look"},
            {"id": "greeting", "type": "text", "label": "Greeting", "help": "Shown when it starts.", "default": "hi", "placeholder": "say something"},
            {"id": "loud", "type": "toggle", "label": "Loud mode", "help": "Logs every step.", "default": false},
            {"id": "tint", "type": "colour", "label": "Tint", "help": "Colour of the overlay.", "default": "#ff8a3d"},
            {"type": "heading", "label": "Timing"},
            {"id": "delay", "type": "slider", "label": "Delay", "help": "Wait before it acts.", "min": 0, "max": 60, "step": 5, "unit": "s", "default": 10},
            {"id": "mode", "type": "select", "label": "Mode", "options": [{"value": "calm", "label": "Calm"}, {"value": "wild", "label": "Wild"}]},
            {"id": "notes", "type": "text", "label": "Notes", "multiline": true}
        ]);
        app.plugins.push(PluginEntry {
            id: "demo-options".into(),
            name: "Options Demo".into(),
            version: Some("1.0.0".into()),
            author: Some("Cinder".into()),
            description: Some("Shows every kind of option a plugin can have.".into()),
            main: PathBuf::from("plugin.wasm"),
            permissions: Vec::new(),
            events: Vec::new(),
            settings: crate::plugin_settings::parse(&manifest).unwrap(),
            problems: Vec::new(),
        });
        app.settings.plugin_settings.insert(
            "demo-options".into(),
            [
                ("delay".to_string(), serde_json::json!(25)),
                ("loud".to_string(), serde_json::json!(true)),
            ]
            .into(),
        );
        let t = &mut app.settings.theme_tweaks;
        t.on = true;
        t.brightness = -20;
        t.contrast = 30;
        t.accent = Some("#ff8a3d".into());
        t.areas.insert("chat".into(), "#24171c".into());
        t.areas.insert("buttons".into(), "#ff7a5c".into());
        let code = crate::share::encode(&crate::share::collect(&app.settings, None));
        app.share_preview = Some(crate::share::decode(&code));
        app.share_text = code;
    }

    fn save_bmp(path: &std::path::Path, img: &egui::ColorImage) {
        let [w, h] = img.size;
        let row = (w * 3).div_ceil(4) * 4;
        let mut data = Vec::with_capacity(54 + row * h);
        data.extend_from_slice(b"BM");
        data.extend_from_slice(&((54 + row * h) as u32).to_le_bytes());
        data.extend_from_slice(&[0; 4]);
        data.extend_from_slice(&54u32.to_le_bytes());
        data.extend_from_slice(&40u32.to_le_bytes());
        data.extend_from_slice(&(w as i32).to_le_bytes());
        data.extend_from_slice(&(h as i32).to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&24u16.to_le_bytes());
        data.extend_from_slice(&[0; 24]);
        for y in (0..h).rev() {
            for x in 0..w {
                let c = img.pixels[y * w + x];
                data.extend_from_slice(&[c.b(), c.g(), c.r()]);
            }
            data.resize(data.len() + row - w * 3, 0);
        }
        std::fs::write(path, data).expect("the preview is written");
    }

    #[test]
    fn dates_are_utc_calendar_dates() {
        assert_eq!(super::utc(0), "1970-01-01 00:00");
        // 2024-02-29 12:34:56 utc
        assert_eq!(super::utc(1_709_210_096_000), "2024-02-29 12:34");
        assert_eq!(super::file_stamp(1_709_210_096_000), "20240229-123456");
    }
}
