//! welcome tour: a card over discord's window on first run (and from the about page)
//!
//! cinder's own look (dark slate, coral to red flame) whatever theme is on. the steps do
//! things: open cinder's settings, switch plugins on, pick a theme (applied live). the
//! dots jump to a step, arrow keys move, esc skips. fades/slides in, text slides between
//! steps while the icon pops, fades out at the end. all on the buttons thread, the
//! wndproc only touches Cells and atomics so nothing here is ever borrowed when it runs

use super::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ESCAPE, VK_LEFT, VK_RIGHT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

static TOUR: AtomicBool = AtomicBool::new(false);
static TOUR_STEP: AtomicUsize = AtomicUsize::new(0);
/// theme index + 1 while it's being applied
static THEME_BUSY: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Icon {
    Sparkle,
    Gear,
    Puzzle,
    Palette,
    Bell,
    Done,
}

/// what a step does besides being read
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Extra {
    None,
    Open,
    Plugins,
    Themes,
}

struct Step {
    icon: Icon,
    title: &'static str,
    body: &'static str,
    extra: Extra,
}

const STEPS: [Step; 6] = [
    Step {
        icon: Icon::Sparkle,
        title: "Welcome to Cinder",
        body: "Plugins and themes for Discord, right inside it. Let's set a few things up \
               together. Click the dots or use the arrow keys to move around.",
        extra: Extra::None,
    },
    Step {
        icon: Icon::Gear,
        title: "Cinder lives in settings",
        body: "Discord's settings (the gear by your name) now have a Cinder section with \
               Plugins and Themes. Ctrl+Shift+Comma opens them in a window of their own.",
        extra: Extra::Open,
    },
    Step {
        icon: Icon::Puzzle,
        title: "Switch on a few plugins",
        body: "Click one to try it, it starts within a few seconds. Cinder \u{2192} Plugins \
               has the rest.",
        extra: Extra::Plugins,
    },
    Step {
        icon: Icon::Palette,
        title: "Pick a look",
        body: "Click a theme and Discord changes colour straight away. Make your own in \
               Cinder \u{2192} Themes.",
        extra: Extra::Themes,
    },
    Step {
        icon: Icon::Bell,
        title: "Two new buttons",
        body: "Read All puts a bell in the top bar, right of back and forward: one click \
               marks every server as read. Anonymise File Names adds an eye by the emoji \
               button to switch random file names on or off.",
        extra: Extra::None,
    },
    Step {
        icon: Icon::Done,
        title: "You're all set",
        body: "Enjoy Cinder! Take this tour again any time from Cinder's About page.",
        extra: Extra::None,
    },
];

/// plugins the tour switches: id, label
const PLUGINS: [(&str, &str); 3] = [
    ("message-logger", "Message Logger"),
    ("show-hidden-channels", "Hidden Channels"),
    ("read-all-notifications", "Read All"),
];

/// None = discord's own colours
const THEMES: [(Option<&str>, &str); 6] = [
    (None, "Discord"),
    (Some("builtin:ember"), "Ember"),
    (Some("builtin:abyss"), "Abyss"),
    (Some("builtin:amethyst"), "Amethyst"),
    (Some("builtin:verdant"), "Verdant"),
    (Some("builtin:neon-dusk"), "Neon Dusk"),
];

const MAX_ITEMS: usize = 6;
const OPEN_LABEL: &str = "Open Cinder settings";

fn item_count(extra: Extra) -> usize {
    match extra {
        Extra::None => 0,
        Extra::Open => 1,
        Extra::Plugins => PLUGINS.len(),
        Extra::Themes => THEMES.len(),
    }
}

pub(crate) fn arm_tour() -> Result<(), String> {
    if crate::settings::Settings::load().tutorial_seen {
        return Ok(());
    }
    log::info!("tour: first start, the welcome tour will show");
    show_tour()
}

pub(crate) fn show_tour() -> Result<(), String> {
    TOUR_STEP.store(0, Ordering::SeqCst);
    TOUR.store(true, Ordering::SeqCst);
    start_thread()
}

/// finished or skipped, doesn't show again
fn end_tour(how: &str) {
    TOUR.store(false, Ordering::SeqCst);
    log::info!(
        "tour: {how} at step {}",
        TOUR_STEP.load(Ordering::SeqCst) + 1
    );
    let mut s = crate::settings::Settings::load();
    s.tutorial_seen = true;
    if let Err(e) = s.save() {
        log::warn!("tour: couldn't save that it was seen: {e}");
    }
}

// what the steps do

fn open_cinder() {
    log::info!("tour: opening cinder's settings");
    crate::ui::request_open(crate::ui::Page::Plugins);
}

fn toggle_plugin(i: usize) {
    let Some((id, _)) = PLUGINS.get(i) else {
        return;
    };
    let mut s = crate::settings::Settings::load();
    let on = !s.enabled_plugins.contains(*id);
    if on {
        s.enabled_plugins.insert(id.to_string());
    } else {
        s.enabled_plugins.remove(*id);
    }
    if let Err(e) = s.save() {
        log::warn!("tour: couldn't save plugin {id}: {e}");
        return;
    }
    crate::plugins::sync();
    PLUGINS_ON.with(|p| p.set((None, p.get().1)));
    log::info!("tour: plugin {id} {}", if on { "on" } else { "off" });
}

