//! building blocks for the pages: cards, switches, buttons, chips, search, banners, icons
//! colours come from style so they follow the theme

use super::style;
use eframe::egui::{
    self, epaint, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};

// colours

/// premultiplied like egui keeps them
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_premultiplied(
        m(a.r(), b.r()),
        m(a.g(), b.g()),
        m(a.b(), b.b()),
        m(a.a(), b.a()),
    )
}

pub fn light() -> bool {
    let c = style::content();
    c.r() as u32 + c.g() as u32 + c.b() as u32 > 3 * 128
}

pub fn card_fill() -> Color32 {
    let base = if light() {
        mix(style::content(), Color32::BLACK, 0.03)
    } else {
        mix(style::content(), Color32::WHITE, 0.035)
    };
    mix(base, style::brand(), 0.035)
}

pub fn card_hover_fill() -> Color32 {
    let base = if light() {
        mix(style::content(), Color32::BLACK, 0.05)
    } else {
        mix(style::content(), Color32::WHITE, 0.055)
    };
    mix(base, style::brand(), 0.06)
}

pub fn border() -> Color32 {
    mix(
        mix(style::content(), style::text(), 0.11),
        style::brand(),
        0.08,
    )
}

pub fn border_strong() -> Color32 {
    mix(style::content(), style::text(), 0.2)
}

pub fn raised() -> Color32 {
    if light() {
        mix(style::content(), Color32::BLACK, 0.05)
    } else {
        mix(style::content(), Color32::WHITE, 0.06)
    }
}

pub fn brand_text() -> Color32 {
    if light() {
        mix(style::brand(), Color32::BLACK, 0.15)
    } else {
        mix(style::brand(), Color32::WHITE, 0.35)
    }
}

pub fn heading_color() -> Color32 {
    if light() {
        mix(style::text(), Color32::BLACK, 0.4)
    } else {
        Color32::WHITE
    }
}

// fonts

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(style::SEMIBOLD.into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(style::BOLD.into()))
}

pub fn galley(
    ui: &Ui,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    ui.painter().layout(text.into(), font, color, width)
}

pub fn paragraph(ui: &mut Ui, text: &str, font: FontId, color: Color32) {
    let g = galley(ui, text, font, color, ui.available_width());
    let (rect, _) = ui.allocate_exact_size(g.size(), Sense::hover());
    ui.painter().galley(rect.min, g, color);
}

pub fn text_line(ui: &mut Ui, text: &str, font: FontId, color: Color32) -> Response {
    let g = galley(ui, text, font, color, f32::INFINITY);
    let (rect, r) = ui.allocate_exact_size(g.size(), Sense::hover());
    ui.painter().galley(rect.min, g, color);
    r
}

// frames

pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(card_fill())
        .stroke(Stroke::new(1.0_f32, border()))
        .corner_radius(14)
        .inner_margin(egui::Margin::same(22))
}

pub fn titled_card<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    card()
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            text_line(ui, title, bold(17.0), heading_color());
            ui.add_space(10.0);
            add(ui)
        })
        .inner
}

pub fn divider(ui: &mut Ui) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, border());
}

pub fn page_glow(painter: &egui::Painter, rect: Rect) {
    let c = rect.center_top() + vec2(0.0, -40.0);
    let (rx, ry) = (rect.width() * 0.55, 260.0);
    let inner = style::brand().gamma_multiply(if light() { 0.10 } else { 0.22 });
    let mut mesh = epaint::Mesh::default();
    mesh.colored_vertex(c, inner);
    let n = 64;
    for i in 0..=n {
        let a = std::f32::consts::PI * (i as f32 / n as f32);
        mesh.colored_vertex(c + vec2(rx * a.cos(), ry * a.sin()), Color32::TRANSPARENT);
    }
    for i in 0..n {
        mesh.add_triangle(0, i + 1, i + 2);
    }
    painter.add(Shape::mesh(mesh));
}

// controls

