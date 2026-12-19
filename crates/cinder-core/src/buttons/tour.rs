//! The welcome tour: a card over Discord's window the first time Cinder runs
//! (and from Cinder's About page), a few steps long.
//!
//! The card is drawn like Cinder's pages: dark, tinted with the theme's
//! brand colour, an icon for each step and a row of progress pills. It fades
//! and slides in, the text slides between steps while the icon pops in, the
//! buttons fade on hover, and it fades out when done. Everything runs on the
//! buttons thread; the window procedure only sets [`Cell`]s and atomics, so
//! it never finds anything here borrowed.

use super::*;

/// The tour is to be shown, and at which step.
static TOUR: AtomicBool = AtomicBool::new(false);
static TOUR_STEP: AtomicUsize = AtomicUsize::new(0);

/// The icon each step shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Icon {
    Sparkle,
    Gear,
    Puzzle,
    Palette,
    Bell,
    Done,
}

/// The tour's steps: icon, title and text.
const STEPS: [(Icon, &str, &str); 6] = [
    (
        Icon::Sparkle,
        "Welcome to Cinder",
        "Cinder adds plugins and themes to Discord. This short tour shows you where \
         everything is.",
    ),
    (
        Icon::Gear,
        "Cinder's settings",
        "Open Discord's settings (the gear by your name, at the bottom left). The Cinder \
         section in the sidebar has Plugins and Themes. Ctrl+Shift+Comma opens the same \
         pages in a window of their own.",
    ),
    (
        Icon::Puzzle,
        "Plugins",
        "Switch plugins on in Cinder \u{2192} Plugins: Message Logger, Show Hidden Channels, \
         Invisible Typing, Anonymise File Names and Read All Notifications. Each one starts \
         within a few seconds. To add more, put a plugin's folder in \
         %LocalAppData%\\Cinder\\plugins.",
    ),
    (
        Icon::Palette,
        "Themes",
        "Cinder \u{2192} Themes recolours Discord as soon as you pick one. Nine themes are \
         built in, and you can make your own.",
    ),
    (
        Icon::Bell,
        "Two new buttons",
        "Read All Notifications adds a bell button in the top bar, right of back \
         and forward: one click marks every server as read. Anonymise File Names adds an \
         eye next to the emoji button, to switch random names for the files you upload \
         on or off.",
    ),
    (
        Icon::Done,
        "You're all set",
        "Enjoy Cinder! You can take this tour again from Cinder's About page \
         (Ctrl+Shift+Comma).",
    ),
];

/// At start-up: the first time Cinder runs, show the tour.
pub(crate) fn arm_tour() -> Result<(), String> {
    if crate::settings::Settings::load().tutorial_seen {
        return Ok(());
    }
    log::info!("tour: first start, the welcome tour will show");
    show_tour()
}

/// Show the tour from its first step (again).
pub(crate) fn show_tour() -> Result<(), String> {
    TOUR_STEP.store(0, Ordering::SeqCst);
    TOUR.store(true, Ordering::SeqCst);
    start_thread()
}

/// The tour was finished or skipped: it doesn't show again.
fn end_tour(how: &str) {
    TOUR.store(false, Ordering::SeqCst);
    log::info!("tour: {how} at step {}", TOUR_STEP.load(Ordering::SeqCst) + 1);
    let mut s = crate::settings::Settings::load();
    s.tutorial_seen = true;
    if let Err(e) = s.save() {
        log::warn!("tour: couldn't save that it was seen: {e}");
    }
}

// ---------------------------------------------------------------- timing ---

/// How long each animation takes (seconds).
const APPEAR: f32 = 0.38;
const CHANGE: f32 = 0.42;
const CLOSE: f32 = 0.22;
const HOVER: f32 = 0.12;
const RING: f32 = 0.75;
const CONFETTI: f32 = 1.2;

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Overshoots a little before settling: for the icon popping in.
fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let (c1, c3) = (1.70158, 2.70158);
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

fn since(t: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(t).as_secs_f32()
}

// --------------------------------------------------------------- colours ---

/// `a` moved `t` of the way to `b`.
fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgba(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2), m(a.3, b.3))
}

/// `c` at `a` of its opacity.
fn fade(c: Rgba, a: f32) -> Rgba {
    Rgba(c.0, c.1, c.2, (c.3 as f32 * a.clamp(0.0, 1.0)).round() as u8)
}

const BLACK: Rgba = hex(0x000000);
const CARD_BASE: Rgba = hex(0x15161e);
const BODY: Rgba = hex(0xc9cdd6);
const QUIET: Rgba = hex(0x8e94a3);

/// The card's colours, from the theme's brand colour.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Colors {
    brand: Rgba,
    /// Lighter: the step label, the current pill.
    light: Rgba,
    bg: Rgba,
}

fn colors() -> Colors {
    let [r, g, b] = crate::ui::theme_brand();
    let brand = Rgba(r, g, b, 255);
    Colors {
        brand,
        light: mix(brand, WHITE, 0.42),
        bg: mix(CARD_BASE, brand, 0.09),
    }
}

// ---------------------------------------------------------------- layout ---

/// The card's parts that take clicks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(super) enum Part {
    Skip = 1,
    Back = 2,
    Next = 3,
}