/// applies on a worker (a switch scans memory for a second or so), saved once it worked
fn pick_theme(i: usize) {
    let Some(&(id, name)) = THEMES.get(i) else {
        return;
    };
    if THEME_BUSY
        .compare_exchange(0, i + 1, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let id = id.map(str::to_string);
    let spawned = std::thread::Builder::new()
        .name("cinder-tour-theme".into())
        .spawn(move || {
            let result = crate::breaker::guard("themes.live", || {
                crate::themes::apply_live(id.as_deref())
            })
            .unwrap_or_else(|()| Err("Cinder hit an internal error".into()));
            match result {
                Ok(_) => {
                    let mut s = crate::settings::Settings::load();
                    s.active_theme = id;
                    if let Err(e) = s.save() {
                        log::warn!("tour: couldn't save the theme: {e}");
                    }
                    log::info!("tour: theme {name} picked");
                }
                Err(e) => log::warn!("tour: theme {name} didn't apply: {e}"),
            }
            THEME_BUSY.store(0, Ordering::SeqCst);
        });
    if let Err(e) = spawned {
        log::warn!("tour: couldn't start the theme switch: {e}");
        THEME_BUSY.store(0, Ordering::SeqCst);
    }
}

/// which of THEMES is on now, None for one not listed
fn theme_now() -> Option<usize> {
    let id = crate::themes::effective_theme();
    THEMES.iter().position(|(t, _)| *t == id.as_deref())
}

thread_local! {
    /// read at most this often, it's a file
    static PLUGINS_ON: Cell<(Option<Instant>, [bool; 3])> = const { Cell::new((None, [false; 3])) };
    /// arrow/esc keys held last frame
    static KEYS: Cell<u8> = const { Cell::new(0) };
}

fn plugins_on(now: Instant) -> [bool; 3] {
    let (at, on) = PLUGINS_ON.with(|p| p.get());
    if at.is_some_and(|t| since(t, now) < 0.6) {
        return on;
    }
    let s = crate::settings::Settings::load();
    let mut on = [false; 3];
    for (i, (id, _)) in PLUGINS.iter().enumerate() {
        on[i] = s.enabled_plugins.contains(*id);
    }
    PLUGINS_ON.with(|p| p.set((Some(now), on)));
    on
}

/// arrow keys and esc while discord has the keyboard, on press only
fn keys(discord: HWND) {
    let held = |vk: u16| unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0;
    let now = if unsafe { GetForegroundWindow() } == discord {
        held(VK_RIGHT) as u8 | (held(VK_LEFT) as u8) << 1 | (held(VK_ESCAPE) as u8) << 2
    } else {
        0
    };
    let pressed = now & !KEYS.with(|k| k.replace(now));
    let last = TOUR_STEP.load(Ordering::SeqCst) + 1 >= STEPS.len();
    if pressed & 1 != 0 {
        clicked(Part::Next as u8);
    } else if pressed & 2 != 0 {
        clicked(Part::Back as u8);
    } else if pressed & 4 != 0 {
        clicked((if last { Part::Next } else { Part::Skip }) as u8);
    }
}

// timing

/// seconds
const APPEAR: f32 = 0.38;
const CHANGE: f32 = 0.42;
const CLOSE: f32 = 0.22;
const HOVER: f32 = 0.12;
const RING: f32 = 0.75;
const CONFETTI: f32 = 1.2;

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// overshoots a bit before settling, for the icon pop
fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let (c1, c3) = (1.70158, 2.70158);
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

fn since(t: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(t).as_secs_f32()
}

// colours

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgba(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2), m(a.3, b.3))
}

fn fade(c: Rgba, a: f32) -> Rgba {
    Rgba(
        c.0,
        c.1,
        c.2,
        (c.3 as f32 * a.clamp(0.0, 1.0)).round() as u8,
    )
}

const BLACK: Rgba = hex(0x000000);
const BODY: Rgba = hex(0xc9c5cf);
const QUIET: Rgba = hex(0x8f8a99);

#[derive(Clone, Copy, PartialEq, Debug)]
struct Colors {
    /// flame, coral end
    hot: Rgba,
    /// flame, red end
    brand: Rgba,
    /// step label + accents on the dark card
    light: Rgba,
    /// card, top and bottom
    top: Rgba,
    bg: Rgba,
}

impl Colors {
    const CINDER: Colors = Colors {
        hot: hex(0xff7a5c),
        brand: hex(0xe2453a),
        light: hex(0xffa58e),
        top: hex(0x221f28),
        bg: hex(0x17161b),
    };
}

// layout

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(super) enum Part {
    Skip = 1,
    Back = 2,
    Next = 3,
}

/// a dot: PILL + step
const PILL: u8 = 10;
/// something in a step: ITEM + index
const ITEM: u8 = 20;
const PARTS: usize = 32;

/// pixels in its window. as tall as the longest step so it never resizes
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Layout {
    scale: f32,
    w: i32,
    h: i32,
    card: [i32; 4],
    tile: [i32; 4],
    text_y: i32,
    /// right end + vertical centre
    pills: [i32; 2],
    skip: [i32; 4],
    back: [i32; 4],
    next: [i32; 4],
    /// each step's items
    items: [[[i32; 4]; MAX_ITEMS]; STEPS.len()],
    /// theme name under the swatches
    caption: [[i32; 4]; STEPS.len()],
}

const CARD_WIDTH: f32 = 480.0;
const LABEL_SIZE: f32 = 11.5;
const TITLE_SIZE: f32 = 23.0;
const BODY_SIZE: f32 = 14.5;
const BUTTON_SIZE: f32 = 14.5;
const CHIP_SIZE: f32 = 13.0;
/// chip: switch from the left edge, its size, and the gaps around the label
const CHIP_LEFT: f32 = 9.0;
const CHIP_TRACK: f32 = 24.0;
const CHIP_GAP: f32 = 7.0;
const CHIP_RIGHT: f32 = 12.0;
const TILE: f32 = 56.0;
const SWATCH: f32 = 38.0;

fn px(v: f32, s: f32) -> i32 {
    (v * s).round() as i32
}

fn text_rects(step: usize, l: &Layout, s: f32) -> [[i32; 4]; 3] {
    let st = &STEPS[step.min(STEPS.len() - 1)];
    let x = l.tile[0];
    let inner = l.card[2] - 2 * (x - l.card[0]);
    let label = [x, l.text_y, inner, px(16.0, s)];
    let th = text_height(st.title, UI_FONT, px(TITLE_SIZE, s), 700, inner);
    let title = [x, label[1] + label[3] + px(6.0, s), inner, th];
    let bh = text_height(st.body, UI_FONT, px(BODY_SIZE, s), 400, inner);
    let body = [x, title[1] + th + px(8.0, s), inner, bh];
    [label, title, body]
}

