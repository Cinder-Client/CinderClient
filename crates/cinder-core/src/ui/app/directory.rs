//! browsing the cinder directory: what's listed, install and update buttons

use super::super::style;
use super::super::widgets::{self as w, Icon, Kind};
use super::SettingsApp;
use crate::directory::{self, Item, Kind as ListKind};
use eframe::egui::{self, Color32};
use std::time::Duration;

/// longest note that fits beside the button
const SHORT: usize = 24;

/// what a listing's row shows on the right
enum Action {
    Install,
    Update(String),
    Note(Color32, String),
}

impl SettingsApp {
    pub(super) fn directory_page(&mut self, ui: &mut egui::Ui, kind: ListKind) {
        directory::refresh(false);
        let v = directory::view();

        let (mut back, mut refresh) = (false, false);
        let title = match kind {
            ListKind::Plugin => "Browse plugins",
            ListKind::Theme => "Browse themes",
        };
        w::page_header(
            ui,
            title,
            "From the Cinder directory on cinderclient.xyz. The Cinder team reviews every listing before it shows up here.",
            |ui| {
                // right to left
                refresh = w::button(ui, Kind::Secondary, Some(Icon::Refresh), "Refresh").clicked();
                back = w::button(ui, Kind::Secondary, Some(Icon::ChevronLeft), "Back").clicked();
            },
        );
        if back {
            self.browse = None;
            self.rescan();
            return;
        }
        if refresh {
            directory::refresh(true);
        }

        if let Some(e) = &v.error {
            let text = if v.registry.is_some() {
                format!("Couldn't reach the directory ({e}). This is the list from last time.")
            } else {
                format!("Couldn't load the directory: {e}")
            };
            w::banner(ui, Icon::Warning, style::WARN, &text);
            ui.add_space(16.0);
        }
        let Some(reg) = v.registry.clone() else {
            w::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                let text = if v.fetching {
                    "Loading the directory\u{2026}"
                } else {
                    "The directory isn't loaded. Press Refresh to try again."
                };
                w::text_line(ui, text, w::semibold(15.0), w::heading_color());
            });
            ui.ctx().request_repaint_after(Duration::from_millis(300));
            return;
        };

        w::search(
            ui,
            &mut self.dir_query,
            &format!("Search {}", kind.plural()),
            ui.available_width(),
        );
        ui.add_space(16.0);

        let query = self.dir_query.trim().to_lowercase();
        let items: Vec<&Item> = reg
            .items(kind)
            .iter()
            .filter(|i| {
                query.is_empty()
                    || i.name.to_lowercase().contains(&query)
                    || i.id.contains(&query)
                    || i.summary
                        .as_deref()
                        .is_some_and(|s| s.to_lowercase().contains(&query))
                    || i.author
                        .as_deref()
                        .is_some_and(|a| a.to_lowercase().contains(&query))
            })
            .collect();
        if items.is_empty() {
            w::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                let text = if query.is_empty() {
                    format!("No {} listed yet", kind.plural())
                } else {
                    format!("No {} match", kind.plural())
                };
                w::text_line(ui, &text, w::bold(17.0), w::heading_color());
            });
        }

        let mut clicked: Option<String> = None;
        for item in items {
            let key = (kind, item.id.clone());
            let action = self.action_for(&v, &reg, kind, item);
            // short notes sit by the button, long ones wrap under the summary
            let mut side: Vec<(Color32, String)> = Vec::new();
            let mut below: Vec<(Color32, String)> = Vec::new();
            let mut note = |c: Color32, t: String| {
                if t.chars().count() <= SHORT {
                    side.push((c, t));
                } else {
                    below.push((c, t));
                }
            };
            if let Action::Note(c, t) = &action {
                note(*c, t.clone());
            }
            match v.outcome.get(&key) {
                Some(Ok(m)) => note(style::OK, m.clone()),
                Some(Err(e)) => below.push((style::DANGER, directory::capital(e))),
                None => {}
            }
            w::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let right = 200.0;
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - right).max(160.0));
                        ui.horizontal_wrapped(|ui| {
                            w::text_line(ui, &item.name, w::bold(17.0), w::heading_color());
                            if let Some(ver) = &item.version {
                                w::text_line(ui, ver, w::regular(13.5), style::text_muted());
                            }
                            if item.official {
                                w::pill(ui, "Official");
                            }
                        });
                        if let Some(a) = &item.author {
                            w::text_line(
                                ui,
                                &format!("by {a}"),
                                w::regular(13.5),
                                style::text_muted(),
                            );
                        }
                        if let Some(s) = &item.summary {
                            ui.add_space(4.0);
                            w::paragraph(ui, s, w::regular(14.0), style::text());
                        }
                        if !item.dependencies.is_empty() {
                            ui.add_space(2.0);
                            w::paragraph(
                                ui,
                                &format!("Also installs: {}", item.dependencies.join(", ")),
                                w::regular(13.0),
                                style::text_muted(),
                            );
                        }
                        for (c, t) in &below {
                            ui.add_space(6.0);
                            w::paragraph(ui, t, w::semibold(13.5), *c);
                        }
                    });
                    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                        match &action {
                            Action::Install => {
                                if w::button(ui, Kind::Primary, Some(Icon::Plus), "Install")
                                    .clicked()
                                {
                                    clicked = Some(item.id.clone());
                                }
                            }
                            Action::Update(to) => {
                                if w::button(
                                    ui,
                                    Kind::Primary,
                                    Some(Icon::Refresh),
                                    &format!("Update to {to}"),
                                )
                                .clicked()
                                {
                                    clicked = Some(item.id.clone());
                                }
                            }
                            Action::Note(..) => {}
                        }
                        for (c, t) in &side {
                            ui.add_space(4.0);
                            w::status(ui, *c, t);
                        }
                    });
                });
            });
            ui.add_space(12.0);
        }
        if let Some(id) = clicked {
            directory::install(kind, &id);
        }
        if v.fetching || !v.busy.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
    }

    fn action_for(
        &self,
        v: &directory::View,
        reg: &directory::Registry,
        kind: ListKind,
        item: &Item,
    ) -> Action {
        if v.busy.contains(&(kind, item.id.clone())) {
            return Action::Note(style::WARN, "Installing\u{2026}".into());
        }
        let local = match kind {
            ListKind::Plugin => self.plugins.iter().any(|p| p.id == item.id),
            ListKind::Theme => self.themes.iter().any(|t| t.id == item.id),
        };
        let blocked = directory::blocker(reg, kind, item);
        if let Some(rec) = v.installed.of(kind).get(&item.id).filter(|_| local) {
            if rec.removed {
                return Action::Note(style::DANGER, "Taken down, switched off".into());
            }
            if directory::update_for(item, rec) {
                return match blocked {
                    Some(why) => Action::Note(style::text_muted(), why),
                    None => Action::Update(
                        item.version
                            .clone()
                            .unwrap_or_else(|| "the new version".into()),
                    ),
                };
            }
            return Action::Note(style::OK, "Installed".into());
        }
        if local && !(kind == ListKind::Plugin && item.official) {
            return Action::Note(
                style::text_muted(),
                format!("You have a local {} with this name", kind.word()),
            );
        }
        // a bundled official plugin: the directory's copy only when it's newer
        let bundled = self
            .plugins
            .iter()
            .find(|p| p.id == item.id)
            .filter(|_| local);
        if let (Some(p), None) = (bundled, &blocked) {
            let newer = match (&item.version, &p.version) {
                (Some(new), Some(old)) => crate::directory::newer(new, old),
                _ => false,
            };
            return match (newer, &item.version) {
                (true, Some(to)) => Action::Update(to.clone()),
                _ => Action::Note(style::OK, "Comes with Cinder".into()),
            };
        }
        if let Some(why) = blocked {
            let why = if local && why == "No download yet" {
                "Comes with Cinder".to_string()
            } else {
                why
            };
            return Action::Note(style::text_muted(), why);
        }
        Action::Install
    }
}