/// Where everything on the card is (pixels, in its window). The card is as
/// tall as its longest step, so it doesn't change size between steps.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Layout {
    w: i32,
    h: i32,
    card: [i32; 4],
    tile: [i32; 4],
    /// Where the text starts (the step label's top).
    text_y: i32,
    /// The progress pills: their right end and vertical centre.
    pills: [i32; 2],
    skip: [i32; 4],
    back: [i32; 4],
    next: [i32; 4],
}

const CARD_WIDTH: f32 = 448.0;
const LABEL_SIZE: f32 = 11.5;
const TITLE_SIZE: f32 = 23.0;
const BODY_SIZE: f32 = 14.5;
const BUTTON_SIZE: f32 = 14.5;
const TILE: f32 = 56.0;

fn px(v: f32, s: f32) -> i32 {
    (v * s).round() as i32
}

/// A step's label, title and body (rectangles in the card's window).
fn text_rects(step: usize, l: &Layout, s: f32) -> [[i32; 4]; 3] {
    let (_, title, body) = STEPS[step.min(STEPS.len() - 1)];
    let x = l.tile[0];
    let inner = l.card[2] - 2 * (x - l.card[0]);
    let label = [x, l.text_y, inner, px(16.0, s)];
    let th = text_height(title, UI_FONT, px(TITLE_SIZE, s), 700, inner);
    let title = [x, label[1] + label[3] + px(6.0, s), inner, th];
    let bh = text_height(body, UI_FONT, px(BODY_SIZE, s), 400, inner);
    let body = [x, title[1] + th + px(8.0, s), inner, bh];
    [label, title, body]
}

fn layout(s: f32) -> Layout {
    // Room around the card for its shadow.
    let m = px(30.0, s);
    let pad = px(28.0, s);
    let card_w = px(CARD_WIDTH, s);
    let tile = [m + pad, m + pad, px(TILE, s), px(TILE, s)];
    let mut l = Layout {
        w: card_w + 2 * m,
        h: 0,
        card: [m, m, card_w, 0],
        tile,
        text_y: tile[1] + tile[3] + px(22.0, s),
        pills: [m + card_w - pad, tile[1] + tile[3] / 2],
        skip: [0; 4],
        back: [0; 4],
        next: [0; 4],
    };
    // As tall as the longest step.
    let text_bottom = (0..STEPS.len())
        .map(|i| {
            let [_, _, body] = text_rects(i, &l, s);
            body[1] + body[3]
        })
        .max()
        .unwrap_or(l.text_y);
    let bh = px(38.0, s);
    let by = text_bottom + px(28.0, s);
    let bw = |t: &str| text_width(t, UI_FONT, px(BUTTON_SIZE, s), 600);
    // Room for the label and its arrow, whichever label it has.
    let next_w = (bw("Next").max(bw("Finish")) + px(56.0, s)).max(px(104.0, s));
    l.next = [m + card_w - pad - next_w, by, next_w, bh];
    let back_w = bw("Back") + px(40.0, s);
    l.back = [l.next[0] - px(10.0, s) - back_w, by, back_w, bh];
    let skip_w = bw("Skip tour") + px(20.0, s);
    l.skip = [m + pad - px(10.0, s), by, skip_w, bh];
    let card_h = by + bh + pad - m;
    l.card[3] = card_h;
    l.h = card_h + 2 * m;
    l
}

fn contains(r: &[i32; 4], x: i32, y: i32) -> bool {
    x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3]
}

thread_local! {
    /// The card's layout as last shown, for the window procedure.
    static LAYOUT: Cell<Option<Layout>> = const { Cell::new(None) };
    /// The tour was just finished or skipped: the card fades out.
    static CLOSING: Cell<Option<Instant>> = const { Cell::new(None) };
    static ANIM: RefCell<Anim> = RefCell::new(Anim::default());
}

/// Which part of the card a mouse message's `lp` is over (0 = none).
pub(super) fn part_at(lp: LPARAM) -> u8 {
    let (x, y) = (
        (lp & 0xffff) as i16 as i32,
        ((lp >> 16) & 0xffff) as i16 as i32,
    );
    let Some(l) = LAYOUT.with(|c| c.get()) else {
        return 0;
    };
    if CLOSING.with(|c| c.get()).is_some() {
        return 0;
    }
    let step = TOUR_STEP.load(Ordering::SeqCst);
    if contains(&l.next, x, y) {
        Part::Next as u8
    } else if step > 0 && contains(&l.back, x, y) {
        Part::Back as u8
    } else if step + 1 < STEPS.len() && contains(&l.skip, x, y) {
        Part::Skip as u8
    } else {
        0
    }
}

pub(super) fn clicked(part: u8) {
    let step = TOUR_STEP.load(Ordering::SeqCst);
    let close = |how: &str| {
        end_tour(how);
        CLOSING.with(|c| c.set(Some(Instant::now())));
    };
    match part {
        p if p == Part::Next as u8 => {
            if step + 1 >= STEPS.len() {
                close("finished");
            } else {
                TOUR_STEP.store(step + 1, Ordering::SeqCst);
            }
        }
        p if p == Part::Back as u8 => TOUR_STEP.store(step.saturating_sub(1), Ordering::SeqCst),
        p if p == Part::Skip as u8 => close("skipped"),
        _ => {}
    }
}