/// the step's items under its text, and where it all ends
fn place_items(step: usize, l: &mut Layout, s: f32) -> i32 {
    let [_, _, body] = text_rects(step, l, s);
    let (x, inner) = (body[0], body[2]);
    let y = body[1] + body[3] + px(18.0, s);
    let h = px(36.0, s);
    match STEPS[step].extra {
        Extra::None => body[1] + body[3],
        Extra::Open => {
            let w = text_width(OPEN_LABEL, UI_FONT, px(BUTTON_SIZE, s), 600) + px(52.0, s);
            l.items[step][0] = [x, y, w, h];
            y + h
        }
        Extra::Plugins => {
            // as wide as their names, onto the next row when they don't fit
            let gap = px(8.0, s);
            let (mut cx, mut cy) = (x, y);
            for (i, (_, name)) in PLUGINS.iter().enumerate() {
                let w = text_width(name, UI_FONT, px(CHIP_SIZE, s), 600)
                    + px(CHIP_LEFT + CHIP_TRACK + CHIP_GAP + CHIP_RIGHT, s);
                if cx > x && cx + w > x + inner {
                    cx = x;
                    cy += h + gap;
                }
                l.items[step][i] = [cx, cy, w.min(inner), h];
                cx += w + gap;
            }
            cy + h
        }
        Extra::Themes => {
            let d = px(SWATCH, s);
            let gap = px(14.0, s);
            for (i, r) in l.items[step].iter_mut().take(THEMES.len()).enumerate() {
                *r = [x + i as i32 * (d + gap), y, d, d];
            }
            let caption = [x, y + d + px(8.0, s), inner, px(18.0, s)];
            l.caption[step] = caption;
            caption[1] + caption[3]
        }
    }
}

fn layout(s: f32) -> Layout {
    // room for the shadow
    let m = px(30.0, s);
    let pad = px(28.0, s);
    let card_w = px(CARD_WIDTH, s);
    let tile = [m + pad, m + pad, px(TILE, s), px(TILE, s)];
    let mut l = Layout {
        scale: s,
        w: card_w + 2 * m,
        h: 0,
        card: [m, m, card_w, 0],
        tile,
        text_y: tile[1] + tile[3] + px(22.0, s),
        pills: [m + card_w - pad, tile[1] + tile[3] / 2],
        skip: [0; 4],
        back: [0; 4],
        next: [0; 4],
        items: [[[0; 4]; MAX_ITEMS]; STEPS.len()],
        caption: [[0; 4]; STEPS.len()],
    };
    let bottom = (0..STEPS.len())
        .map(|i| place_items(i, &mut l, s))
        .max()
        .unwrap_or(l.text_y);
    let bh = px(38.0, s);
    let by = bottom + px(28.0, s);
    let bw = |t: &str| text_width(t, UI_FONT, px(BUTTON_SIZE, s), 600);
    // fits either label + its arrow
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

/// the dots as they sit for `step` (current one long), right to left from the anchor
fn pill_rects(step: usize, l: &Layout) -> [[f32; 4]; STEPS.len()] {
    let s = l.scale;
    let (h, gap) = (6.0 * s, 6.0 * s);
    let mut out = [[0.0; 4]; STEPS.len()];
    let mut x = l.pills[0] as f32;
    for i in (0..STEPS.len()).rev() {
        let w = if i == step { 26.0 } else { 8.0 } * s;
        x -= w;
        out[i] = [x, l.pills[1] as f32 - h / 2.0, w, h];
        x -= gap;
    }
    out
}

fn contains(r: &[i32; 4], x: i32, y: i32) -> bool {
    x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3]
}

thread_local! {
    /// for the wndproc
    static LAYOUT: Cell<Option<Layout>> = const { Cell::new(None) };
    /// finished or skipped, fading out
    static CLOSING: Cell<Option<Instant>> = const { Cell::new(None) };
    static ANIM: RefCell<Anim> = RefCell::new(Anim::default());
}

/// what's at x, y for `step`. 0 = nothing
fn part_in(l: &Layout, step: usize, x: i32, y: i32) -> u8 {
    if contains(&l.next, x, y) {
        return Part::Next as u8;
    }
    if step > 0 && contains(&l.back, x, y) {
        return Part::Back as u8;
    }
    if step + 1 < STEPS.len() && contains(&l.skip, x, y) {
        return Part::Skip as u8;
    }
    // dots are tiny, give them some room
    let grow = 5.0 * l.scale;
    for (i, r) in pill_rects(step, l).iter().enumerate() {
        let (fx, fy) = (x as f32, y as f32);
        if fx >= r[0] - grow / 2.0
            && fx < r[0] + r[2] + grow / 2.0
            && fy >= r[1] - grow
            && fy < r[1] + r[3] + grow
        {
            return PILL + i as u8;
        }
    }
    let n = item_count(STEPS[step].extra);
    (0..n)
        .find(|&i| contains(&l.items[step][i], x, y))
        .map_or(0, |i| ITEM + i as u8)
}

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
    part_in(&l, TOUR_STEP.load(Ordering::SeqCst), x, y)
}

pub(super) fn clicked(part: u8) {
    if CLOSING.with(|c| c.get()).is_some() {
        return;
    }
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
        p if (PILL..PILL + STEPS.len() as u8).contains(&p) => {
            TOUR_STEP.store((p - PILL) as usize, Ordering::SeqCst)
        }
        p if p >= ITEM => {
            let i = (p - ITEM) as usize;
            match STEPS[step].extra {
                Extra::Open => open_cinder(),
                Extra::Plugins => toggle_plugin(i),
                Extra::Themes => pick_theme(i),
                Extra::None => {}
            }
        }
        _ => {}
    }
}

/// up or still fading out
pub(super) fn wanted() -> bool {
    TOUR.load(Ordering::SeqCst) || CLOSING.with(|c| c.get()).is_some()
}

