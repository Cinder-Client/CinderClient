//! The settings window's pages, laid out like a Discord settings section.

use super::{style, Page};
use crate::catalog::{self, PluginEntry, ThemeEntry};
use crate::settings::Settings;
use eframe::egui::{self, RichText};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// How often the plugin/theme folders are re-read while the window is shown.
const RESCAN_EVERY: Duration = Duration::from_secs(2);
/// Inside Discord's settings: the column's widest, the least room beside it,
/// and the space above and below (logical pixels, as Discord's own pages).
const EMBEDDED_WIDTH: f32 = 696.0;
const EMBEDDED_SIDE: f32 = 40.0;
const EMBEDDED_TOP: f32 = 64.0;

pub struct SettingsApp {
    page: Page,
    settings: Settings,
    themes: Vec<ThemeEntry>,
    plugins: Vec<PluginEntry>,
    last_scan: Option<Instant>,
    /// One-line feedback (e.g. a failed save), shown at the top of the page.
    message: Option<(String, egui::Color32)>,
    builtins: Vec<ThemeEntry>,
    /// A live theme switch in progress: the theme, and where its result comes.
    live_pending: Option<(Option<String>, Receiver<LiveOutcome>)>,
    /// The last live switch's theme and result.
    live_last: Option<(Option<String>, LiveOutcome)>,
    /// The theme generation this context's style was made for.
    style_generation: u64,
    /// The Plugins page shows the message log instead of the plugin list.
    log_open: bool,
    /// The message log as last read, and its generation.
    log_entries: Vec<crate::message_log::Entry>,
    log_generation: u64,
}