/// The card is up, or still fading out.
pub(super) fn wanted() -> bool {
    TOUR.load(Ordering::SeqCst) || CLOSING.with(|c| c.get()).is_some()
}

// -------------------------------------------------------------- drawing ---

impl Canvas {
    /// A soft shadow around rounded rectangle `r`, `spread` wide.
    fn shadow(&mut self, r: [f32; 4], radius: f32, spread: f32, c: Rgba) {
        let (x0, y0, x1, y1) = bbox(self, r, spread + 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = sdf(r, radius, x as f32 + 0.5, y as f32 + 0.5).max(0.0);
                if d < spread {
                    let a = (1.0 - d / spread).powi(2);
                    self.blend((y * self.w + x) as usize, c, a);
                }
            }
        }
    }

    /// The edge of rounded rectangle `r`, `width` wide, inside it.
    fn outline(&mut self, r: [f32; 4], radius: f32, width: f32, c: Rgba) {
        let (x0, y0, x1, y1) = bbox(self, r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = sdf(r, radius, x as f32 + 0.5, y as f32 + 0.5);
                let band = (d + width / 2.0).abs() - width / 2.0;
                let cover = (0.5 - band).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.blend((y * self.w + x) as usize, c, cover);
                }
            }
        }
    }

    /// Light from `centre` fading out over `reach`, inside rounded rectangle
    /// `clip`.
    fn glow(&mut self, clip: [f32; 4], radius: f32, centre: [f32; 2], reach: f32, c: Rgba) {
        let (x0, y0, x1, y1) = bbox(self, clip, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let cover = (0.5 - sdf(clip, radius, fx, fy)).clamp(0.0, 1.0);
                let dist = ((fx - centre[0]).powi(2) + (fy - centre[1]).powi(2)).sqrt();
                let a = (1.0 - dist / reach).max(0.0).powi(2) * cover;
                if a > 0.0 {
                    self.blend((y * self.w + x) as usize, c, a);
                }
            }
        }
    }

    /// A circle's outline.
    fn ring(&mut self, centre: [f32; 2], radius: f32, width: f32, c: Rgba) {
        let reach = radius + width;
        let r = [centre[0] - reach, centre[1] - reach, 2.0 * reach, 2.0 * reach];
        let (x0, y0, x1, y1) = bbox(self, r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = ((x as f32 + 0.5 - centre[0]).powi(2) + (y as f32 + 0.5 - centre[1]).powi(2))
                    .sqrt();
                let cover = (width / 2.0 - (d - radius).abs() + 0.5).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.blend((y * self.w + x) as usize, c, cover);
                }
            }
        }
    }

    /// `src` (same size) painted over this, moved `dx` to the right, at
    /// `alpha`; only rows `rows` of it.
    pub(super) fn over(&mut self, src: &Canvas, dx: i32, alpha: f32, rows: std::ops::Range<i32>) {
        if alpha <= 0.0 || src.w != self.w || src.h != self.h {
            return;
        }
        let w = self.w;
        for y in rows.start.max(0)..rows.end.min(self.h) {
            for x in 0..w {
                let sx = x - dx;
                if sx < 0 || sx >= w {
                    continue;
                }
                let s = src.px[(y * w + sx) as usize];
                if s[3] == 0 {
                    continue;
                }
                let a = s[3] as f32 / 255.0 * alpha;
                let d = &mut self.px[(y * w + x) as usize];
                for i in 0..4 {
                    d[i] = (s[i] as f32 * alpha + d[i] as f32 * (1.0 - a)).round().min(255.0) as u8;
                }
            }
        }
    }
}

/// Text drawn once and kept: how much it covers each pixel of `rect`.
struct Mask {
    rect: [i32; 4],
    cover: Vec<u8>,
}

impl Mask {
    fn new(text: &str, size: i32, weight: i32, rect: [i32; 4], flags: u32) -> Mask {
        let local = [0, 0, rect[2], rect[3]];
        let cover = render_text(text, UI_FONT, size, weight, local, flags, rect[2], rect[3])
            .unwrap_or_default();
        Mask { rect, cover }
    }

    fn paint(&self, c: &mut Canvas, dx: i32, colour: Rgba, alpha: f32) {
        let [rx, ry, rw, rh] = self.rect;
        for y in 0..rh {
            for x in 0..rw {
                let m = self.cover.get((y * rw + x) as usize).copied().unwrap_or(0);
                let (tx, ty) = (rx + x + dx, ry + y);
                if m > 0 && tx >= 0 && ty >= 0 && tx < c.w && ty < c.h {
                    c.blend((ty * c.w + tx) as usize, colour, m as f32 / 255.0 * alpha);
                }
            }
        }
    }
}

/// What's drawn once and reused, for one scale and set of colours.
struct Cache {
    scale: f32,
    colors: Colors,
    layout: Layout,
    /// The card with its shadow and glow, nothing on it.
    base: Canvas,
    /// Each step's text, and the rows it covers.
    text: Vec<Option<(Canvas, std::ops::Range<i32>)>>,
    skip: Mask,
    back: Mask,
    next: Vec<Mask>,
}

