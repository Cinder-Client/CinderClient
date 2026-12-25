//! picking cinder's desktop icon, at the bottom of the theme builder

use super::super::style;
use super::super::widgets::{self as w, Icon, Kind};
use super::SettingsApp;
use crate::desktop_icon::{self as di, CHOICES, CUSTOM, ORIGINAL};
use crate::notifications::{cinder, Kind as N};
use eframe::egui::{self, pos2, vec2, Color32, Rect, Sense, Stroke, StrokeKind};
use std::time::Duration;

const TILE: f32 = 84.0;
const PICTURE: f32 = 60.0;

#[derive(Default)]
pub(crate) struct Picker {
    /// choice id -> its picture, loaded on first show
    pictures: Vec<(&'static str, egui::TextureHandle)>,
    custom: Option<egui::TextureHandle>,
    loaded: bool,
    uploading: bool,
}

impl Picker {
    fn load(&mut self, ctx: &egui::Context) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        for c in &CHOICES {
            if let Some(t) = texture(ctx, c.id) {
                self.pictures.push((c.id, t));
            }
        }
        self.custom = texture(ctx, CUSTOM);
    }
}

fn texture(ctx: &egui::Context, id: &str) -> Option<egui::TextureHandle> {
    let img = di::preview(id)?;
    let size = [img.width() as usize, img.height() as usize];
    let c = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture(
        format!("desktop-icon-{id}"),
        c,
        egui::TextureOptions::LINEAR,
    ))
}

impl SettingsApp {
    pub(super) fn desktop_icon_card(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.icon_picker.load(&ctx);
        if let Some(r) = di::take_upload() {
            self.icon_picker.uploading = false;
            match r {
                Ok(()) => {
                    self.icon_picker.custom = texture(&ctx, CUSTOM);
                    self.settings.desktop_icon = Some(CUSTOM.into());
                    self.save();
                    changed();
                }
                Err(e) => cinder("Couldn't use that picture", &e, N::Error),
            }
        }
        if self.icon_picker.uploading {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        let current = self
            .settings
            .desktop_icon
            .clone()
            .unwrap_or_else(|| ORIGINAL.into());
        let mut pick: Option<&'static str> = None;
        let mut upload = false;
        w::titled_card(ui, "Desktop icon", |ui| {
            w::paragraph(
                ui,
                "The icon on Cinder's desktop and Start menu shortcuts. It stays whichever theme is on.",
                w::regular(13.5),
                style::text_muted(),
            );
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                for c in &CHOICES {
                    let pic = self
                        .icon_picker
                        .pictures
                        .iter()
                        .find(|(id, _)| *id == c.id)
                        .map(|(_, t)| t);
                    if tile(ui, pic, c.name, current == c.id).clicked() {
                        pick = Some(c.id);
                    }
                }
                if let Some(t) = &self.icon_picker.custom {
                    if tile(ui, Some(t), "Yours", current == CUSTOM).clicked() {
                        pick = Some(CUSTOM);
                    }
                }
            });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let label = if self.icon_picker.uploading {
                    "Picking\u{2026}"
                } else if self.icon_picker.custom.is_some() {
                    "Upload another picture"
                } else {
                    "Upload a picture"
                };
                upload = w::button(ui, Kind::Secondary, Some(Icon::Folder), label)
                    .on_hover_text("PNG, JPEG, BMP or ICO. A square one with a see-through background looks best.")
                    .clicked();
            });
        });

        if upload && !self.icon_picker.uploading {
            self.icon_picker.uploading = true;
            di::start_upload();
        }
        if let Some(id) = pick.filter(|id| *id != current) {
            match di::apply(id) {
                Ok(()) => {
                    self.settings.desktop_icon = Some(id.into());
                    self.save();
                    changed();
                }
                Err(e) => cinder("Couldn't change the icon", &e, N::Error),
            }
        }
    }
}

fn changed() {
    cinder(
        "Desktop icon changed",
        "Explorer can take a moment to show it on the shortcuts.",
        N::Success,
    );
}

fn tile(
    ui: &mut egui::Ui,
    pic: Option<&egui::TextureHandle>,
    name: &str,
    on: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(TILE, TILE + 22.0), Sense::click());
    let p = ui.painter();
    let hover = resp.hovered();
    let fill = if on || hover {
        w::card_hover_fill()
    } else {
        w::card_fill()
    };
    let edge = if on {
        Stroke::new(2.0_f32, style::brand())
    } else {
        Stroke::new(1.0_f32, w::border())
    };
    p.rect(rect, 12, fill, edge, StrokeKind::Inside);
    let pic_rect = Rect::from_center_size(
        pos2(rect.center().x, rect.top() + 10.0 + PICTURE / 2.0),
        vec2(PICTURE, PICTURE),
    );
    match pic {
        Some(t) => {
            p.image(
                t.id(),
                pic_rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => w::draw_icon(p, pic_rect.shrink(18.0), Icon::Sparkle, style::text_muted()),
    }
    let colour = if on {
        w::heading_color()
    } else {
        style::text()
    };
    let g = p.layout_no_wrap(name.into(), w::semibold(12.5), colour);
    let at = pos2(rect.center().x - g.size().x / 2.0, rect.bottom() - 26.0);
    p.galley(at, g, colour);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}