// drawing

impl Canvas {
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

    /// inside the edge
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

    fn ring(&mut self, centre: [f32; 2], radius: f32, width: f32, c: Rgba) {
        let reach = radius + width;
        let r = [
            centre[0] - reach,
            centre[1] - reach,
            2.0 * reach,
            2.0 * reach,
        ];
        let (x0, y0, x1, y1) = bbox(self, r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = ((x as f32 + 0.5 - centre[0]).powi(2)
                    + (y as f32 + 0.5 - centre[1]).powi(2))
                .sqrt();
                let cover = (width / 2.0 - (d - radius).abs() + 0.5).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.blend((y * self.w + x) as usize, c, cover);
                }
            }
        }
    }

    /// `src` (same size) moved `dx` right at `alpha`, only rows `rows`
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
                    d[i] = (s[i] as f32 * alpha + d[i] as f32 * (1.0 - a))
                        .round()
                        .min(255.0) as u8;
                }
            }
        }
    }
}

/// text drawn once: coverage of each pixel of `rect`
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

impl Canvas {
    /// rounded rect from `a` to `b`, left to right or top to bottom
    fn gradient(&mut self, r: [f32; 4], radius: f32, a: Rgba, b: Rgba, down: bool) {
        let (x0, y0, x1, y1) = bbox(self, r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let cover = (0.5 - sdf(r, radius, fx, fy)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    let t = if down {
                        (fy - r[1]) / r[3].max(1.0)
                    } else {
                        (fx - r[0]) / r[2].max(1.0)
                    };
                    self.blend((y * self.w + x) as usize, mix(a, b, t), cover);
                }
            }
        }
    }

    /// part of a circle from `start` turning `sweep` (turns)
    fn arc(&mut self, centre: [f32; 2], radius: f32, start: f32, sweep: f32, width: f32, c: Rgba) {
        let n = 24;
        let segs: Vec<[f32; 4]> = (0..n)
            .map(|i| {
                let a0 = std::f32::consts::TAU * (start + sweep * i as f32 / n as f32);
                let a1 = std::f32::consts::TAU * (start + sweep * (i + 1) as f32 / n as f32);
                [
                    centre[0] + radius * a0.cos(),
                    centre[1] + radius * a0.sin(),
                    centre[0] + radius * a1.cos(),
                    centre[1] + radius * a1.sin(),
                ]
            })
            .collect();
        self.strokes(&segs, width, c);
    }
}

/// tint and accent of each theme swatch
fn swatches() -> Vec<(Rgba, Rgba)> {
    let rgba = |v: u32| Rgba((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, 255);
    let discord = (hex(0x313338), hex(0x5865f2));
    THEMES
        .iter()
        .map(|(id, _)| {
            let palette = id
                .and_then(|id| crate::themes::load_spec(id).ok())
                .and_then(|s| s.palette);
            match palette {
                Some(p) => (
                    p.tint.map_or(discord.0, rgba),
                    p.accent.map_or(discord.1, rgba),
                ),
                None => discord,
            }
        })
        .collect()
}

/// drawn once per scale
struct Cache {
    scale: f32,
    colors: Colors,
    layout: Layout,
    base: Canvas,
    text: Vec<Option<(Canvas, std::ops::Range<i32>)>>,
    skip: Mask,
    back: Mask,
    next: Vec<Mask>,
    open: Mask,
    chips: Vec<Mask>,
    names: Vec<Mask>,
    applying: Vec<Mask>,
    swatches: Vec<(Rgba, Rgba)>,
}

impl Cache {
    fn new(scale: f32, colors: Colors) -> Cache {
        let s = scale;
        let l = layout(s);
        let mut base = Canvas::new(l.w, l.h);
        let card = to_f(l.card);
        let radius = 20.0 * s;
        base.shadow(
            [card[0], card[1] + 8.0 * s, card[2], card[3]],
            radius,
            28.0 * s,
            Rgba(0, 0, 0, 130),
        );
        base.gradient(card, radius, colors.top, colors.bg, true);
        base.glow(
            card,
            radius,
            [card[0] + card[2] * 0.15, card[1] - 40.0 * s],
            360.0 * s,
            fade(colors.hot, 0.26),
        );
        base.glow(
            card,
            radius,
            [card[0] + card[2], card[1] + card[3]],
            260.0 * s,
            fade(colors.brand, 0.12),
        );
        // flame strip along the top
        base.gradient(
            [card[0] + radius, card[1] + 1.0 * s, card[2] - 2.0 * radius, 2.5 * s],
            1.25 * s,
            colors.hot,
            colors.brand,
            false,
        );
        base.outline(
            card,
            radius,
            1.0 * s.max(1.0),
            fade(mix(colors.hot, WHITE, 0.3), 0.26),
        );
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
        let step_of = |e: Extra| STEPS.iter().position(|st| st.extra == e).unwrap_or(0);
        let open = {
            let r = l.items[step_of(Extra::Open)][0];
            let w = text_width(OPEN_LABEL, UI_FONT, bs, 600) + 2;
            let x = r[0] + (r[2] - w - px(18.0, s)) / 2;
            Mask::new(OPEN_LABEL, bs, 600, [x, r[1], w, r[3]], LEFT_LINE)
        };
        let cs = px(CHIP_SIZE, s);
        let chips = PLUGINS
            .iter()
            .enumerate()
            .map(|(i, (_, name))| {
                let r = l.items[step_of(Extra::Plugins)][i];
                let x = r[0] + px(CHIP_LEFT + CHIP_TRACK + CHIP_GAP, s);
                Mask::new(name, cs, 600, [x, r[1], r[0] + r[2] - x, r[3]], LEFT_LINE)
            })
            .collect();
        let caption = l.caption[step_of(Extra::Themes)];
        let names = THEMES
            .iter()
            .map(|(_, n)| Mask::new(n, cs, 600, caption, LEFT_LINE))
            .collect();
        let applying = THEMES
            .iter()
            .map(|(_, n)| Mask::new(&format!("Applying {n}\u{2026}"), cs, 600, caption, LEFT_LINE))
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
            open,
            chips,
            names,
            applying,
            swatches: swatches(),
        }
    }

    fn text(&mut self, step: usize) -> &(Canvas, std::ops::Range<i32>) {
        let (l, s, colors) = (self.layout, self.scale, self.colors);
        self.text[step].get_or_insert_with(|| {
            let [label, title, body] = text_rects(step, &l, s);
            let mut c = Canvas::new(l.w, l.h);
            let tag = format!("STEP {} OF {}", step + 1, STEPS.len());
            c.text_in(
                &tag,
                UI_FONT,
                px(LABEL_SIZE, s),
                700,
                label,
                LEFT_LINE,
                colors.light,
            );
            c.text_in(
                STEPS[step].title,
                UI_FONT,
                px(TITLE_SIZE, s),
                700,
                title,
                WRAPPED,
                WHITE,
            );
            c.text_in(
                STEPS[step].body,
                UI_FONT,
                px(BODY_SIZE, s),
                400,
                body,
                WRAPPED,
                BODY,
            );
            (c, label[1]..body[1] + body[3] + 2)
        })
    }
}