impl Cache {
    fn new(scale: f32, colors: Colors) -> Cache {
        let s = scale;
        let l = layout(s);
        let mut base = Canvas::new(l.w, l.h);
        let card = to_f(l.card);
        let radius = 18.0 * s;
        base.shadow(
            [card[0], card[1] + 8.0 * s, card[2], card[3]],
            radius,
            28.0 * s,
            Rgba(0, 0, 0, 120),
        );
        base.round_rect(card, radius, colors.bg);
        base.glow(
            card,
            radius,
            [card[0] + card[2] * 0.2, card[1] - 30.0 * s],
            340.0 * s,
            fade(colors.brand, 0.34),
        );
        base.outline(card, radius, 1.0 * s.max(1.0), fade(mix(colors.brand, WHITE, 0.3), 0.42));
        let bs = px(BUTTON_SIZE, s);
        let label = |t: &str, r: [i32; 4]| Mask::new(t, bs, 600, r, CENTRED);
        let next = ["Next", "Finish"]
            .iter()
            .map(|t| {
                let w = text_width(t, UI_FONT, bs, 600) + 2;
                let total = w + px(8.0 + 10.0, s);
                let x = l.next[0] + (l.next[2] - total) / 2;
                Mask::new(t, bs, 600, [x, l.next[1], w, l.next[3]], LEFT_LINE)
            })
            .collect();
        Cache {
            scale,
            colors,
            layout: l,
            base,
            text: (0..STEPS.len()).map(|_| None).collect(),
            skip: label("Skip tour", l.skip),
            back: label("Back", l.back),
            next,
        }
    }

    /// Step `step`'s label, title and text, drawn once.
    fn text(&mut self, step: usize) -> &(Canvas, std::ops::Range<i32>) {
        let (l, s, colors) = (self.layout, self.scale, self.colors);
        self.text[step].get_or_insert_with(|| {
            let [label, title, body] = text_rects(step, &l, s);
            let mut c = Canvas::new(l.w, l.h);
            let tag = format!("STEP {} OF {}", step + 1, STEPS.len());
            c.text_in(&tag, UI_FONT, px(LABEL_SIZE, s), 700, label, LEFT_LINE, colors.light);
            c.text_in(STEPS[step].1, UI_FONT, px(TITLE_SIZE, s), 700, title, WRAPPED, WHITE);
            c.text_in(STEPS[step].2, UI_FONT, px(BODY_SIZE, s), 400, body, WRAPPED, BODY);
            (c, label[1]..body[1] + body[3] + 2)
        })
    }
}

/// One frame's state of everything that moves.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    step: usize,
    /// The step being left, which way (1 forward, -1 back), and how far
    /// (0..1) the change is.
    from: Option<(usize, f32, f32)>,
    /// How far the icon has popped in (0..1).
    pop: f32,
    /// The ring around the icon, 0..1 (None: none).
    ring: Option<f32>,
    confetti: Option<f32>,
    /// How hovered Skip, Back and Next are (0..1), and the one pressed.
    hover: [f32; 3],
    pressed: u8,
}