type LiveOutcome = Result<crate::themes::LiveResult, String>;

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
        }
    }

    fn rescan(&mut self) {
        // The settings window and the page inside Discord's settings each
        // keep a copy; changes are saved straight away, so re-reading keeps
        // both current.
        self.settings = Settings::load();
        self.themes = crate::paths::themes_dir()
            .map(|d| catalog::scan_themes(&d))
            .unwrap_or_default();
        self.plugins = crate::paths::plugins_dir()
            .map(|d| catalog::scan_plugins(&d))
            .unwrap_or_default();
        self.last_scan = Some(Instant::now());
    }

    fn save(&mut self) {
        // What's switched elsewhere (the composer's toggle, the tour) is
        // kept as it is on disk, not as this copy last saw it.
        let disk = Settings::load();
        self.settings.anonymise_paused = disk.anonymise_paused;
        self.settings.tutorial_seen = disk.tutorial_seen;
        match self.settings.save() {
            Ok(()) => self.message = None,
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
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Contain any bug in the UI code: a panic here must never reach winit
        // (and from there Discord). On a panic, the frame is skipped and logged.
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
    /// Follow the active theme's colours.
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
            self.page = page;
        }
        // Closing hides instead: one event loop per process, so we keep it.
        let close = ctx.input(|i| i.viewport().close_requested());
        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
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
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(style::content())
                    .inner_margin(egui::Margin::symmetric(40, 28)),
            )
            .show(ctx, |ui| {
                // Measure here, outside the scroll area: its inner width isn't
                // reliably the visible width, and content wider than the view
                // gets clipped on the right.
                let width = ui.available_width().min(740.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Leave room for the scroll bar.
                        ui.set_width((width - 12.0).max(200.0));
                        self.page_body(ui);
                    });
            });
    }

    /// The current page with its feedback line above it.
    fn page_body(&mut self, ui: &mut egui::Ui) {
        if let Some((msg, color)) = self.message.clone() {
            style::notice(color).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(msg).color(color));
                    if ui.small_button("Dismiss").clicked() {
                        self.message = None;
                    }
                });
            });
            ui.add_space(8.0);
        }
        match self.page {
            Page::Plugins => self.plugins_page(ui),
            Page::Themes => self.themes_page(ui),
            Page::About => self.about_page(ui),
        }
    }

    /// One frame of `page` shown inside Discord's settings (the whole egui
    /// screen is Discord's page area). Laid out like Discord's own pages: a
    /// centred column, scrolling with the page.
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
        self.page = page;
        if self.last_scan.is_none_or(|t| t.elapsed() >= RESCAN_EVERY) {
            self.rescan();
        }
        ctx.request_repaint_after(RESCAN_EVERY);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(style::content()))
            .show(ctx, |ui| {
                let full = ui.available_width();
                let column = (full - 2.0 * EMBEDDED_SIDE).clamp(200.0, EMBEDDED_WIDTH);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(EMBEDDED_TOP);
                        ui.horizontal(|ui| {
                            ui.add_space(((full - column) / 2.0).max(0.0));
                            ui.vertical(|ui| {
                                ui.set_width(column);
                                self.page_body(ui);
                            });
                        });
                        ui.add_space(EMBEDDED_TOP);
                    });
            });
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("cinder-sidebar")
            .resizable(false)
            .exact_width(232.0)
            .frame(
                egui::Frame::new()
                    .fill(style::sidebar())
                    .inner_margin(egui::Margin {
                        left: 20,
                        right: 10,
                        top: 28,
                        bottom: 16,
                    }),
            )
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("CINDER")
                        .size(12.0)
                        .strong()
                        .color(style::text_muted()),
                );
                ui.add_space(2.0);
                for (page, label) in [
                    (Page::Plugins, "Plugins"),
                    (Page::Themes, "Themes"),
                    (Page::About, "About"),
                ] {
                    let selected = self.page == page;
                    let text = RichText::new(label).size(15.0).color(if selected {
                        egui::Color32::WHITE
                    } else {
                        style::text_muted()
                    });
                    let button = egui::Button::new(text)
                        .fill(if selected {
                            style::accent()
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .min_size(egui::vec2(ui.available_width(), 32.0));
                    if ui.add(button).clicked() {
                        self.page = page;
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.label(
                        RichText::new(format!("Cinder v{}", env!("CARGO_PKG_VERSION")))
                            .small()
                            .color(style::text_muted()),
                    );
                    ui.label(
                        RichText::new(format!("{} toggles this window", super::HOTKEY_LABEL))
                            .small()
                            .color(style::text_muted()),
                    );
                });
            });
    }

    fn page_header(ui: &mut egui::Ui, title: &str, subtitle: &str) {
        ui.heading(RichText::new(title).strong().color(egui::Color32::WHITE));
        ui.label(RichText::new(subtitle).color(style::text_muted()));
        ui.add_space(12.0);
    }

    // ------------------------------------------------------------ plugins ---

    fn plugins_page(&mut self, ui: &mut egui::Ui) {
        if self.log_open {
            self.message_log_page(ui);
            return;
        }
        Self::page_header(ui, "Plugins", "Add features to Discord. Plugins run in a sandbox and get no permissions unless you grant them.");

        ui.label(
            RichText::new(
                "Put each plugin in its own folder in the plugins folder: a plugin.json and the plugin's .wasm file. \
                 Switched-on plugins start within a few seconds, and restart when their files change.",
            )
            .color(style::text_muted()),
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            if ui.button("Open plugins folder").clicked() {
                self.open_folder(crate::paths::plugins_dir());
            }
            if ui.button("Refresh").clicked() {
                self.rescan();
            }
        });
        ui.add_space(10.0);

        if self.plugins.is_empty() {
            style::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("No plugins installed").strong());
                ui.label(RichText::new("Each plugin goes in its own folder inside the plugins folder, with a plugin.json describing it.").color(style::text_muted()));
            });
            return;
        }

        let mut changed = false;
        let mut open_log = false;
        for p in self.plugins.clone() {
            style::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                // The switch first, on the right; the details wrap in what's left.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    let mut on = self.settings.enabled_plugins.contains(&p.id);
                    if ui
                        .add_enabled(
                            p.problems.is_empty(),
                            egui::Checkbox::new(&mut on, "Enabled"),
                        )
                        .changed()
                    {
                        if on {
                            self.settings.enabled_plugins.insert(p.id.clone());
                        } else {
                            self.settings.enabled_plugins.remove(&p.id);
                        }
                        changed = true;
                    }
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        let mut title = p.name.clone();
                        if let Some(v) = &p.version {
                            title.push_str(&format!("  v{v}"));
                        }
                        ui.label(RichText::new(title).strong().color(egui::Color32::WHITE));
                        if let Some(a) = &p.author {
                            ui.label(
                                RichText::new(format!("by {a}"))
                                    .small()
                                    .color(style::text_muted()),
                            );
                        }
                        if let Some(d) = &p.description {
                            ui.label(d);
                        }
                        for problem in &p.problems {
                            ui.label(RichText::new(problem).small().color(style::DANGER));
                        }
                        if self.settings.enabled_plugins.contains(&p.id) && p.problems.is_empty() {
                            let (text, color) = match crate::plugins::status(&p.id) {
                                crate::plugins::Status::Running => {
                                    ("Running".to_string(), style::OK)
                                }
                                crate::plugins::Status::Starting => {
                                    ("Starting…".to_string(), style::text_muted())
                                }
                                crate::plugins::Status::Off => {
                                    ("Waiting to start…".to_string(), style::text_muted())
                                }
                                crate::plugins::Status::Failed(e) => {
                                    (format!("Stopped: {e}"), style::DANGER)
                                }
                            };
                            ui.label(RichText::new(text).small().color(color));
                        }
                        let logger = p.id == "message-logger" || crate::message_log::held_by(&p.id);
                        if logger
                            && p.problems.is_empty()
                            && ui.button("View message log").clicked()
                        {
                            open_log = true;
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }
        if changed {
            self.save();
            crate::plugins::sync();
        }
        if open_log {
            self.log_open = true;
        }
        // Plugins change state on their own thread.
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }

    // -------------------------------------------------------- message log ---

    fn message_log_page(&mut self, ui: &mut egui::Ui) {
        use crate::message_log as ml;
        /// The newest messages shown (the log keeps more).
        const SHOW: usize = 200;
        if let Some((g, entries)) = ml::entries_since(self.log_generation) {
            self.log_generation = g;
            self.log_entries = entries;
        }
        if ui.button("< Plugins").clicked() {
            self.log_open = false;
        }
        ui.add_space(6.0);
        Self::page_header(
            ui,
            "Message log",
            "Messages that were deleted or edited while Message Logger was on.",
        );

        let (remembered, dropped) = ml::stats();
        let status = if ml::capturing() {
            format!("Logging: watching {remembered} recent message(s) for deletes and edits.")
        } else {
            "Not logging. Switch Message Logger on in Plugins.".to_string()
        };
        ui.label(RichText::new(status).small().color(style::text_muted()));
        if dropped > 0 {
            ui.label(
                RichText::new(format!(
                    "{dropped} event(s) came faster than Cinder could read them and were missed."
                ))
                .small()
                .color(style::WARN),
            );
        }
        ui.add_space(6.0);

        let mut on_disk = self.settings.message_log_on_disk;
        if ui
            .checkbox(&mut on_disk, "Keep the log after Discord closes")
            .changed()
        {
            self.settings.message_log_on_disk = on_disk;
            self.save();
            ml::set_on_disk(on_disk);
        }
        let where_ = if on_disk {
            "Saved in %LocalAppData%\\Cinder\\message-log.json. Unticking this deletes the saved copy."
        } else {
            "Only in memory: the log is gone when Discord closes."
        };
        ui.label(RichText::new(where_).small().color(style::text_muted()));
        ui.add_space(6.0);

        if ml::can_keep_in_chat() {
            let mut in_chat = !self.settings.message_log_hide_in_chat;
            if ui
                .checkbox(&mut in_chat, "Keep deleted messages in the chat, in red")
                .changed()
            {
                self.settings.message_log_hide_in_chat = !in_chat;
                self.save();
                ml::set_in_chat(in_chat);
            }
            ui.label(
                RichText::new(
                    "Discord shows them again with their text in red. They go away when Discord \
                     reloads the channel. Unticked: Discord removes them as usual, and they're \
                     only in this log.",
                )
                .small()
                .color(style::text_muted()),
            );
        }
        ui.add_space(8.0);

        let n = self.log_entries.len();
        ui.horizontal(|ui| {
            ui.label(format!("{n} message(s)"));
            if n > 0 && ui.button("Clear log").clicked() {
                ml::clear();
            }
        });
        ui.add_space(6.0);

        if n == 0 {
            style::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Nothing logged yet").strong());
                ui.label(
                    RichText::new(
                        "When someone deletes or edits a message Cinder saw arrive, it shows up here.",
                    )
                    .color(style::text_muted()),
                );
            });
            ui.ctx().request_repaint_after(Duration::from_millis(500));
            return;
        }

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let red_card = blend(style::card_bg(), style::DANGER, 0.16);
        let mut remove = None;
        for e in self.log_entries.iter().take(SHOW) {
            let deleted = e.deleted_at.is_some();
            let frame = if deleted {
                style::card().fill(red_card).stroke(egui::Stroke::new(
                    1.0_f32,
                    blend(red_card, style::DANGER, 0.5),
                ))
            } else {
                style::card()
            };
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if ui.small_button("Remove").clicked() {
                        remove = Some(e.id);
                    }
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(&e.author)
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            );
                            ui.label(RichText::new(place(e)).small().color(style::text_muted()));
                        });
                        let edits = e.edits.len();
                        let what = match e.deleted_at {
                            Some(t) if edits > 0 => {
                                format!("Deleted {} · edited {edits}×", ago(now, t))
                            }
                            Some(t) => format!("Deleted {}", ago(now, t)),
                            None => format!("Edited {edits}×, last {}", ago(now, e.last)),
                        };
                        ui.label(RichText::new(what).small().color(if deleted {
                            style::DANGER
                        } else {
                            style::WARN
                        }));
                        for ed in &e.edits {
                            ui.label(
                                RichText::new(or_no_text(&ed.content))
                                    .strikethrough()
                                    .color(style::text_muted()),
                            );
                        }
                        ui.label(RichText::new(or_no_text(&e.content)).color(if deleted {
                            style::DANGER
                        } else {
                            style::text()
                        }));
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
                });
            });
            ui.add_space(4.0);
        }
        if n > SHOW {
            ui.label(
                RichText::new(format!("Showing the newest {SHOW} of {n}."))
                    .small()
                    .color(style::text_muted()),
            );
        }
        if let Some(id) = remove {
            ml::remove(id);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }

    // ------------------------------------------------------------- themes ---

    fn themes_page(&mut self, ui: &mut egui::Ui) {
        Self::page_header(
            ui,
            "Themes",
            "Change Discord's colours. Themes apply straight away, no restart needed.",
        );

        self.poll_live();
        self.theme_status(ui);
        ui.add_space(12.0);

        let busy = self.live_pending.is_some();
        let mut selected = self.settings.active_theme.clone();

        Self::section(ui, "BUILT-IN");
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
        if let Some(i) = Self::card_grid(ui, &cards) {
            selected = (i > 0).then(|| self.builtins[i - 1].id.clone());
        }

        ui.add_space(14.0);
        Self::section(ui, "YOUR THEMES");
        ui.horizontal(|ui| {
            if ui.button("Open themes folder").clicked() {
                self.open_folder(crate::paths::themes_dir());
            }
            if ui.button("Create example theme").clicked() {
                match crate::paths::themes_dir().map(|d| catalog::write_example_theme(&d)) {
                    Some(Ok(path)) => {
                        self.message =
                            Some((format!("Example theme at {}", path.display()), style::OK));
                        self.rescan();
                    }
                    Some(Err(e)) => {
                        self.message = Some((
                            format!("Couldn't write the example theme: {e}"),
                            style::DANGER,
                        ))
                    }
                    None => {}
                }
            }
            if ui.button("Refresh").clicked() {
                self.rescan();
            }
        });
        ui.add_space(8.0);
        if self.themes.is_empty() {
            ui.label(RichText::new("No theme files yet. Put .json themes in the themes folder, or create the example to start from.").color(style::text_muted()));
        } else {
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
            if let Some(i) = Self::card_grid(ui, &cards) {
                selected = Some(self.themes[i].id.clone());
            }
        }

        // A theme that was active but whose file is gone.
        if let Some(id) = &self.settings.active_theme {
            let known = self
                .themes
                .iter()
                .chain(self.builtins.iter())
                .any(|t| &t.id == id);
            if !known {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "The active theme \"{id}\" is missing from the themes folder."
                    ))
                    .color(style::WARN),
                );
            }
        }

        if selected != self.settings.active_theme {
            self.settings.active_theme = selected.clone();
            self.save();
            self.start_live(ui.ctx(), selected);
        }

        ui.add_space(12.0);
        egui::CollapsingHeader::new("Theme file format").show(ui, |ui| {
            ui.label("A palette recolours everything: \"tint\" sets the background hue, \"accent\" replaces Discord's blurple, and \"strength\" (0 to 1) says how far to go. \"mode\" picks Discord's dark or light themes.");
            ui.label("You can also set single colours under \"colors\", using the names of Discord's own colour tokens such as background-base-lowest. Values are #rrggbb or #rrggbbaa.");
            ui.add_space(4.0);
            ui.label(RichText::new(catalog::EXAMPLE_THEME).monospace().small());
        });
    }

    fn section(ui: &mut egui::Ui, title: &str) {
        ui.label(
            RichText::new(title)
                .size(12.0)
                .strong()
                .color(style::text_muted()),
        );
        ui.add_space(4.0);
    }

    /// Theme cards (entry, selected, enabled), two per row (one when the
    /// window is narrow). Returns the index of a clicked card.
    /// Theme cards, two per row when there's room. Cards in a row are the
    /// same height: each reports how tall its content is, the row remembers
    /// the tallest (for the next frame) and every card in it gets that height.
    fn card_grid(ui: &mut egui::Ui, cards: &[(&ThemeEntry, bool, bool)]) -> Option<usize> {
        let per_row = if ui.available_width() >= 560.0 { 2 } else { 1 };
        let mut clicked = None;
        for (row, chunk) in cards.chunks(per_row).enumerate() {
            let id = ui.id().with(("theme-row", per_row, row));
            let height: f32 = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(0.0);
            let mut tallest = 0.0_f32;
            ui.columns(per_row, |cols| {
                for (i, &(t, selected, enabled)) in chunk.iter().enumerate() {
                    let (hit, natural) =
                        Self::theme_card(&mut cols[i], t, selected, enabled, height);
                    tallest = tallest.max(natural);
                    if hit {
                        clicked = Some(row * per_row + i);
                    }
                }
            });
            if (tallest - height).abs() > 0.5 {
                ui.ctx().data_mut(|d| d.insert_temp(id, tallest));
                ui.ctx().request_repaint();
            }
            ui.add_space(8.0);
        }
        clicked
    }

    /// One theme as a clickable card filling the width it's given, at least
    /// `height` tall inside. Returns whether it was clicked, and how tall its
    /// content is on its own.
    fn theme_card(
        ui: &mut egui::Ui,
        t: &ThemeEntry,
        selected: bool,
        enabled: bool,
        height: f32,
    ) -> (bool, f32) {
        let mut natural = 0.0_f32;
        let stroke = if selected {
            egui::Stroke::new(2.0_f32, style::brand())
        } else {
            egui::Stroke::new(1.0_f32, style::accent())
        };
        let frame = style::card().stroke(stroke);
        let response = ui
            .add_enabled_ui(enabled, |ui| {
                frame
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        // Before the content: a minimum set afterwards would
                        // be added below it.
                        ui.set_min_height(height.max(64.0));
                        let content = ui.horizontal(|ui| {
                            swatch(ui, &t.swatch);
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                let name_color = if selected {
                                    egui::Color32::WHITE
                                } else {
                                    style::text()
                                };
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&t.name).strong().color(name_color));
                                    if selected {
                                        ui.label(RichText::new("✔").color(style::brand()));
                                    }
                                });
                                let mut meta = Vec::new();
                                if let Some(m) = &t.mode {
                                    meta.push(m.to_string());
                                }
                                if !t.builtin {
                                    if let Some(a) = &t.author {
                                        meta.push(format!("by {a}"));
                                    }
                                    meta.push(format!("{}.json", t.id));
                                }
                                if !meta.is_empty() {
                                    ui.label(
                                        RichText::new(meta.join("  ·  "))
                                            .small()
                                            .color(style::text_muted()),
                                    );
                                }
                                if let Some(d) = &t.description {
                                    ui.label(RichText::new(d).small());
                                }
                                for problem in &t.problems {
                                    ui.label(RichText::new(problem).small().color(style::DANGER));
                                }
                            });
                        });
                        natural = content.response.rect.height().max(64.0);
                    })
                    .response
            })
            .inner;
        let response = response.interact(egui::Sense::click());
        if enabled && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        (enabled && response.clicked(), natural)
    }

    /// Switch Discord to `id` on a worker thread; the result arrives in
    /// [`Self::poll_live`].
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
                self.live_last = Some((id, Err(format!("couldn't start the theme switch: {e}"))))
            }
        }
    }

    fn poll_live(&mut self) {
        let Some((id, rx)) = &self.live_pending else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.live_last = Some((id.clone(), result));
                self.live_pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.live_last = Some((
                    id.clone(),
                    Err("the theme switch stopped unexpectedly".into()),
                ));
                self.live_pending = None;
            }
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

    /// What's applied right now, and anything that needs the user.
    fn theme_status(&self, ui: &mut egui::Ui) {
        use crate::themes::StartupTheme;

        if let Some((id, _)) = &self.live_pending {
            let name = id
                .as_deref()
                .map(|i| self.theme_name(i))
                .unwrap_or_else(|| "Discord default".into());
            style::notice(style::brand()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Applying \"{name}\"…"));
                });
            });
            return;
        }

        let effective = crate::themes::effective_theme();
        let wanted = self.settings.active_theme.clone();

        if effective == wanted {
            let Some(id) = &wanted else {
                style::notice(style::brand()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label("Using Discord's own colours. Pick a theme below to apply it.");
                });
                return;
            };
            let name = self.theme_name(id);
            // Details from whichever step applied it.
            let (tokens, themes, unknown) = match (&self.live_last, crate::themes::startup_result())
            {
                (Some((_, Ok(r))), _) => (r.tokens, r.themes.clone(), r.unknown.clone()),
                (
                    _,
                    Some(StartupTheme::Applied {
                        tokens,
                        themes,
                        unknown,
                        ..
                    }),
                ) => (*tokens, themes.clone(), unknown.clone()),
                _ => (0, Vec::new(), Vec::new()),
            };
            style::notice(style::OK).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!("\"{name}\" is applied"))
                        .strong()
                        .color(style::OK),
                );
                if tokens > 0 {
                    ui.label(format!(
                        "{tokens} colour{} changed in Discord's {} theme{}.",
                        if tokens == 1 { "" } else { "s" },
                        themes.join(", "),
                        if themes.len() == 1 { "" } else { "s" }
                    ));
                }
                if !unknown.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "Not in this Discord build, so skipped: {}",
                            unknown.join(", ")
                        ))
                        .small()
                        .color(style::WARN),
                    );
                }
            });
            return;
        }

        // What's applied differs from what's chosen: say why.
        let reason = match (&self.live_last, crate::themes::startup_result()) {
            (Some((_, Err(e))), _) => Some(e.clone()),
            (_, Some(StartupTheme::Failed { reason, .. })) => Some(reason.clone()),
            _ => None,
        };
        style::notice(style::WARN).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Restart Discord to apply your change").strong().color(style::WARN));
            if let Some(r) = reason {
                ui.label(format!("It couldn't be applied while Discord runs: {r}"));
            }
            ui.label("Quit Discord fully (tray icon > Quit Discord), then start it with cinder-launcher.");
        });
    }

    // -------------------------------------------------------------- about ---

    fn experiments(&mut self, ui: &mut egui::Ui) {
        use crate::sidebar::SidebarState;
        Self::section(ui, "INSIDE DISCORD");
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut on = self.settings.experimental_sidebar;
            if ui.checkbox(&mut on, RichText::new("Cinder in Discord's settings sidebar").strong()).changed() {
                self.settings.experimental_sidebar = on;
                self.save();
            }
            ui.label(
                RichText::new(
                    "Adds a \"Cinder\" section with Plugins and Themes to Discord's own settings. Clicking one opens its page \
                     there (with the switch below) or in this window. If Discord closes unexpectedly, this switches itself off.",
                )
                .small()
                .color(style::text_muted()),
            );
            let state = crate::sidebar::startup_state();
            let (text, color) = match &state {
                SidebarState::Off => (None, style::text_muted()),
                SidebarState::Applied => (Some("Added at start-up.".to_string()), style::OK),
                SidebarState::Failed(e) => (Some(format!("Not added: {e}")), style::DANGER),
                SidebarState::AutoDisabled => (
                    Some("Switched off automatically: Discord didn't close normally last time it was on.".to_string()),
                    style::WARN,
                ),
            };
            if let Some(t) = text {
                ui.label(RichText::new(t).small().color(color));
            }
            let active = state == SidebarState::Applied;
            if self.settings.experimental_sidebar != active {
                ui.label(RichText::new("Restart Discord for this to take effect.").small().color(style::WARN));
            }
        });
        ui.add_space(8.0);
        self.overlay_experiment(ui);
    }

    fn overlay_experiment(&mut self, ui: &mut egui::Ui) {
        use crate::overlay::OverlayState;
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut on = self.settings.experimental_overlay;
            if ui.checkbox(&mut on, RichText::new("Cinder's pages inside Discord's settings").strong()).changed() {
                self.settings.experimental_overlay = on;
                self.save();
            }
            ui.label(
                RichText::new(
                    "Clicking Plugins or Themes in Discord's settings shows the page right there instead of opening this window. \
                     Takes effect when Discord next starts. If Discord closes unexpectedly, this switches itself off.",
                )
                .small()
                .color(style::text_muted()),
            );
            let state = crate::overlay::startup_state();
            let (text, color) = match &state {
                OverlayState::Off => (None, style::text_muted()),
                OverlayState::Applied => {
                    let (n, w, h) = crate::overlay::frames_drawn();
                    let t = if n == 0 { "On; nothing drawn yet.".to_string() } else { format!("On; drawn into {n} frames ({w}x{h}).") };
                    (Some(t), style::OK)
                }
                OverlayState::Failed(e) => (Some(format!("Not on: {e}")), style::DANGER),
                OverlayState::AutoDisabled => (
                    Some("Switched off automatically: Discord didn't close normally last time it was on.".to_string()),
                    style::WARN,
                ),
            };
            if let Some(t) = text {
                ui.label(RichText::new(t).small().color(color));
            }
            let active = state == OverlayState::Applied;
            if self.settings.experimental_overlay != active {
                ui.label(RichText::new("Restart Discord for this to take effect.").small().color(style::WARN));
            }
        });
    }

    fn about_page(&mut self, ui: &mut egui::Ui) {
        Self::page_header(
            ui,
            "About Cinder",
            "An open-source client mod for Discord's native desktop app.",
        );

        let pid = std::process::id();

        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("about-grid")
                .num_columns(2)
                .spacing([24.0, 8.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Version").color(style::text_muted()));
                    ui.label(env!("CARGO_PKG_VERSION"));
                    ui.end_row();

                    ui.label(RichText::new("Discord process").color(style::text_muted()));
                    ui.label(format!("pid {pid}"));
                    ui.end_row();
                });
        });
        ui.add_space(14.0);
        self.experiments(ui);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button("Open log folder").clicked() {
                self.open_folder(crate::paths::logs_dir());
            }
            if ui.button("Open Cinder folder").clicked() {
                self.open_folder(crate::paths::root());
            }
            if ui.button("Show the welcome tour").clicked() {
                if let Err(e) = crate::buttons::show_tour() {
                    self.message = Some((format!("Couldn't show the tour: {e}"), style::DANGER));
                }
            }
        });
    }
}