/// one frame's state of everything that moves
#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    step: usize,
    /// step being left, direction (1 fwd, -1 back), progress 0..1
    from: Option<(usize, f32, f32)>,
    pop: f32,
    /// None = no ring
    ring: Option<f32>,
    confetti: Option<f32>,
    /// hover 0..1 per part id, and the one pressed
    hover: [f32; PARTS],
    pressed: u8,
    plugins: [bool; 3],
    /// theme on now, and the one being applied + spinner turn
    theme: Option<usize>,
    busy: Option<(usize, f32)>,
}

#[cfg(test)]
impl Frame {
    fn still(step: usize) -> Frame {
        Frame {
            step,
            from: None,
            pop: 1.0,
            ring: None,
            confetti: None,
            hover: [0.0; PARTS],
            pressed: 0,
            plugins: [false; 3],
            theme: Some(0),
            busy: None,
        }
    }
}

/// the step's own controls at `alpha`
fn draw_items(out: &mut Canvas, cache: &Cache, f: &Frame, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let (s, colors, l) = (cache.scale, cache.colors, cache.layout);
    let a = |c: Rgba| fade(c, alpha);
    let hover = |i: usize| f.hover[ITEM as usize + i];
    let down = |i: usize| f.pressed == ITEM + i as u8;
    let line = 1.0 * s.max(1.0);
    match STEPS[f.step].extra {
        Extra::None => {}
        Extra::Open => {
            let r = to_f(l.items[f.step][0]);
            let h = hover(0);
            let rad = 10.0 * s;
            out.round_rect(r, rad, a(mix(colors.bg, colors.brand, 0.16 + 0.12 * h)));
            out.outline(r, rad, line, a(fade(colors.hot, 0.5 + 0.35 * h)));
            if down(0) {
                out.round_rect(r, rad, a(fade(BLACK, 0.18)));
            }
            cache.open.paint(out, 0, WHITE, alpha);
            // arrow out of the box
            let x = (cache.open.rect[0] + cache.open.rect[2]) as f32 + 8.0 * s + 1.5 * s * h;
            let y = r[1] + r[3] / 2.0 + 4.0 * s - 1.5 * s * h;
            out.strokes(
                &[
                    [x, y, x + 8.0 * s, y - 8.0 * s],
                    [x + 8.0 * s, y - 8.0 * s, x + 2.5 * s, y - 8.0 * s],
                    [x + 8.0 * s, y - 8.0 * s, x + 8.0 * s, y - 2.5 * s],
                ],
                1.8 * s,
                a(colors.light),
            );
        }
        Extra::Plugins => {
            for (i, mask) in cache.chips.iter().enumerate() {
                let r = to_f(l.items[f.step][i]);
                let (h, on) = (hover(i), f.plugins[i]);
                let rad = r[3] / 2.0;
                if on {
                    out.round_rect(r, rad, a(mix(colors.bg, colors.brand, 0.24 + 0.08 * h)));
                    out.outline(r, rad, line, a(fade(colors.hot, 0.75)));
                } else {
                    out.round_rect(r, rad, a(fade(WHITE, 0.04 + 0.05 * h)));
                    out.outline(r, rad, line, a(fade(WHITE, 0.14 + 0.12 * h)));
                }
                if down(i) {
                    out.round_rect(r, rad, a(fade(BLACK, 0.15)));
                }
                // little switch
                let track = [
                    r[0] + CHIP_LEFT * s,
                    r[1] + r[3] / 2.0 - 7.0 * s,
                    CHIP_TRACK * s,
                    14.0 * s,
                ];
                if on {
                    out.gradient(track, 7.0 * s, a(colors.hot), a(colors.brand), false);
                } else {
                    out.round_rect(track, 7.0 * s, a(fade(WHITE, 0.2)));
                }
                let kx = if on { track[0] + track[2] - 7.0 * s } else { track[0] + 7.0 * s };
                let k = 5.0 * s;
                out.round_rect(
                    [kx - k, track[1] + 7.0 * s - k, 2.0 * k, 2.0 * k],
                    k,
                    a(WHITE),
                );
                mask.paint(out, 0, if on { WHITE } else { mix(BODY, WHITE, h) }, alpha);
            }
        }
        Extra::Themes => {
            for (i, &(tint, accent)) in cache.swatches.iter().enumerate() {
                let r = to_f(l.items[f.step][i]);
                let c = [r[0] + r[2] / 2.0, r[1] + r[3] / 2.0];
                let rad = r[2] / 2.0;
                let h = hover(i);
                let grow = 1.5 * s * h;
                let disc = [r[0] - grow, r[1] - grow, r[2] + 2.0 * grow, r[3] + 2.0 * grow];
                out.round_rect(disc, rad + grow, a(tint));
                let dot = rad * 0.42;
                out.round_rect([c[0] - dot, c[1] - dot, 2.0 * dot, 2.0 * dot], dot, a(accent));
                out.outline(disc, rad + grow, line, a(fade(WHITE, 0.16)));
                if f.theme == Some(i) {
                    out.ring(c, rad + 5.0 * s, 2.0 * s, a(colors.hot));
                } else if h > 0.0 {
                    out.ring(c, rad + 5.0 * s, 1.5 * s, a(fade(WHITE, 0.3 * h)));
                }
                if let Some((b, turn)) = f.busy {
                    if b == i {
                        out.arc(c, rad + 5.0 * s, turn, 0.3, 2.4 * s, a(WHITE));
                    }
                }
            }
            // name of the one pointed at, or the one on
            let pointed = (0..THEMES.len()).find(|&i| f.hover[ITEM as usize + i] > 0.5);
            match (f.busy, pointed.or(f.theme)) {
                (Some((b, _)), _) => cache.applying[b].paint(out, 0, colors.light, alpha),
                (None, Some(i)) => {
                    let c = if Some(i) == f.theme && pointed.is_none_or(|p| p == i) {
                        WHITE
                    } else {
                        BODY
                    };
                    cache.names[i].paint(out, 0, c, alpha)
                }
                (None, None) => {}
            }
        }
    }
}