pub fn toggle_enabled(ui: &mut Ui, on: &mut bool, enabled: bool) -> Response {
    let size = vec2(42.0, 24.0);
    let (rect, mut r) = ui.allocate_exact_size(size, Sense::click());
    if enabled && r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(r.id, *on, 0.16);
    let off_fill = if light() {
        mix(style::content(), Color32::BLACK, 0.18)
    } else {
        mix(style::content(), Color32::WHITE, 0.16)
    };
    let mut fill = mix(off_fill, style::brand(), t);
    if !enabled {
        fill = fill.gamma_multiply(0.5);
    } else if r.hovered() {
        fill = mix(fill, Color32::WHITE, 0.08);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(12), fill);
    let x = egui::lerp(rect.left() + 12.0..=rect.right() - 12.0, t);
    p.circle_filled(pos2(x, rect.center().y), 9.0, Color32::WHITE);
    r
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Danger,
}

pub fn button(ui: &mut Ui, kind: Kind, icon: Option<Icon>, label: &str) -> Response {
    button_sized(ui, kind, icon, label, 40.0)
}

pub fn button_sized(
    ui: &mut Ui,
    kind: Kind,
    icon: Option<Icon>,
    label: &str,
    height: f32,
) -> Response {
    let font = semibold(14.5);
    let g = galley(ui, label, font, Color32::WHITE, f32::INFINITY);
    let icon_w = if icon.is_some() { 24.0 } else { 0.0 };
    // icon only: square
    let bare = label.is_empty() && icon.is_some();
    let w = if bare {
        height
    } else {
        g.size().x + icon_w + 36.0
    };
    let (rect, r) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.12);
    let (fill, stroke, fg) = match kind {
        Kind::Primary => (
            if r.is_pointer_button_down_on() {
                mix(style::brand(), Color32::BLACK, 0.12)
            } else {
                mix(style::brand(), Color32::WHITE, 0.12 * hover)
            },
            Stroke::NONE,
            Color32::WHITE,
        ),
        Kind::Secondary => (
            mix(raised(), style::text(), 0.06 * hover),
            Stroke::new(1.0_f32, mix(border(), border_strong(), hover)),
            heading_color(),
        ),
        Kind::Danger => (
            mix(
                style::DANGER.gamma_multiply(0.08),
                style::DANGER.gamma_multiply(0.2),
                hover,
            ),
            Stroke::new(1.0_f32, style::DANGER.gamma_multiply(0.55)),
            mix(style::DANGER, Color32::WHITE, 0.35),
        ),
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), fill);
    if stroke.width > 0.0 {
        p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);
    }
    let mut x = if bare {
        rect.center().x - 8.0
    } else {
        rect.left() + 18.0
    };
    if let Some(i) = icon {
        let ir = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
        draw_icon(p, ir, i, fg);
        x += icon_w;
    }
    let g = galley(ui, label, semibold(14.5), fg, f32::INFINITY);
    p.galley(pos2(x, rect.center().y - g.size().y / 2.0), g, fg);
    r.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn link(ui: &mut Ui, label: &str) -> Response {
    let g = galley(ui, label, semibold(14.5), brand_text(), f32::INFINITY);
    let size = vec2(g.size().x + 18.0, g.size().y.max(18.0));
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.12);
    let color = mix(brand_text(), heading_color(), hover * 0.6);
    let p = ui.painter();
    let g = galley(ui, label, semibold(14.5), color, f32::INFINITY);
    p.galley(
        pos2(rect.left(), rect.center().y - g.size().y / 2.0),
        g,
        color,
    );
    let ir = Rect::from_center_size(
        pos2(rect.right() - 6.0 + 2.0 * hover, rect.center().y),
        vec2(10.0, 10.0),
    );
    draw_icon(p, ir, Icon::ChevronRight, color);
    r.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn back_link(ui: &mut Ui, label: &str) -> Response {
    let g = galley(ui, label, semibold(14.5), style::text(), f32::INFINITY);
    let size = vec2(g.size().x + 20.0, g.size().y.max(18.0));
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.12);
    let color = mix(style::text(), heading_color(), hover);
    let p = ui.painter();
    let ir = Rect::from_center_size(
        pos2(rect.left() + 5.0 - 2.0 * hover, rect.center().y),
        vec2(10.0, 10.0),
    );
    draw_icon(p, ir, Icon::ChevronLeft, color);
    p.galley(
        pos2(rect.left() + 20.0, rect.center().y - g.size().y / 2.0),
        g,
        color,
    );
    r.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn chip(ui: &mut Ui, label: &str, count: usize, selected: bool) -> Response {
    let lg = galley(ui, label, semibold(14.0), Color32::WHITE, f32::INFINITY);
    let cg = galley(
        ui,
        count.to_string(),
        semibold(14.0),
        Color32::WHITE,
        f32::INFINITY,
    );
    let w = lg.size().x + cg.size().x + 8.0 + 32.0;
    let (rect, r) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.12);
    let sel = ui
        .ctx()
        .animate_bool_with_time(r.id.with("sel"), selected, 0.15);
    let fill = mix(
        mix(card_fill(), raised(), hover),
        style::brand().gamma_multiply(0.22),
        sel,
    );
    let stroke = mix(border(), style::brand().gamma_multiply(0.8), sel);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(22), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(22),
        Stroke::new(1.0_f32, stroke),
        StrokeKind::Inside,
    );
    let label_c = mix(style::text(), heading_color(), sel.max(hover * 0.5));
    let count_c = mix(style::text_muted(), brand_text(), sel);
    let y = rect.center().y;
    let lg = galley(ui, label, semibold(14.0), label_c, f32::INFINITY);
    let lw = lg.size().x;
    p.galley(pos2(rect.left() + 16.0, y - lg.size().y / 2.0), lg, label_c);
    let cg = galley(
        ui,
        count.to_string(),
        semibold(14.0),
        count_c,
        f32::INFINITY,
    );
    p.galley(
        pos2(rect.left() + 16.0 + lw + 8.0, y - cg.size().y / 2.0),
        cg,
        count_c,
    );
    r.on_hover_cursor(CursorIcon::PointingHand)
}