fn draw(cache: &mut Cache, f: &Frame) -> Canvas {
    let (s, colors, l) = (cache.scale, cache.colors, cache.layout);
    let mut out = cache.base.clone();

    // The text: the old step slides away as the new one slides in.
    let slide = 26.0 * s;
    match f.from {
        Some((from, dir, t)) if t < 1.0 => {
            // Out first, then in, overlapping a little.
            let gone = ease_out_cubic(t / 0.42);
            if gone < 1.0 {
                let (c, rows) = cache.text(from);
                let (c, rows) = (c.clone(), rows.clone());
                out.over(&c, (-dir * slide * gone) as i32, 1.0 - gone, rows);
            }
            let e = ease_out_cubic((t - 0.3) / 0.7);
            let (c, rows) = cache.text(f.step);
            out.over(c, (dir * slide * (1.0 - e)) as i32, e, rows.clone());
        }
        _ => {
            let (c, rows) = cache.text(f.step);
            out.over(c, 0, 1.0, rows.clone());
        }
    }

    // The icon tile.
    let tile = to_f(l.tile);
    let centre = [tile[0] + tile[2] / 2.0, tile[1] + tile[3] / 2.0];
    if let Some(t) = f.ring {
        let e = ease_out_cubic(t);
        let r = tile[2] * (0.55 + 0.45 * e);
        out.ring(centre, r, 2.0 * s, fade(colors.light, 0.55 * (1.0 - t)));
    }
    let radius = 16.0 * s;
    out.round_rect(tile, radius, mix(colors.bg, colors.brand, 0.34));
    out.glow(
        tile,
        radius,
        [centre[0], tile[1]],
        tile[3] * 1.1,
        fade(mix(colors.brand, WHITE, 0.25), 0.5),
    );
    out.outline(tile, radius, 1.0 * s.max(1.0), fade(colors.light, 0.5));
    let k = 0.55 + 0.45 * ease_out_back(f.pop);
    icon(&mut out, STEPS[f.step].0, centre, tile[2] * 0.5 * k, s, fade(WHITE, f.pop.min(1.0) * 0.96));

    if let Some(t) = f.confetti {
        confetti(&mut out, centre, t, s, &colors);
    }

    // Progress: one pill a step, the current one long.
    let t = f.from.map_or(1.0, |(_, _, t)| ease_out_cubic(t));
    let width = |step: usize, i: usize| if i == step { 26.0 } else { 8.0 };
    let (h, gap) = (6.0 * s, 6.0 * s);
    let mut x = l.pills[0] as f32;
    for i in (0..STEPS.len()).rev() {
        let w = match f.from {
            Some((from, _, _)) => width(from, i) + (width(f.step, i) - width(from, i)) * t,
            None => width(f.step, i),
        } * s;
        x -= w;
        let c = if i == f.step {
            colors.light
        } else if i < f.step {
            fade(colors.brand, 0.95)
        } else {
            fade(WHITE, 0.16)
        };
        out.round_rect([x, l.pills[1] as f32 - h / 2.0, w, h], h / 2.0, c);
        x -= gap;
    }

    // The buttons.
    let r = 10.0 * s;
    let [skip_h, back_h, next_h] = f.hover;
    if f.step + 1 < STEPS.len() {
        cache.skip.paint(&mut out, 0, mix(QUIET, WHITE, skip_h * 0.85), 1.0);
    }
    if f.step > 0 {
        let b = to_f(l.back);
        out.round_rect(b, r, fade(WHITE, 0.05 + 0.07 * back_h));
        out.outline(b, r, 1.0 * s.max(1.0), fade(WHITE, 0.14 + 0.12 * back_h));
        cache.back.paint(&mut out, 0, WHITE, 1.0);
    }
    let n = to_f(l.next);
    let fill = if f.pressed == Part::Next as u8 {
        mix(colors.brand, BLACK, 0.16)
    } else {
        mix(colors.brand, WHITE, 0.14 * next_h)
    };
    // A soft glow under it when pointed at.
    if next_h > 0.0 {
        out.shadow(n, r, 12.0 * s, fade(colors.brand, 0.35 * next_h));
    }
    out.round_rect(n, r, fill);
    let last = f.step + 1 >= STEPS.len();
    let mask = &cache.next[last as usize];
    mask.paint(&mut out, 0, WHITE, 1.0);
    // An arrow after the label (a check on the last step), nudged on hover.
    let ax = (mask.rect[0] + mask.rect[2]) as f32 + 8.0 * s + 2.5 * s * next_h;
    let ay = n[1] + n[3] / 2.0;
    let u = s;
    let segs: Vec<[f32; 4]> = if last {
        vec![
            [ax, ay, ax + 3.5 * u, ay + 3.5 * u],
            [ax + 3.5 * u, ay + 3.5 * u, ax + 10.0 * u, ay - 4.0 * u],
        ]
    } else {
        vec![
            [ax, ay, ax + 10.0 * u, ay],
            [ax + 10.0 * u, ay, ax + 6.0 * u, ay - 4.0 * u],
            [ax + 10.0 * u, ay, ax + 6.0 * u, ay + 4.0 * u],
        ]
    };
    out.strokes(&segs, 1.8 * s, WHITE);
    out
}

/// A circle as line segments (on the icon grid).
fn circle(cx: f32, cy: f32, r: f32, n: usize) -> Vec<[f32; 4]> {
    (0..n)
        .map(|i| {
            let a0 = std::f32::consts::TAU * i as f32 / n as f32;
            let a1 = std::f32::consts::TAU * (i + 1) as f32 / n as f32;
            [cx + r * a0.cos(), cy + r * a0.sin(), cx + r * a1.cos(), cy + r * a1.sin()]
        })
        .collect()
}

fn polyline(pts: &[(f32, f32)]) -> Vec<[f32; 4]> {
    pts.windows(2)
        .map(|w| [w[0].0, w[0].1, w[1].0, w[1].1])
        .collect()
}