/// A theme preview: the tint as a rounded tile with the accent as a dot.
fn swatch(ui: &mut egui::Ui, colors: &[String]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
    let tint = colors
        .first()
        .and_then(|c| hex_color(c))
        .unwrap_or(style::card_bg());
    let accent = colors
        .get(1)
        .and_then(|c| hex_color(c))
        .unwrap_or(style::text_muted());
    let painter = ui.painter();
    painter.rect_filled(rect, 8.0, tint);
    painter.rect_stroke(
        rect,
        8.0,
        egui::Stroke::new(1.0_f32, egui::Color32::from_white_alpha(24)),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(rect.right_bottom() - egui::vec2(13.0, 13.0), 7.0, accent);
    painter.rect_filled(
        egui::Rect::from_min_size(
            rect.left_top() + egui::vec2(8.0, 10.0),
            egui::vec2(18.0, 4.0),
        ),
        2.0,
        egui::Color32::from_white_alpha(70),
    );
    painter.rect_filled(
        egui::Rect::from_min_size(
            rect.left_top() + egui::vec2(8.0, 18.0),
            egui::vec2(12.0, 4.0),
        ),
        2.0,
        egui::Color32::from_white_alpha(40),
    );
}

/// Where a logged message was sent.
fn place(e: &crate::message_log::Entry) -> String {
    match (&e.channel, &e.guild, e.guild_id) {
        (Some(c), Some(g), _) => format!("#{c} · {g}"),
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

/// `then` (ms since the Unix epoch) relative to `now`.
fn ago(now: i64, then: i64) -> String {
    let s = (now - then).max(0) / 1000;
    match s {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86_400),
    }
}

/// `a` moved towards `b` by `t` (0..1).
fn blend(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    egui::Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

fn hex_color(s: &str) -> Option<egui::Color32> {
    let v = crate::themes::mana::parse_color(s)?;
    let [r, g, b, _a] = v.to_be_bytes();
    Some(egui::Color32::from_rgb(r, g, b))
}