/// "/" anywhere on the page focuses it
pub fn search(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    let h = 48.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let id = ui.id().with(("search", hint));
    let focused = ui.memory(|m| m.has_focus(id));
    let nothing_focused = ui.memory(|m| m.focused().is_none());
    if nothing_focused && ui.input(|i| i.key_pressed(egui::Key::Slash)) {
        ui.memory_mut(|m| m.request_focus(id));
    }
    let f = ui.ctx().animate_bool_with_time(id.with("f"), focused, 0.12);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(12), card_fill());
    p.rect_stroke(
        rect,
        CornerRadius::same(12),
        Stroke::new(1.0_f32, mix(border(), style::brand(), f)),
        StrokeKind::Inside,
    );
    let ir = Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), vec2(16.0, 16.0));
    draw_icon(p, ir, Icon::Search, style::text_muted());
    let key = Rect::from_center_size(pos2(rect.right() - 26.0, rect.center().y), vec2(22.0, 22.0));
    if !focused {
        p.rect_stroke(
            key,
            CornerRadius::same(5),
            Stroke::new(1.0_f32, border_strong()),
            StrokeKind::Inside,
        );
        p.text(
            key.center(),
            Align2::CENTER_CENTER,
            "/",
            semibold(12.0),
            style::text_muted(),
        );
    }
    let edit_rect = Rect::from_min_max(
        pos2(rect.left() + 46.0, rect.top()),
        pos2(rect.right() - 46.0, rect.bottom()),
    );
    let edit = egui::TextEdit::singleline(text)
        .id(id)
        .hint_text(egui::RichText::new(hint).color(style::text_muted()))
        .frame(false)
        .font(regular(15.0))
        .vertical_align(egui::Align::Center)
        .desired_width(edit_rect.width());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(edit_rect).layout(
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
    ));
    let r = child.add(edit);
    if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        r.surrender_focus();
    }
    r
}

pub fn banner(ui: &mut Ui, icon: Icon, color: Color32, text: &str) {
    callout(ui, icon, color, |ui| {
        paragraph(ui, text, regular(14.0), style::text())
    });
}

pub fn callout<R>(ui: &mut Ui, icon: Icon, color: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(color.gamma_multiply(if light() { 0.08 } else { 0.10 }))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.35)))
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                let (ir, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(ir.center(), vec2(16.0, 16.0)),
                    icon,
                    mix(color, style::text(), 0.25),
                );
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    add(ui)
                })
                .inner
            })
            .inner
        })
        .inner
}

