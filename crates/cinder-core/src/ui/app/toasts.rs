//! notifications in cinder's own window, top right. over discord buttons draws them instead

use super::super::style;
use super::super::widgets::{self as w, Icon};
use crate::notifications::{self, Kind, Notice};
use eframe::egui::{self, vec2, Color32, Rect, Sense, Stroke};
use std::time::{Duration, Instant};

const WIDTH: f32 = 340.0;

pub(crate) fn colour(k: Kind) -> Color32 {
    match k {
        Kind::Info => style::brand(),
        Kind::Success => style::OK,
        Kind::Warning => style::WARN,
        Kind::Error => style::DANGER,
    }
}

fn icon(k: Kind) -> Icon {
    match k {
        Kind::Info => Icon::Info,
        Kind::Success => Icon::Check,
        Kind::Warning | Kind::Error => Icon::Warning,
    }
}

/// the old message colours, for the places that still set one
pub(crate) fn kind_of(c: Color32) -> Kind {
    if c == style::OK {
        Kind::Success
    } else if c == style::DANGER {
        Kind::Error
    } else if c == style::WARN {
        Kind::Warning
    } else {
        Kind::Info
    }
}

pub(crate) fn show(ctx: &egui::Context) {
    let up = notifications::showing();
    if up.is_empty() {
        return;
    }
    // fades need frames
    ctx.request_repaint_after(Duration::from_millis(16));
    let now = Instant::now();
    egui::Area::new(egui::Id::new("cinder-toasts"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::RIGHT_TOP, vec2(-16.0, 16.0))
        .interactable(true)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            for n in &up {
                if card(ui, n, now) {
                    notifications::dismiss(n.id);
                }
            }
        });
}

/// true when clicked away
fn card(ui: &mut egui::Ui, n: &Notice, now: Instant) -> bool {
    let c = colour(n.kind);
    let r = ui
        .scope(|ui| {
            ui.multiply_opacity(n.opacity(now));
            egui::Frame::new()
                .fill(w::raised())
                .stroke(Stroke::new(1.0_f32, w::border_strong()))
                .corner_radius(10)
                .inner_margin(egui::Margin {
                    left: 14,
                    right: 14,
                    top: 11,
                    bottom: 11,
                })
                .show(ui, |ui| {
                    ui.set_width(WIDTH - 28.0);
                    ui.horizontal_top(|ui| {
                        let (ir, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
                        w::draw_icon(
                            ui.painter(),
                            Rect::from_center_size(ir.center(), vec2(16.0, 16.0)),
                            icon(n.kind),
                            c,
                        );
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            w::text_line(ui, &n.title, w::semibold(14.5), w::heading_color());
                            if !n.text.is_empty() {
                                w::paragraph(ui, &n.text, w::regular(13.5), style::text());
                            }
                            if let Some(s) = &n.source {
                                w::text_line(ui, s, w::regular(12.0), style::text_muted());
                            }
                        });
                    });
                })
                .response
        })
        .inner;
    // accent down the left
    let bar = Rect::from_min_max(
        r.rect.left_top() + vec2(0.0, 8.0),
        r.rect.left_bottom() + vec2(3.0, -8.0),
    );
    ui.painter()
        .rect_filled(bar, 2, c.gamma_multiply(n.opacity(now)));
    ui.interact(
        r.rect,
        egui::Id::new(("cinder-toast", n.id)),
        Sense::click(),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_colours_map_to_kinds() {
        assert_eq!(kind_of(style::OK), Kind::Success);
        assert_eq!(kind_of(style::DANGER), Kind::Error);
        assert_eq!(kind_of(style::WARN), Kind::Warning);
    }
}