/// `icon` (drawn on a 24-unit grid) centred on `centre`, `size` across.
fn icon(c: &mut Canvas, icon: Icon, centre: [f32; 2], size: f32, s: f32, colour: Rgba) {
    let mut dots: Vec<(f32, f32, f32)> = Vec::new();
    let segs: Vec<[f32; 4]> = match icon {
        Icon::Sparkle => {
            let mut v = polyline(&[
                (11.0, 2.0),
                (13.2, 9.3),
                (20.5, 11.5),
                (13.2, 13.7),
                (11.0, 21.0),
                (8.8, 13.7),
                (1.5, 11.5),
                (8.8, 9.3),
                (11.0, 2.0),
            ]);
            v.extend(polyline(&[(19.0, 1.5), (19.0, 6.5)]));
            v.extend(polyline(&[(16.5, 4.0), (21.5, 4.0)]));
            v
        }
        Icon::Gear => {
            let mut v = circle(12.0, 12.0, 3.4, 16);
            v.extend(circle(12.0, 12.0, 7.2, 28));
            for i in 0..8 {
                let a = std::f32::consts::TAU * i as f32 / 8.0;
                v.push([
                    12.0 + 7.2 * a.cos(),
                    12.0 + 7.2 * a.sin(),
                    12.0 + 10.0 * a.cos(),
                    12.0 + 10.0 * a.sin(),
                ]);
            }
            v
        }
        Icon::Puzzle => {
            let arc = |cx: f32, cy: f32, from: f32, to: f32| -> Vec<(f32, f32)> {
                (0..=10)
                    .map(|i| {
                        let a = (from + (to - from) * i as f32 / 10.0).to_radians();
                        (cx + 3.0 * a.cos(), cy + 3.0 * a.sin())
                    })
                    .collect()
            };
            let mut pts = vec![(3.0, 7.5), (9.0, 7.5)];
            pts.extend(arc(12.0, 7.5, 180.0, 360.0));
            pts.extend([(19.5, 7.5), (19.5, 12.0)]);
            pts.extend(arc(19.5, 15.0, 270.0, 450.0));
            pts.extend([(19.5, 21.5), (3.0, 21.5), (3.0, 7.5)]);
            polyline(&pts)
        }
        Icon::Palette => {
            dots.extend([(8.0, 9.5, 1.6), (12.0, 6.8, 1.6), (16.0, 9.5, 1.6), (15.5, 15.5, 2.3)]);
            circle(12.0, 12.0, 9.5, 32)
        }
        Icon::Bell => {
            // A bell with a check mark in it (the Read All button's icon).
            let arc = |cx: f32, cy: f32, r: f32, from: f32, to: f32| -> Vec<(f32, f32)> {
                (0..=14)
                    .map(|i| {
                        let a = (from + (to - from) * i as f32 / 14.0).to_radians();
                        (cx + r * a.cos(), cy + r * a.sin())
                    })
                    .collect()
            };
            let mut body = vec![(3.75, 18.0), (6.0, 15.75)];
            body.extend(arc(12.0, 9.75, 6.0, 180.0, 360.0));
            body.extend([(18.0, 15.75), (20.25, 18.0), (3.75, 18.0)]);
            let mut v = polyline(&body);
            v.extend(polyline(&arc(12.0, 18.0, 2.7, 0.0, 180.0)));
            v.extend(polyline(&[(9.0, 11.1), (11.1, 13.2), (15.15, 9.0)]));
            v
        }
        Icon::Done => {
            let mut v = circle(12.0, 12.0, 9.8, 32);
            v.extend(polyline(&[(7.5, 12.3), (10.7, 15.5), (16.8, 9.0)]));
            v
        }
    };
    let u = size / 24.0;
    let at = |x: f32, y: f32| [centre[0] + (x - 12.0) * u, centre[1] + (y - 12.0) * u];
    let segs: Vec<[f32; 4]> = segs
        .iter()
        .map(|&[x0, y0, x1, y1]| {
            let (a, b) = (at(x0, y0), at(x1, y1));
            [a[0], a[1], b[0], b[1]]
        })
        .collect();
    c.strokes(&segs, (2.0 * u).max(1.4 * s), colour);
    for (x, y, r) in dots {
        let p = at(x, y);
        let r = r * u;
        c.round_rect([p[0] - r, p[1] - r, 2.0 * r, 2.0 * r], r, colour);
    }
}

/// Bits of colour bursting out of the icon (the last step).
fn confetti(c: &mut Canvas, centre: [f32; 2], t: f32, s: f32, colors: &Colors) {
    let e = ease_out_cubic(t);
    let alpha = (1.0 - t).powf(1.4);
    let palette = [colors.light, WHITE, hex(0x23a55a), hex(0xf0b232), hex(0xeb459e)];
    for i in 0..22 {
        let a = std::f32::consts::TAU * (i as f32 / 22.0) + (i % 3) as f32 * 0.21;
        let reach = (46.0 + 30.0 * ((i * 7 % 5) as f32 / 4.0)) * s;
        // A little gravity as they slow down.
        let x = centre[0] + a.cos() * reach * e;
        let y = centre[1] + a.sin() * reach * e + 22.0 * s * t * t;
        let r = (2.2 + (i % 3) as f32 * 0.8) * s * (1.0 - 0.4 * t);
        c.round_rect([x - r, y - r, 2.0 * r, 2.0 * r], r, fade(palette[i % palette.len()], alpha));
    }
}

// ---------------------------------------------------------------- frames ---

/// The tour's state from frame to frame (on the buttons thread).
#[derive(Default)]
struct Anim {
    shown: Option<Instant>,
    step: usize,
    change: Option<(usize, f32, Instant)>,
    confetti: Option<Instant>,
    hover: [f32; 3],
    last: Option<Instant>,
    cache: Option<Cache>,
    /// The last frame drawn and where (to skip drawing it again).
    drawn: Option<(Frame, [i32; 2], u8)>,
}

/// Forget the card: it shows from the start next time.
pub(super) fn reset() {
    CLOSING.with(|c| c.set(None));
    LAYOUT.with(|c| c.set(None));
    ANIM.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            // Keep what's drawn once.
            let cache = a.cache.take();
            *a = Anim {
                cache,
                ..Anim::default()
            };
        }
    });
}