pub fn clipped(
    p: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    rows: usize,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
    job.wrap.max_rows = rows;
    job.wrap.overflow_character = Some('\u{2026}');
    p.layout_job(job)
}

pub fn card_shadow(p: &egui::Painter, rect: Rect, t: f32) {
    let a = if light() { 0.10 } else { 0.35 };
    let shadow = epaint::Shadow {
        offset: [0, (4.0 + 6.0 * t) as i8],
        blur: (12.0 + 12.0 * t) as u8,
        spread: 0,
        color: Color32::BLACK.gamma_multiply(a * (0.4 + 0.6 * t)),
    };
    p.add(shadow.as_shape(rect, CornerRadius::same(14)));
}

/// buttons go on the right (below when narrow), laid out right to left
pub fn page_header(ui: &mut Ui, title: &str, subtitle: &str, buttons: impl FnOnce(&mut Ui)) {
    let text = |ui: &mut Ui| {
        text_line(ui, title, bold(30.0), heading_color());
        ui.add_space(4.0);
        paragraph(ui, subtitle, regular(15.5), style::text());
    };
    if ui.available_width() >= 760.0 {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            buttons(ui);
            ui.add_space(30.0);
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                text(ui);
            });
        });
    } else {
        text(ui);
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            buttons(ui);
        });
    }
    ui.add_space(22.0);
}

pub fn pill(ui: &mut Ui, text: &str) -> Response {
    let g = galley(ui, text, semibold(12.5), style::text(), f32::INFINITY);
    let (rect, r) = ui.allocate_exact_size(g.size() + vec2(14.0, 6.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), raised());
    p.galley(rect.min + vec2(7.0, 3.0), g, style::text());
    r
}

pub fn status(ui: &mut Ui, color: Color32, text: &str) {
    let g = galley(ui, text, semibold(14.0), color, f32::INFINITY);
    let (rect, _) = ui.allocate_exact_size(
        vec2(g.size().x + 18.0, g.size().y.max(14.0)),
        Sense::hover(),
    );
    let p = ui.painter();
    let c = pos2(rect.left() + 5.0, rect.center().y);
    p.circle_filled(c, 6.0, color.gamma_multiply(0.25));
    p.circle_filled(c, 3.5, color);
    p.galley(
        pos2(rect.left() + 18.0, rect.center().y - g.size().y / 2.0),
        g,
        color,
    );
}

pub fn icon_tile(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    paint_icon_tile(ui.painter(), rect, icon);
    r
}

pub fn paint_icon_tile(p: &egui::Painter, rect: Rect, icon: Icon) {
    let radius = CornerRadius::same((rect.width() * 0.25) as u8);
    let brand = style::brand();
    let fill = if light() {
        mix(card_fill(), brand, 0.14)
    } else {
        mix(card_fill(), brand, 0.26)
    };
    p.rect_filled(rect, radius, fill);
    p.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, brand.gamma_multiply(0.45)),
        StrokeKind::Inside,
    );
    let ir = Rect::from_center_size(rect.center(), rect.size() * 0.46);
    draw_icon(p, ir, icon, brand_text());
}

pub fn dashed_card(ui: &mut Ui, size: Vec2, title: &str, text: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.15);
    let p = ui.painter();
    if hover > 0.0 {
        p.rect_filled(
            rect,
            CornerRadius::same(14),
            style::brand().gamma_multiply(0.06 * hover),
        );
    }
    let c = mix(style::brand().gamma_multiply(0.55), style::brand(), hover);
    let r_ = 14.0;
    let pts = rounded_rect_points(rect.shrink(0.5), r_);
    p.extend(Shape::dashed_line(&pts, Stroke::new(1.2_f32, c), 5.0, 4.0));
    let mid = rect.center();
    let circle = pos2(mid.x, mid.y - 34.0);
    p.circle_filled(
        circle,
        23.0,
        style::brand().gamma_multiply(0.16 + 0.1 * hover),
    );
    p.circle_stroke(
        circle,
        23.0,
        Stroke::new(1.0_f32, style::brand().gamma_multiply(0.6)),
    );
    draw_icon(
        p,
        Rect::from_center_size(circle, vec2(16.0, 16.0)),
        Icon::Plus,
        brand_text(),
    );
    let tg = galley(ui, title, bold(17.0), heading_color(), f32::INFINITY);
    p.galley(
        pos2(mid.x - tg.size().x / 2.0, mid.y + 0.0),
        tg,
        heading_color(),
    );
    let bg = galley(
        ui,
        text,
        regular(14.0),
        style::text(),
        (size.x - 48.0).max(80.0),
    );
    let bw = bg.size().x;
    p.galley(pos2(mid.x - bw / 2.0, mid.y + 30.0), bg, style::text());
    r.on_hover_cursor(CursorIcon::PointingHand)
}