fn draw(cache: &mut Cache, f: &Frame) -> Canvas {
    let (s, colors, l) = (cache.scale, cache.colors, cache.layout);
    let mut out = cache.base.clone();

    // old step slides out as the new one slides in
    let slide = 26.0 * s;
    let items_alpha = match f.from {
        Some((from, dir, t)) if t < 1.0 => {
            // out first then in, overlapping a little
            let gone = ease_out_cubic(t / 0.42);
            if gone < 1.0 {
                let (c, rows) = cache.text(from);
                let (c, rows) = (c.clone(), rows.clone());
                out.over(&c, (-dir * slide * gone) as i32, 1.0 - gone, rows);
            }
            let e = ease_out_cubic((t - 0.3) / 0.7);
            let (c, rows) = cache.text(f.step);
            out.over(c, (dir * slide * (1.0 - e)) as i32, e, rows.clone());
            e
        }
        _ => {
            let (c, rows) = cache.text(f.step);
            out.over(c, 0, 1.0, rows.clone());
            1.0
        }
    };
    draw_items(&mut out, cache, f, items_alpha);

    let tile = to_f(l.tile);
    let centre = [tile[0] + tile[2] / 2.0, tile[1] + tile[3] / 2.0];
    if let Some(t) = f.ring {
        let e = ease_out_cubic(t);
        let r = tile[2] * (0.55 + 0.45 * e);
        out.ring(centre, r, 2.0 * s, fade(colors.light, 0.55 * (1.0 - t)));
    }
    let radius = 16.0 * s;
    out.gradient(tile, radius, colors.hot, colors.brand, true);
    out.glow(
        tile,
        radius,
        [centre[0], tile[1]],
        tile[3] * 1.1,
        fade(WHITE, 0.22),
    );
    out.outline(tile, radius, 1.0 * s.max(1.0), fade(WHITE, 0.28));
    let k = 0.55 + 0.45 * ease_out_back(f.pop);
    icon(
        &mut out,
        STEPS[f.step].icon,
        centre,
        tile[2] * 0.5 * k,
        s,
        fade(WHITE, f.pop.min(1.0)),
    );

    if let Some(t) = f.confetti {
        confetti(&mut out, centre, t, s, &colors);
    }

    // one dot per step, the current one long, clickable
    let t = f.from.map_or(1.0, |(_, _, t)| ease_out_cubic(t));
    let now = pill_rects(f.step, &l);
    let was = f.from.map(|(from, _, _)| pill_rects(from, &l));
    for i in 0..STEPS.len() {
        let r = match was {
            Some(w) => {
                let m = |a: f32, b: f32| a + (b - a) * t;
                [m(w[i][0], now[i][0]), now[i][1], m(w[i][2], now[i][2]), now[i][3]]
            }
            None => now[i],
        };
        let h = f.hover[PILL as usize + i];
        let rad = r[3] / 2.0;
        if i == f.step {
            out.gradient(r, rad, colors.hot, colors.brand, false);
        } else if i < f.step {
            out.round_rect(r, rad, mix(fade(colors.brand, 0.85), colors.light, h));
        } else {
            out.round_rect(r, rad, fade(WHITE, 0.16 + 0.3 * h));
        }
    }

    let r = 10.0 * s;
    let (skip_h, back_h, next_h) = (f.hover[1], f.hover[2], f.hover[3]);
    if f.step + 1 < STEPS.len() {
        cache
            .skip
            .paint(&mut out, 0, mix(QUIET, WHITE, skip_h * 0.85), 1.0);
    }
    if f.step > 0 {
        let b = to_f(l.back);
        out.round_rect(b, r, fade(WHITE, 0.05 + 0.07 * back_h));
        out.outline(b, r, 1.0 * s.max(1.0), fade(WHITE, 0.14 + 0.12 * back_h));
        cache.back.paint(&mut out, 0, WHITE, 1.0);
    }
    let n = to_f(l.next);
    // soft glow under it on hover
    if next_h > 0.0 {
        out.shadow(n, r, 12.0 * s, fade(colors.brand, 0.4 * next_h));
    }
    let (from, to) = if f.pressed == Part::Next as u8 {
        (mix(colors.hot, BLACK, 0.14), mix(colors.brand, BLACK, 0.14))
    } else {
        (
            mix(colors.hot, WHITE, 0.12 * next_h),
            mix(colors.brand, WHITE, 0.12 * next_h),
        )
    };
    out.gradient(n, r, from, to, false);
    let last = f.step + 1 >= STEPS.len();
    let mask = &cache.next[last as usize];
    mask.paint(&mut out, 0, WHITE, 1.0);
    // arrow after the label (check on the last step), nudged on hover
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

/// circle as segments on the icon grid
fn circle(cx: f32, cy: f32, r: f32, n: usize) -> Vec<[f32; 4]> {
    (0..n)
        .map(|i| {
            let a0 = std::f32::consts::TAU * i as f32 / n as f32;
            let a1 = std::f32::consts::TAU * (i + 1) as f32 / n as f32;
            [
                cx + r * a0.cos(),
                cy + r * a0.sin(),
                cx + r * a1.cos(),
                cy + r * a1.sin(),
            ]
        })
        .collect()
}

fn polyline(pts: &[(f32, f32)]) -> Vec<[f32; 4]> {
    pts.windows(2)
        .map(|w| [w[0].0, w[0].1, w[1].0, w[1].1])
        .collect()
}

/// 24-unit grid, centred on `centre`, `size` across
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
            dots.extend([
                (8.0, 9.5, 1.6),
                (12.0, 6.8, 1.6),
                (16.0, 9.5, 1.6),
                (15.5, 15.5, 2.3),
            ]);
            circle(12.0, 12.0, 9.5, 32)
        }
        Icon::Bell => {
            // bell with a check (read all's icon)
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

/// last step confetti
fn confetti(c: &mut Canvas, centre: [f32; 2], t: f32, s: f32, colors: &Colors) {
    let e = ease_out_cubic(t);
    let alpha = (1.0 - t).powf(1.4);
    let palette = [colors.light, WHITE, colors.hot, colors.brand, hex(0xf0b232)];
    for i in 0..22 {
        let a = std::f32::consts::TAU * (i as f32 / 22.0) + (i % 3) as f32 * 0.21;
        let reach = (46.0 + 30.0 * ((i * 7 % 5) as f32 / 4.0)) * s;
        // a little gravity as they slow down
        let x = centre[0] + a.cos() * reach * e;
        let y = centre[1] + a.sin() * reach * e + 22.0 * s * t * t;
        let r = (2.2 + (i % 3) as f32 * 0.8) * s * (1.0 - 0.4 * t);
        c.round_rect(
            [x - r, y - r, 2.0 * r, 2.0 * r],
            r,
            fade(palette[i % palette.len()], alpha),
        );
    }
}

// frames

#[derive(Default)]
struct Anim {
    shown: Option<Instant>,
    step: usize,
    change: Option<(usize, f32, Instant)>,
    confetti: Option<Instant>,
    hover: Option<[f32; PARTS]>,
    last: Option<Instant>,
    cache: Option<Cache>,
    /// skip redrawing the same frame
    drawn: Option<(Frame, [i32; 2], u8)>,
}

/// shows from the start next time
pub(super) fn reset() {
    CLOSING.with(|c| c.set(None));
    LAYOUT.with(|c| c.set(None));
    ANIM.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            // keep the cached drawing
            let cache = a.cache.take();
            *a = Anim {
                cache,
                ..Anim::default()
            };
        }
    });
}