/// Show (or move, or animate) the card over Discord's window.
pub(super) fn frame(discord: HWND, origin: POINT, client: RECT, up_for: Duration) {
    let tour = TOUR.load(Ordering::SeqCst);
    let closing = CLOSING.with(|c| c.get());
    if tour && closing.is_some() {
        // Shown again while it was fading out.
        reset();
    }
    let closing = if tour { None } else { closing };
    if !tour && closing.is_none() {
        hide(CARD);
        return;
    }
    if tour && up_for < TOUR_AFTER {
        hide(CARD);
        return;
    }
    let hwnd = WINDOWS.with(|w| w.get()[CARD]);
    if hwnd.is_null() {
        return;
    }
    let scale = (unsafe { GetDpiForWindow(discord) } as f32 / 96.0).max(1.0);
    let now = Instant::now();
    let shown = ANIM.with(|a| {
        let Ok(mut a) = a.try_borrow_mut() else {
            return None;
        };
        let a = &mut *a;
        if a.shown.is_none() {
            // Theme colours, once each time it shows.
            let colors = colors();
            if a.cache.as_ref().is_none_or(|c| c.scale != scale || c.colors != colors) {
                a.cache = Some(Cache::new(scale, colors));
            }
            a.shown = Some(now);
            a.step = TOUR_STEP.load(Ordering::SeqCst).min(STEPS.len() - 1);
            a.change = None;
            a.confetti = None;
            a.hover = [0.0; 3];
            a.drawn = None;
        } else if a.cache.as_ref().is_some_and(|c| c.scale != scale) {
            let colors = a.cache.as_ref().map(|c| c.colors).unwrap_or_else(colors);
            a.cache = Some(Cache::new(scale, colors));
            a.drawn = None;
        }
        let l = a.cache.as_ref()?.layout;
        if l.w > client.right || l.h > client.bottom {
            return None;
        }
        LAYOUT.with(|c| c.set(Some(l)));

        // Steps.
        let step = TOUR_STEP.load(Ordering::SeqCst).min(STEPS.len() - 1);
        if step != a.step {
            let dir = if step > a.step { 1.0 } else { -1.0 };
            a.change = Some((a.step, dir, now));
            if step + 1 == STEPS.len() {
                a.confetti = Some(now);
            }
            a.step = step;
        }
        // Hover, eased.
        let dt = a.last.map_or(0.0, |t| since(t, now)).min(0.1);
        a.last = Some(now);
        let over = CARD_HOVER.with(|h| h.get());
        let mut moving = false;
        for (i, h) in a.hover.iter_mut().enumerate() {
            let target = if over == i as u8 + 1 { 1.0 } else { 0.0 };
            let step = dt / HOVER;
            *h = if *h < target { (*h + step).min(target) } else { (*h - step).max(target) };
            moving |= *h != target;
        }

        let appear = since(a.shown.unwrap_or(now), now) / APPEAR;
        let change = a.change.map(|(from, dir, t)| (from, dir, since(t, now) / CHANGE));
        let pop = change.map_or(appear, |c| c.2).min(1.0);
        let ring_t = change.map_or(appear * APPEAR, |c| c.2 * CHANGE) / RING;
        let confetti = a.confetti.map(|t| since(t, now) / CONFETTI).filter(|t| *t < 1.0);
        let f = Frame {
            step,
            from: change.filter(|c| c.2 < 1.0),
            pop,
            ring: (ring_t < 1.0).then_some(ring_t),
            confetti,
            hover: a.hover,
            pressed: CARD_DOWN.with(|d| d.get()),
        };

        // Fading in or out, and sliding.
        let s = scale;
        let (alpha, dy) = match closing {
            Some(t) => {
                let t = ease_out_cubic(since(t, now) / CLOSE);
                (1.0 - t, (10.0 * s * t) as i32)
            }
            None => {
                let e = ease_out_cubic(appear);
                (e, (18.0 * s * (1.0 - e)) as i32)
            }
        };
        let done_closing = closing.is_some_and(|t| since(t, now) >= CLOSE);
        let at = [
            origin.x + (client.right - l.w) / 2,
            origin.y + (client.bottom - l.h) * 2 / 5 + dy,
        ];
        let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        if done_closing {
            return Some(None);
        }
        let still = !moving && a.drawn.as_ref() == Some(&(f, at, alpha));
        if still {
            return Some(Some(None));
        }
        let cache = a.cache.as_mut()?;
        let canvas = draw(cache, &f);
        a.drawn = Some((f, at, alpha));
        Some(Some(Some((canvas, at, alpha))))
    });
    match shown {
        // It doesn't fit, or the state is busy: not now.
        None => hide(CARD),
        // Faded out.
        Some(None) => {
            hide(CARD);
            reset();
        }
        Some(Some(None)) => {}
        Some(Some(Some((canvas, at, alpha)))) => {
            present(hwnd, &canvas, at[0], at[1], alpha);
            let first = SHOWN.with(|s| s.borrow()[CARD].is_none());
            if first {
                unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            }
            let look = Look {
                w: canvas.w,
                h: canvas.h,
                scale_bits: scale.to_bits(),
                hover: false,
                pressed: false,
                state: 0,
                text: String::new(),
            };
            SHOWN.with(|s| s.borrow_mut()[CARD] = Some((look, at)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_lays_out_inside_itself() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let l = layout(scale);
            let inside = |r: &[i32; 4]| {
                r[0] >= l.card[0]
                    && r[1] >= l.card[1]
                    && r[0] + r[2] <= l.card[0] + l.card[2]
                    && r[1] + r[3] <= l.card[1] + l.card[3]
            };
            assert!(l.card[0] + l.card[2] <= l.w && l.card[1] + l.card[3] <= l.h);
            for r in [l.tile, l.skip, l.back, l.next] {
                assert!(inside(&r), "{r:?} outside {:?}", l.card);
            }
            assert!(l.skip[0] + l.skip[2] <= l.back[0] && l.back[0] + l.back[2] <= l.next[0]);
            for step in 0..STEPS.len() {
                let [label, title, body] = text_rects(step, &l, scale);
                for r in [label, title, body] {
                    assert!(inside(&r), "step {step}: {r:?}");
                }
                assert!(title[3] > 0 && body[3] > 0);
                assert!(body[1] + body[3] < l.next[1], "step {step}: text runs into the buttons");
            }
        }
    }

    #[test]
    fn the_easings_start_at_zero_and_end_at_one() {
        for e in [ease_out_cubic, ease_out_back] {
            assert!(e(0.0).abs() < 1e-5 && (e(1.0) - 1.0).abs() < 1e-5);
        }
        // The pop overshoots, then settles.
        assert!((0..100).any(|i| ease_out_back(i as f32 / 100.0) > 1.0));
    }

    #[test]
    fn a_frame_draws_and_fades_the_old_step_out() {
        let mut cache = Cache::new(1.0, Colors {
            brand: BLURPLE,
            light: mix(BLURPLE, WHITE, 0.42),
            bg: mix(CARD_BASE, BLURPLE, 0.09),
        });
        let still = Frame {
            step: 1,
            from: None,
            pop: 1.0,
            ring: None,
            confetti: None,
            hover: [0.0; 3],
            pressed: 0,
        };
        let a = draw(&mut cache, &still);
        let moving = draw(&mut cache, &Frame { from: Some((0, 1.0, 0.3)), ..still });
        assert_eq!((a.w, a.h), (cache.layout.w, cache.layout.h));
        // The card's middle is opaque; the window's corner is clear.
        let mid = (a.h / 2 * a.w + a.w / 2) as usize;
        assert_eq!(a.px[mid][3], 255);
        assert_eq!(a.px[0][3], 0);
        assert_ne!(a.px, moving.px);
    }

    /// Writes the card at a few moments (steps 2 and 6, one mid-change, one
    /// pointed at) over a dark background to the BMP named by
    /// `CINDER_CARD_PREVIEW`.
    #[test]
    #[ignore = "writes a picture; set CINDER_CARD_PREVIEW"]
    fn card_preview() {
        let Some(out) = std::env::var_os("CINDER_CARD_PREVIEW") else {
            return;
        };
        let mut cache = Cache::new(1.0, Colors {
            brand: BLURPLE,
            light: mix(BLURPLE, WHITE, 0.42),
            bg: mix(CARD_BASE, BLURPLE, 0.09),
        });
        let base = Frame {
            step: 1,
            from: None,
            pop: 1.0,
            ring: None,
            confetti: None,
            hover: [0.0; 3],
            pressed: 0,
        };
        let frames = [
            base,
            Frame { step: 2, from: Some((1, 1.0, 0.35)), pop: 0.35, ring: Some(0.3), ..base },
            Frame { step: 4, hover: [0.0, 0.0, 1.0], ..base },
            Frame { step: 5, from: Some((4, 1.0, 0.6)), pop: 0.6, confetti: Some(0.3), ring: Some(0.4), ..base },
        ];
        let cards: Vec<Canvas> = frames.iter().map(|f| draw(&mut cache, f)).collect();
        let (cw, ch) = (cards[0].w as usize, cards[0].h as usize);
        let (w, h) = (cw * 2, ch * 2);
        let bg = [0x31u8, 0x33, 0x38];
        let stride = (w * 3 + 3) & !3;
        let mut bmp = Vec::new();
        bmp.extend(b"BM");
        bmp.extend(((54 + stride * h) as u32).to_le_bytes());
        bmp.extend([0u8; 4]);
        bmp.extend(54u32.to_le_bytes());
        bmp.extend(40u32.to_le_bytes());
        bmp.extend((w as i32).to_le_bytes());
        bmp.extend((h as i32).to_le_bytes());
        bmp.extend(1u16.to_le_bytes());
        bmp.extend(24u16.to_le_bytes());
        bmp.extend([0u8; 24]);
        for y in (0..h).rev() {
            let mut line = Vec::with_capacity(stride);
            for x in 0..w {
                let c = &cards[(y / ch) * 2 + x / cw];
                let p = c.px[(y % ch) * cw + x % cw];
                let a = p[3] as f32 / 255.0;
                // Premultiplied BGRA over the background (RGB).
                line.extend([
                    (p[0] as f32 + bg[2] as f32 * (1.0 - a)) as u8,
                    (p[1] as f32 + bg[1] as f32 * (1.0 - a)) as u8,
                    (p[2] as f32 + bg[0] as f32 * (1.0 - a)) as u8,
                ]);
            }
            line.resize(stride, 0);
            bmp.extend(line);
        }
        std::fs::write(out, bmp).unwrap();
    }
}