fn rounded_rect_points(r: Rect, radius: f32) -> Vec<Pos2> {
    let mut pts = Vec::new();
    let corners = [
        (pos2(r.right() - radius, r.top() + radius), -90.0_f32),
        (pos2(r.right() - radius, r.bottom() - radius), 0.0),
        (pos2(r.left() + radius, r.bottom() - radius), 90.0),
        (pos2(r.left() + radius, r.top() + radius), 180.0),
    ];
    for (c, start) in corners {
        for i in 0..=8 {
            let a = (start + 90.0 * i as f32 / 8.0).to_radians();
            pts.push(c + vec2(radius * a.cos(), radius * a.sin()));
        }
    }
    pts.push(pts[0]);
    pts
}

pub fn toggle_row(ui: &mut Ui, title: &str, help: &str, on: &mut bool, enabled: bool) -> Response {
    let mut out = None;
    ui.horizontal(|ui| {
        let w = ui.available_width();
        ui.vertical(|ui| {
            ui.set_width((w - 60.0).max(100.0));
            text_line(ui, title, semibold(15.0), heading_color());
            ui.add_space(2.0);
            paragraph(ui, help, regular(13.5), style::text_muted());
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            out = Some(toggle_enabled(ui, on, enabled));
        });
    });
    out.expect("the switch is always added")
}

pub fn key_value(ui: &mut Ui, key: &str, value: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        text_line(ui, key, regular(14.5), style::text_muted());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), value);
    });
}

pub fn stat(ui: &mut Ui, width: f32, value: &str, caption: &str) {
    egui::Frame::new()
        .fill(if light() {
            mix(style::content(), Color32::BLACK, 0.05)
        } else {
            mix(style::content(), Color32::BLACK, 0.18)
        })
        .stroke(Stroke::new(1.0_f32, border()))
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(width - 34.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                text_line(ui, value, bold(22.0), heading_color());
                text_line(ui, caption, regular(13.5), style::text_muted());
            });
        });
}

// icons

/// drawn line icons, no icon font needed
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    FileName,
    Keyboard,
    Chat,
    Check,
    Bell,
    UserMinus,
    Lock,
    Puzzle,
    Palette,
    Info,
    Search,
    Refresh,
    Folder,
    Plus,
    ChevronLeft,
    ChevronRight,
    Sparkle,
    Warning,
    Play,
    Music,
    Clock,
}

pub fn plugin_icon(id: &str) -> Icon {
    match id {
        "anonymise-file-names" => Icon::FileName,
        "invisible-typing" => Icon::Keyboard,
        "message-logger" => Icon::Chat,
        "read-all-notifications" | "custom-notifications" => Icon::Bell,
        "relations-manager" => Icon::UserMinus,
        "custom-sounds" | "spotify-controls" | "voice-narrator" => Icon::Music,
        "call-timer" | "auto-status" | "voice-log" => Icon::Clock,
        "show-hidden-channels" | "away-when-locked" => Icon::Lock,
        "friend-activity" | "welcome-back" => Icon::Chat,
        "server-pulse" => Icon::Refresh,
        "game-night" => Icon::Play,
        "link-cleaner" => Icon::Sparkle,
        _ => Icon::Puzzle,
    }
}