pub(super) fn frame(discord: HWND, origin: POINT, client: RECT, up_for: Duration) {
    let tour = TOUR.load(Ordering::SeqCst);
    let closing = CLOSING.with(|c| c.get());
    if tour && closing.is_some() {
        // shown again while fading out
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
    if closing.is_none() && LAYOUT.with(|c| c.get()).is_some() {
        keys(discord);
    }
    let scale = (unsafe { GetDpiForWindow(discord) } as f32 / 96.0).max(1.0);
    let now = Instant::now();
    let plugins = plugins_on(now);
    let theme = theme_now();
    let busy = THEME_BUSY.load(Ordering::SeqCst).checked_sub(1);
    let shown = ANIM.with(|a| {
        let Ok(mut a) = a.try_borrow_mut() else {
            return None;
        };
        let a = &mut *a;
        if a.shown.is_none() {
            if a.cache.as_ref().is_none_or(|c| c.scale != scale) {
                a.cache = Some(Cache::new(scale, Colors::CINDER));
            }
            a.shown = Some(now);
            a.step = TOUR_STEP.load(Ordering::SeqCst).min(STEPS.len() - 1);
            a.change = None;
            a.confetti = None;
            a.hover = None;
            a.drawn = None;
        } else if a.cache.as_ref().is_some_and(|c| c.scale != scale) {
            a.cache = Some(Cache::new(scale, Colors::CINDER));
            a.drawn = None;
        }
        let l = a.cache.as_ref()?.layout;
        if l.w > client.right || l.h > client.bottom {
            return None;
        }
        LAYOUT.with(|c| c.set(Some(l)));

        let step = TOUR_STEP.load(Ordering::SeqCst).min(STEPS.len() - 1);
        if step != a.step {
            let dir = if step > a.step { 1.0 } else { -1.0 };
            a.change = Some((a.step, dir, now));
            if step + 1 == STEPS.len() {
                a.confetti = Some(now);
            }
            a.step = step;
        }
        // eased hover
        let dt = a.last.map_or(0.0, |t| since(t, now)).min(0.1);
        a.last = Some(now);
        let over = CARD_HOVER.with(|h| h.get()) as usize;
        let hover = a.hover.get_or_insert([0.0; PARTS]);
        let mut moving = false;
        for (i, h) in hover.iter_mut().enumerate() {
            let target = if over == i && i != 0 { 1.0 } else { 0.0 };
            let step = dt / HOVER;
            *h = if *h < target {
                (*h + step).min(target)
            } else {
                (*h - step).max(target)
            };
            moving |= *h != target;
        }
        let hover = *hover;

        let appear = since(a.shown.unwrap_or(now), now) / APPEAR;
        let change = a
            .change
            .map(|(from, dir, t)| (from, dir, since(t, now) / CHANGE));
        let pop = change.map_or(appear, |c| c.2).min(1.0);
        let ring_t = change.map_or(appear * APPEAR, |c| c.2 * CHANGE) / RING;
        let confetti = a
            .confetti
            .map(|t| since(t, now) / CONFETTI)
            .filter(|t| *t < 1.0);
        // spinner turns about once a second, in steps so frames still repeat when idle
        let turn = (since(a.shown.unwrap_or(now), now) * 1.2).fract();
        let f = Frame {
            step,
            from: change.filter(|c| c.2 < 1.0),
            pop,
            ring: (ring_t < 1.0).then_some(ring_t),
            confetti,
            hover,
            pressed: CARD_DOWN.with(|d| d.get()),
            plugins,
            theme,
            busy: busy.map(|b| (b, (turn * 48.0).round() / 48.0)),
        };

        // fade + slide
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
        // doesn't fit or the state is busy, not now
        None => hide(CARD),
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
                assert!(
                    body[1] + body[3] < l.next[1],
                    "step {step}: text runs into the buttons"
                );
                for i in 0..item_count(STEPS[step].extra) {
                    let r = l.items[step][i];
                    assert!(inside(&r) && r[2] > 0, "step {step} item {i}: {r:?}");
                    assert!(r[1] > body[1] + body[3], "step {step}: item over the text");
                    assert!(r[1] + r[3] < l.next[1], "step {step}: item over the buttons");
                }
            }
        }
    }

    #[test]
    fn every_part_is_found_where_it_is_drawn() {
        let l = layout(1.0);
        let mid = |r: [i32; 4]| (r[0] + r[2] / 2, r[1] + r[3] / 2);
        for step in 0..STEPS.len() {
            let (x, y) = mid(l.next);
            assert_eq!(part_in(&l, step, x, y), Part::Next as u8);
            for (i, r) in pill_rects(step, &l).iter().enumerate() {
                let (x, y) = ((r[0] + r[2] / 2.0) as i32, (r[1] + r[3] / 2.0) as i32);
                assert_eq!(part_in(&l, step, x, y), PILL + i as u8, "step {step} dot {i}");
            }
            for i in 0..item_count(STEPS[step].extra) {
                let (x, y) = mid(l.items[step][i]);
                assert_eq!(part_in(&l, step, x, y), ITEM + i as u8, "step {step} item {i}");
            }
        }
        assert_eq!(part_in(&l, 0, 0, 0), 0);
        assert!(PILL as usize + STEPS.len() <= ITEM as usize);
        assert!(ITEM as usize + MAX_ITEMS <= PARTS);
    }

    #[test]
    fn the_tour_offers_real_plugins_and_themes() {
        for (id, name) in PLUGINS {
            assert!(!id.is_empty() && !name.is_empty());
        }
        for (id, _) in THEMES.iter().skip(1) {
            assert!(crate::themes::load_spec(id.unwrap()).is_ok(), "{id:?}");
        }
        assert_eq!(THEMES[0].0, None);
        let sw = swatches();
        assert_eq!(sw.len(), THEMES.len());
        assert_ne!(sw[1], sw[0], "ember has its own colours");
    }

    #[test]
    fn the_easings_start_at_zero_and_end_at_one() {
        for e in [ease_out_cubic, ease_out_back] {
            assert!(e(0.0).abs() < 1e-5 && (e(1.0) - 1.0).abs() < 1e-5);
        }
        // the pop overshoots then settles
        assert!((0..100).any(|i| ease_out_back(i as f32 / 100.0) > 1.0));
    }

    #[test]
    fn a_frame_draws_and_fades_the_old_step_out() {
        let mut cache = Cache::new(1.0, Colors::CINDER);
        let still = Frame::still(1);
        let a = draw(&mut cache, &still);
        let moving = draw(
            &mut cache,
            &Frame {
                from: Some((0, 1.0, 0.3)),
                ..still
            },
        );
        assert_eq!((a.w, a.h), (cache.layout.w, cache.layout.h));
        // middle opaque, window corner clear
        let mid = (a.h / 2 * a.w + a.w / 2) as usize;
        assert_eq!(a.px[mid][3], 255);
        assert_eq!(a.px[0][3], 0);
        assert_ne!(a.px, moving.px);
        // switching a plugin on shows
        let off = draw(&mut cache, &Frame::still(2));
        let on = draw(
            &mut cache,
            &Frame {
                plugins: [true, false, false],
                ..Frame::still(2)
            },
        );
        assert_ne!(off.px, on.px);
    }

    /// writes the card at a few moments to CINDER_CARD_PREVIEW (bmp)
    #[test]
    #[ignore = "writes a picture; set CINDER_CARD_PREVIEW"]
    fn card_preview() {
        let Some(out) = std::env::var_os("CINDER_CARD_PREVIEW") else {
            return;
        };
        let mut cache = Cache::new(1.0, Colors::CINDER);
        let mut hover_next = [0.0; PARTS];
        hover_next[Part::Next as usize] = 1.0;
        let mut hover_swatch = [0.0; PARTS];
        hover_swatch[ITEM as usize + 2] = 1.0;
        let frames = [
            Frame::still(0),
            Frame {
                hover: hover_next,
                ..Frame::still(1)
            },
            Frame {
                plugins: [true, false, true],
                ..Frame::still(2)
            },
            Frame {
                theme: Some(1),
                hover: hover_swatch,
                ..Frame::still(3)
            },
            Frame {
                theme: Some(1),
                busy: Some((4, 0.2)),
                ..Frame::still(3)
            },
            Frame {
                from: Some((4, 1.0, 0.6)),
                pop: 0.6,
                confetti: Some(0.3),
                ring: Some(0.4),
                ..Frame::still(5)
            },
        ];
        let cards: Vec<Canvas> = frames.iter().map(|f| draw(&mut cache, f)).collect();
        let (cw, ch) = (cards[0].w as usize, cards[0].h as usize);
        let cols = 2;
        let rows = cards.len().div_ceil(cols);
        let (w, h) = (cw * cols, ch * rows);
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
                let c = &cards[(y / ch) * cols + x / cw];
                let p = c.px[(y % ch) * cw + x % cw];
                let a = p[3] as f32 / 255.0;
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