pub fn draw_icon(p: &egui::Painter, r: Rect, icon: Icon, c: Color32) {
    let s = r.width() / 16.0;
    let at = |x: f32, y: f32| pos2(r.left() + x * s, r.top() + y * s);
    let w = (1.6 * s).max(1.2);
    let st = Stroke::new(w, c);
    let line = |pts: &[(f32, f32)]| {
        let pts: Vec<Pos2> = pts.iter().map(|&(x, y)| at(x, y)).collect();
        p.add(Shape::line(pts, st));
    };
    let rect = |x: f32, y: f32, ww: f32, hh: f32, rad: f32| {
        p.rect_stroke(
            Rect::from_min_size(at(x, y), vec2(ww * s, hh * s)),
            CornerRadius::same((rad * s) as u8),
            st,
            StrokeKind::Middle,
        );
    };
    match icon {
        Icon::FileName => {
            line(&[(2.0, 4.0), (14.0, 4.0)]);
            line(&[(2.0, 8.0), (9.0, 8.0)]);
            line(&[(2.0, 12.0), (7.0, 12.0)]);
            p.circle_stroke(at(12.0, 11.5), 2.4 * s, st);
        }
        Icon::Keyboard => {
            rect(1.0, 3.5, 14.0, 9.0, 2.0);
            for (x, y) in [(4.0, 6.5), (7.0, 6.5), (10.0, 6.5), (12.5, 6.5)] {
                p.circle_filled(at(x, y), 0.8 * s, c);
            }
            line(&[(5.0, 9.8), (11.0, 9.8)]);
        }
        Icon::Chat => {
            line(&[
                (3.0, 2.5),
                (13.0, 2.5),
                (14.5, 4.0),
                (14.5, 10.0),
                (13.0, 11.5),
                (7.0, 11.5),
                (3.5, 14.0),
                (4.0, 11.5),
                (3.0, 11.5),
                (1.5, 10.0),
                (1.5, 4.0),
                (3.0, 2.5),
            ]);
            line(&[(5.0, 6.0), (11.0, 6.0)]);
            line(&[(5.0, 8.5), (9.0, 8.5)]);
        }
        Icon::Check => line(&[(2.5, 8.5), (6.0, 12.0), (13.5, 4.0)]),
        Icon::Bell => {
            // bell with a check in it
            let arc = |cx: f32, cy: f32, r: f32, from: f32, to: f32| -> Vec<(f32, f32)> {
                (0..=12)
                    .map(|i| {
                        let a = (from + (to - from) * i as f32 / 12.0).to_radians();
                        (cx + r * a.cos(), cy + r * a.sin())
                    })
                    .collect()
            };
            let mut body = vec![(2.5, 12.0), (4.0, 10.5)];
            body.extend(arc(8.0, 6.5, 4.0, 180.0, 360.0));
            body.extend([(12.0, 10.5), (13.5, 12.0), (2.5, 12.0)]);
            line(&body);
            line(&arc(8.0, 12.0, 1.8, 0.0, 180.0));
            line(&[(6.0, 7.4), (7.4, 8.8), (10.1, 6.0)]);
        }
        Icon::UserMinus => {
            // head and shoulders, minus on the right
            p.circle_stroke(at(6.0, 5.0), 2.8 * s, st);
            let shoulders: Vec<(f32, f32)> = (0..=12)
                .map(|i| {
                    let a = std::f32::consts::PI * (1.0 + i as f32 / 12.0);
                    (6.0 + 4.8 * a.cos(), 14.0 + 4.5 * a.sin())
                })
                .collect();
            line(&shoulders);
            line(&[(11.0, 8.0), (15.0, 8.0)]);
        }
        Icon::Lock => {
            rect(2.5, 7.0, 11.0, 7.5, 2.0);
            line(&[(5.0, 7.0), (5.0, 4.8)]);
            line(&[(11.0, 7.0), (11.0, 4.8)]);
            let arc: Vec<(f32, f32)> = (0..=10)
                .map(|i| {
                    let a = std::f32::consts::PI * (1.0 + i as f32 / 10.0);
                    (8.0 + 3.0 * a.cos(), 4.8 + 3.0 * a.sin())
                })
                .collect();
            line(&arc);
            p.circle_filled(at(8.0, 10.7), 1.1 * s, c);
        }
        Icon::Puzzle => {
            // jigsaw piece, knobs on top and right
            let arc = |cx: f32, cy: f32, from: f32, to: f32| -> Vec<(f32, f32)> {
                (0..=8)
                    .map(|i| {
                        let a = (from + (to - from) * i as f32 / 8.0).to_radians();
                        (cx + 2.0 * a.cos(), cy + 2.0 * a.sin())
                    })
                    .collect()
            };
            let mut pts = vec![(2.0, 5.0), (6.0, 5.0)];
            pts.extend(arc(8.0, 5.0, 180.0, 360.0));
            pts.extend([(13.0, 5.0), (13.0, 8.0)]);
            pts.extend(arc(13.0, 10.0, 270.0, 450.0));
            pts.extend([(13.0, 14.5), (2.0, 14.5), (2.0, 5.0)]);
            line(&pts);
        }
        Icon::Palette => {
            p.circle_stroke(at(8.0, 8.0), 6.3 * s, st);
            for (x, y) in [(5.0, 6.5), (8.0, 4.5), (11.0, 6.5)] {
                p.circle_filled(at(x, y), 1.1 * s, c);
            }
            p.circle_filled(at(10.5, 10.5), 1.6 * s, c);
        }
        Icon::Info => {
            p.circle_stroke(at(8.0, 8.0), 6.5 * s, st);
            line(&[(8.0, 7.3), (8.0, 11.5)]);
            p.circle_filled(at(8.0, 4.8), 1.0 * s, c);
        }
        Icon::Search => {
            p.circle_stroke(at(7.0, 7.0), 4.8 * s, st);
            line(&[(10.6, 10.6), (14.0, 14.0)]);
        }
        Icon::Refresh => {
            let arc: Vec<(f32, f32)> = (0..=16)
                .map(|i| {
                    let a = (-60.0 + 280.0 * i as f32 / 16.0_f32).to_radians();
                    (8.0 + 5.5 * a.cos(), 8.0 + 5.5 * a.sin())
                })
                .collect();
            line(&arc);
            let (ex, ey) = arc[0];
            line(&[(ex - 3.0, ey - 0.6), (ex, ey), (ex + 0.4, ey + 3.0)]);
        }
        Icon::Folder => {
            line(&[
                (1.5, 4.0),
                (1.5, 13.0),
                (14.5, 13.0),
                (14.5, 5.5),
                (8.0, 5.5),
                (6.5, 3.0),
                (1.5, 3.0),
                (1.5, 4.0),
            ]);
        }
        Icon::Plus => {
            line(&[(8.0, 2.0), (8.0, 14.0)]);
            line(&[(2.0, 8.0), (14.0, 8.0)]);
        }
        Icon::ChevronLeft => line(&[(10.5, 2.5), (5.0, 8.0), (10.5, 13.5)]),
        Icon::ChevronRight => line(&[(5.5, 2.5), (11.0, 8.0), (5.5, 13.5)]),
        Icon::Sparkle => {
            line(&[
                (8.0, 1.0),
                (9.3, 6.7),
                (15.0, 8.0),
                (9.3, 9.3),
                (8.0, 15.0),
                (6.7, 9.3),
                (1.0, 8.0),
                (6.7, 6.7),
                (8.0, 1.0),
            ]);
        }
        Icon::Warning => {
            line(&[(8.0, 1.8), (15.0, 14.0), (1.0, 14.0), (8.0, 1.8)]);
            line(&[(8.0, 6.0), (8.0, 9.8)]);
            p.circle_filled(at(8.0, 12.0), 0.9 * s, c);
        }
        Icon::Play => line(&[(4.5, 2.5), (13.0, 8.0), (4.5, 13.5), (4.5, 2.5)]),
        Icon::Music => {
            // two beamed notes
            p.circle_filled(at(4.8, 12.3), 2.1 * s, c);
            p.circle_filled(at(11.8, 10.8), 2.1 * s, c);
            line(&[(6.8, 12.3), (6.8, 3.6), (13.8, 2.1), (13.8, 10.8)]);
            line(&[(6.8, 6.2), (13.8, 4.7)]);
        }
        Icon::Clock => {
            p.circle_stroke(at(8.0, 8.0), 6.2 * s, st);
            line(&[(8.0, 4.6), (8.0, 8.2), (10.6, 9.8)]);
        }
    }
}
