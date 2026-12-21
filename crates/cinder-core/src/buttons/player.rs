//! the spotify player: how it looks and what the mouse does on it

use super::{hex, text_width, Canvas, Rgba, CENTRED, LINE, UI_FONT, WHITE};
use super::{Command, Repeat, Track, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER};
use crate::spotify::{Cover, COVER};
use crate::ui::style;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// logical heights: folded to the seek bar, just the song, and all of it
pub(super) const TINY: f32 = 28.0;
pub(super) const LOW: f32 = 68.0;
pub(super) const HIGH: f32 = 124.0;

/// the panel's round corners. it goes this far down around them, so it's one card with it
pub(super) const FOOT: f32 = 8.0;

const PAD: f32 = 10.0;
const ART: f32 = 48.0;
const ARROW: f32 = 20.0;
const SPOTIFY: Rgba = hex(0x1db954);
/// spotify takes a moment to say it's somewhere else in the song
const SEEK_SETTLES: Duration = Duration::from_millis(900);

// segoe's icons
const SHUFFLE: &str = "\u{E8B1}";
const PREVIOUS: &str = "\u{E892}";
const PLAY: &str = "\u{E768}";
const PAUSE: &str = "\u{E769}";
const NEXT: &str = "\u{E893}";
const REPEAT_ALL: &str = "\u{E8EE}";
const REPEAT_ONE: &str = "\u{E8ED}";
const FOLD: &str = "\u{E70D}";
const UNFOLD: &str = "\u{E70E}";
const NOTE: &str = "\u{E8D6}";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Zone {
    /// the arrow
    Fold,
    Song,
    Seek,
    Shuffle,
    Previous,
    Play,
    Next,
    Repeat,
}

const BUTTONS: [Zone; 5] = [
    Zone::Shuffle,
    Zone::Previous,
    Zone::Play,
    Zone::Next,
    Zone::Repeat,
];

#[derive(Clone, PartialEq, Debug)]
struct Colours {
    back: Rgba,
    text: Rgba,
    muted: Rgba,
}

#[derive(Clone, PartialEq, Debug)]
pub(super) struct Look {
    title: String,
    artist: String,
    album: String,
    cover: Option<u64>,
    playing: bool,
    can_next: bool,
    can_previous: bool,
    can_seek: bool,
    shuffle: Option<bool>,
    repeat: Option<Repeat>,
    at: String,
    length: String,
    /// pixels of the seek bar
    fill: i32,
    hover: Option<Zone>,
    pressed: Option<Zone>,
    colours: Colours,
}

#[derive(Clone, Copy)]
struct Drag {
    /// 0..=1 of the song
    at: f32,
    /// let go there, spotify was told
    done: Option<Instant>,
}

thread_local! {
    static HOVER: Cell<Option<Zone>> = const { Cell::new(None) };
    static PRESS: Cell<Option<Zone>> = const { Cell::new(None) };
    static DRAG: Cell<Option<Drag>> = const { Cell::new(None) };
    /// what's drawn: size, scale, song
    static DRAWN: RefCell<Option<(i32, i32, f32, Track)>> = const { RefCell::new(None) };
}

// where things are, pixels

fn rect(x: f32, y: f32, w: f32, h: f32, s: f32) -> [i32; 4] {
    super::anchors::px([x, y, w, h], s)
}

/// none = not there at this height
fn zone_rect(z: Zone, w: i32, h: i32, s: f32) -> Option<[i32; 4]> {
    let wide = w as f32 / s;
    let high = h as f32 / s - FOOT;
    let (tiny, open) = (high < TINY + 1.0, high > LOW + 1.0);
    match z {
        Zone::Fold if tiny => Some(rect(wide - 28.0, 4.0, ARROW, ARROW, s)),
        Zone::Fold => Some(rect(wide - 28.0, 8.0, ARROW, ARROW, s)),
        // the arrow is next to it
        Zone::Seek if tiny => Some(rect(PAD + 38.0, 6.0, wide - 2.0 * PAD - 98.0, 16.0, s)),
        Zone::Song if tiny => None,
        Zone::Song => Some(rect(PAD, PAD, wide - 2.0 * PAD - ARROW - 2.0, ART, s)),
        _ if !open => None,
        // taller than the bar so it's easy to hit
        Zone::Seek => Some(rect(PAD + 38.0, 64.0, wide - 2.0 * PAD - 76.0, 16.0, s)),
        _ => {
            const SIDE: f32 = 30.0;
            const GAP: f32 = 8.0;
            let i = BUTTONS.iter().position(|b| *b == z)? as f32;
            let left = (wide - 5.0 * SIDE - 4.0 * GAP) / 2.0;
            Some(rect(left + i * (SIDE + GAP), 85.0, SIDE, SIDE, s))
        }
    }
}

fn works(z: Zone, t: &Track) -> bool {
    match z {
        Zone::Fold | Zone::Song | Zone::Play => true,
        Zone::Seek => t.can_seek && !t.length.is_zero(),
        Zone::Shuffle => t.shuffle.is_some(),
        Zone::Previous => t.can_previous,
        Zone::Next => t.can_next,
        Zone::Repeat => t.repeat.is_some(),
    }
}

fn zone_at(p: [i32; 2], w: i32, h: i32, s: f32, t: &Track) -> Option<Zone> {
    [Zone::Fold, Zone::Song, Zone::Seek]
        .into_iter()
        .chain(BUTTONS)
        .find(|&z| {
            zone_rect(z, w, h, s).is_some_and(|r| {
                p[0] >= r[0] && p[1] >= r[1] && p[0] < r[0] + r[2] && p[1] < r[1] + r[3]
            })
        })
        .filter(|&z| works(z, t))
}

fn along(x: i32, w: i32, h: i32, s: f32) -> f32 {
    zone_rect(Zone::Seek, w, h, s).map_or(0.0, |r| {
        ((x - r[0]) as f32 / r[2].max(1) as f32).clamp(0.0, 1.0)
    })
}

// the mouse

fn drawn<R>(f: impl FnOnce(i32, i32, f32, &Track) -> R) -> Option<R> {
    DRAWN.with(|d| d.borrow().as_ref().map(|(w, h, s, t)| f(*w, *h, *s, t)))
}

pub(super) fn hovered() -> Option<Zone> {
    HOVER.with(Cell::get)
}

/// true = it's on something else now
pub(super) fn moved(p: [i32; 2]) -> bool {
    if DRAG.with(Cell::get).is_some_and(|d| d.done.is_none()) {
        if let Some(at) = drawn(|w, h, s, _| along(p[0], w, h, s)) {
            DRAG.with(|d| d.set(Some(Drag { at, done: None })));
        }
        return false;
    }
    let z = drawn(|w, h, s, t| zone_at(p, w, h, s, t)).flatten();
    HOVER.with(|c| c.replace(z)) != z
}

pub(super) fn pressed(p: [i32; 2]) {
    moved(p);
    let z = hovered();
    PRESS.with(|c| c.set(z));
    if z == Some(Zone::Seek) {
        if let Some(at) = drawn(|w, h, s, _| along(p[0], w, h, s)) {
            DRAG.with(|d| d.set(Some(Drag { at, done: None })));
        }
    }
}

pub(super) fn released(p: [i32; 2]) {
    let was = PRESS.with(Cell::take);
    if let Some(d) = DRAG.with(Cell::get).filter(|d| d.done.is_none()) {
        let done = Some(Instant::now());
        DRAG.with(|c| c.set(Some(Drag { done, ..d })));
        if let Some(to) = drawn(|_, _, _, t| t.length.mul_f32(d.at)) {
            crate::spotify::send(Command::Seek(to));
        }
        moved(p);
        return;
    }
    moved(p);
    let Some(z) = was.filter(|_| was == hovered()) else {
        return;
    };
    if z == Zone::Fold {
        crate::spotify::set_folded(!crate::spotify::folded());
        HOVER.with(|c| c.set(None));
        return;
    }
    let command = drawn(|_, _, _, t| match z {
        Zone::Play => Some(Command::PlayPause),
        Zone::Next => Some(Command::Next),
        Zone::Previous => Some(Command::Previous),
        Zone::Shuffle => t.shuffle.map(|on| Command::Shuffle(!on)),
        Zone::Repeat => t.repeat.map(|r| Command::Repeat(r.next())),
        Zone::Fold | Zone::Song | Zone::Seek => None,
    });
    match command.flatten() {
        Some(c) => crate::spotify::send(c),
        None => crate::spotify::open_app(),
    }
}

/// something else took the mouse halfway
pub(super) fn let_go() {
    PRESS.with(|c| c.set(None));
    if DRAG.with(Cell::get).is_some_and(|d| d.done.is_none()) {
        DRAG.with(|c| c.set(None));
    }
}

/// text and what it's about, in the player's pixels
pub(super) fn tip() -> Option<(&'static str, [i32; 4])> {
    let z = hovered()?;
    drawn(|w, h, s, t| {
        let text = match z {
            Zone::Fold if zone_rect(Zone::Song, w, h, s).is_some() => "Make it smaller",
            Zone::Fold => "Show the whole player",
            Zone::Song => "Open Spotify",
            Zone::Seek => return None,
            Zone::Shuffle if t.shuffle == Some(true) => "Shuffle: on",
            Zone::Shuffle => "Shuffle: off",
            Zone::Previous => "Previous",
            Zone::Play if t.playing => "Pause",
            Zone::Play => "Play",
            Zone::Next => "Next",
            Zone::Repeat => match t.repeat {
                Some(Repeat::All) => "Repeat: on",
                Some(Repeat::One) => "Repeat: this song",
                _ => "Repeat: off",
            },
        };
        Some((text, zone_rect(z, w, h, s)?))
    })
    .flatten()
}

// drawing

fn rgba(c: eframe::egui::Color32) -> Rgba {
    Rgba(c.r(), c.g(), c.b(), 255)
}

/// discord's panel colour, over the sidebar's if it's see-through
fn colours() -> Colours {
    thread_local!(static KNOWN: RefCell<Option<(u64, Colours)>> = const { RefCell::new(None) });
    let generation = style::refresh();
    KNOWN.with(|k| {
        let mut k = k.borrow_mut();
        if let Some((_, c)) = k.as_ref().filter(|(g, _)| *g == generation) {
            return c.clone();
        }
        let panel = crate::themes::current_colors(&["panel-bg"])
            .and_then(|v| v[0])
            .map(|v| {
                let [r, g, b, a] = v.to_be_bytes();
                let under = style::sidebar();
                let mix = |c: u8, u: u8| {
                    ((c as u32 * a as u32 + u as u32 * (255 - a as u32)) / 255) as u8
                };
                Rgba(mix(r, under.r()), mix(g, under.g()), mix(b, under.b()), 255)
            });
        let c = Colours {
            back: panel.unwrap_or_else(|| rgba(style::card_bg())),
            text: rgba(style::text()),
            muted: rgba(style::text_muted()),
        };
        *k = Some((generation, c.clone()));
        c
    })
}

fn position(t: &Track) -> Duration {
    let drag = DRAG.with(|c| {
        let d = c.get();
        if d.is_some_and(|d| d.done.is_some_and(|at| at.elapsed() > SEEK_SETTLES)) {
            c.set(None);
        }
        c.get()
    });
    drag.map_or_else(|| t.position(), |d| t.length.mul_f32(d.at))
}

pub(super) fn look(t: &Track, w: i32, h: i32, s: f32) -> Look {
    DRAWN.with(|d| *d.borrow_mut() = Some((w, h, s, t.clone())));
    let at = position(t);
    let bar = zone_rect(Zone::Seek, w, h, s);
    let part = if t.length.is_zero() {
        0.0
    } else {
        at.as_secs_f32() / t.length.as_secs_f32()
    };
    let open = bar.is_some();
    // none of it changes the picture while it's not on it
    let clock = |d: Duration| {
        if open && !t.length.is_zero() {
            crate::voice::clock(d)
        } else {
            String::new()
        }
    };
    let over =
        super::flag(&super::HOVERED, super::PLAYER) || super::flag(&super::PRESSED, super::PLAYER);
    Look {
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        cover: t.cover.as_ref().map(|c| c.id),
        playing: t.playing,
        can_next: t.can_next,
        can_previous: t.can_previous,
        can_seek: t.can_seek,
        shuffle: t.shuffle,
        repeat: t.repeat,
        at: clock(at),
        length: clock(t.length),
        fill: bar.map_or(0, |r| (r[2] as f32 * part.clamp(0.0, 1.0)).round() as i32),
        hover: hovered().filter(|_| over),
        pressed: PRESS.with(Cell::get),
        colours: colours(),
    }
}

fn faded(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

fn draw_cover(c: &mut Canvas, cover: &Cover, r: [f32; 4], radius: f32) {
    if cover.px.len() != COVER * COVER {
        return;
    }
    let (x0, y0, x1, y1) = super::bbox(c, r, 1.0);
    for y in y0..y1 {
        for x in x0..x1 {
            let d = super::sdf(r, radius, x as f32 + 0.5, y as f32 + 0.5);
            let inside = (0.5 - d).clamp(0.0, 1.0);
            if inside <= 0.0 {
                continue;
            }
            // 3x3 samples of what the pixel covers
            let mut sum = [0u32; 3];
            for i in 0..9 {
                let at = |p: i32, k: i32, from: f32, size: f32| {
                    let v = (p as f32 + (k as f32 + 0.5) / 3.0 - from) / size;
                    ((v * COVER as f32) as usize).min(COVER - 1)
                };
                let (sx, sy) = (at(x, i % 3, r[0], r[2]), at(y, i / 3, r[1], r[3]));
                let p = cover.px[sy * COVER + sx];
                (0..3).for_each(|k| sum[k] += p[k] as u32);
            }
            let [r, g, b] = sum.map(|v| (v / 9) as u8);
            c.blend((y * c.w + x) as usize, Rgba(r, g, b, 255), inside);
        }
    }
}

/// cover, title, artist and album
fn draw_song(c: &mut Canvas, p: &Look, cover: Option<&Cover>, s: f32) {
    let px = |v: f32| (v * s).round() as i32;
    let line = s.round().max(1.0);
    let Colours { text, muted, .. } = p.colours;
    let art = rect(PAD, PAD, ART, ART, s).map(|v| v as f32);
    match cover {
        Some(v) => draw_cover(c, v, art, 6.0 * s),
        None => {
            c.round_rect(art, 6.0 * s, faded(text, 20));
            let r = art.map(|v| v as i32);
            c.text_in(NOTE, super::icon_font(), px(20.0), 400, r, CENTRED, muted);
        }
    }

    let x = PAD + ART + 10.0;
    let wide = c.w as f32 / s - x - PAD - ARROW;
    let mut rows = vec![(p.title.clone(), 14.0, 600, text)];
    for (word, v) in [("by", &p.artist), ("on", &p.album)] {
        // a single is its own album
        if !v.is_empty() && !(word == "on" && *v == p.title) {
            rows.push((format!("{word} {v}"), 12.0, 400, muted));
        }
    }
    let line_h = |size: f32| if size > 13.0 { 20.0 } else { 15.0 };
    let all: f32 = rows.iter().map(|r| line_h(r.1)).sum();
    let mut y = PAD + (ART - all) / 2.0;
    for (i, (t, size, weight, ink)) in rows.into_iter().enumerate() {
        let r = rect(x, y, wide, line_h(size), s);
        c.text_in(&t, UI_FONT, px(size), weight, r, LINE, ink);
        if i == 0 && p.hover == Some(Zone::Song) {
            let tw = text_width(&t, UI_FONT, px(size), weight).min(r[2]);
            let under = [r[0] as f32, (r[1] + r[3]) as f32 - line, tw as f32, line];
            c.round_rect(under, 0.0, ink);
        }
        y += line_h(size);
    }
}

pub(super) fn draw(l: &super::Look, cover: Option<&Cover>) -> Canvas {
    let mut c = Canvas::new(l.w, l.h);
    let Some(p) = &l.player else { return c };
    let s = f32::from_bits(l.scale_bits);
    let px = |v: f32| (v * s).round() as i32;
    let (w, h) = (l.w as f32, l.h as f32);
    let Colours { back, text, muted } = p.colours;
    let round = FOOT * s;
    // no bottom edge, the panel is there
    c.round_rect([0.0, 0.0, w, h + 2.0 * round], round, faded(text, 24));
    let line = s.round().max(1.0);
    let inner = [line, line, w - 2.0 * line, h + 2.0 * round];
    c.cut_round_rect(inner, round - line);
    c.round_rect(inner, round - line, back);
    c.cut_round_rect([0.0, h - round, w, 4.0 * round], round);

    let whole = zone_rect(Zone::Song, l.w, l.h, s).is_some();
    if let Some(r) = zone_rect(Zone::Fold, l.w, l.h, s) {
        let over = p.hover == Some(Zone::Fold);
        if over {
            c.round_rect(r.map(|v| v as f32), 4.0 * s, faded(text, 24));
        }
        let icon = if whole { FOLD } else { UNFOLD };
        let ink = if over { text } else { muted };
        c.text_in(icon, super::icon_font(), px(10.0), 400, r, CENTRED, ink);
    }
    if whole {
        draw_song(&mut c, p, cover, s);
    }

    let Some(seek) = zone_rect(Zone::Seek, l.w, l.h, s) else {
        return c;
    };
    let on_bar = p.can_seek && [p.hover, p.pressed].contains(&Some(Zone::Seek));
    let thick = 4.0 * s;
    let mid = seek[1] as f32 + seek[3] as f32 / 2.0;
    let bar = [seek[0] as f32, mid - thick / 2.0, seek[2] as f32, thick];
    c.round_rect(bar, thick / 2.0, faded(text, 40));
    let fill = p.fill as f32;
    if fill > 0.0 {
        let part = [bar[0], bar[1], fill.max(thick), thick];
        c.round_rect(part, thick / 2.0, if on_bar { SPOTIFY } else { text });
    }
    if on_bar {
        let d = 12.0 * s;
        c.round_rect(
            [bar[0] + fill - d / 2.0, mid - d / 2.0, d, d],
            d / 2.0,
            WHITE,
        );
    }
    const RIGHT: u32 = DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
    let small = px(11.0);
    let (pad, times) = (px(PAD), px(44.0));
    let left = [pad, seek[1], times, seek[3]];
    c.text_in(&p.at, UI_FONT, small, 400, left, LINE, muted);
    let end = [
        seek[0] + seek[2] + px(38.0) - times,
        seek[1],
        times,
        seek[3],
    ];
    c.text_in(&p.length, UI_FONT, small, 400, end, RIGHT, muted);

    for z in BUTTONS {
        let Some(r) = zone_rect(z, l.w, l.h, s) else {
            continue;
        };
        let (icon, works, lit) = match z {
            Zone::Shuffle => (SHUFFLE, p.shuffle.is_some(), p.shuffle == Some(true)),
            Zone::Previous => (PREVIOUS, p.can_previous, false),
            Zone::Next => (NEXT, p.can_next, false),
            Zone::Repeat => match p.repeat {
                Some(Repeat::One) => (REPEAT_ONE, true, true),
                v => (REPEAT_ALL, v.is_some(), v == Some(Repeat::All)),
            },
            _ => (if p.playing { PAUSE } else { PLAY }, true, false),
        };
        let hover = p.hover == Some(z);
        if hover {
            let a = if p.pressed == Some(z) { 44 } else { 24 };
            c.round_rect(r.map(|v| v as f32), 6.0 * s, faded(text, a));
        }
        let ink = match (works, lit, hover || z == Zone::Play) {
            (false, ..) => faded(muted, 90),
            (_, true, _) => SPOTIFY,
            (_, _, true) => text,
            _ => muted,
        };
        let size = if z == Zone::Play { 18.0 } else { 15.0 };
        c.text_in(icon, super::icon_font(), px(size), 400, r, CENTRED, ink);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn t() -> Track {
        Track::sample("A Song", "Someone", false, None)
    }

    #[test]
    fn zones_dont_overlap_and_fit_a_narrow_sidebar() {
        for (w, s) in [(200, 1.0_f32), (360, 1.0), (540, 1.5)] {
            let h = ((HIGH + FOOT) * s) as i32;
            let all: Vec<[i32; 4]> = [Zone::Fold, Zone::Song, Zone::Seek]
                .into_iter()
                .chain(BUTTONS)
                .map(|z| zone_rect(z, w, h, s).unwrap())
                .collect();
            for (i, a) in all.iter().enumerate() {
                assert!(a[0] >= 0 && a[2] >= 20 && a[0] + a[2] <= w && a[1] + a[3] <= h);
                for b in &all[i + 1..] {
                    let apart = a[0] + a[2] <= b[0]
                        || b[0] + b[2] <= a[0]
                        || a[1] + a[3] <= b[1]
                        || b[1] + b[3] <= a[1];
                    assert!(apart, "{a:?} {b:?} at {w}");
                }
            }
        }
        assert!(zone_rect(Zone::Play, 360, (LOW + FOOT) as i32, 1.0).is_none());
        // folded: the seek bar and the arrow
        let h = (TINY + FOOT) as i32;
        assert!(zone_rect(Zone::Song, 200, h, 1.0).is_none());
        let bar = zone_rect(Zone::Seek, 200, h, 1.0).unwrap();
        let arrow = zone_rect(Zone::Fold, 200, h, 1.0).unwrap();
        assert!(bar[2] > 40 && bar[0] + bar[2] + 30 < arrow[0]);
    }

    #[test]
    fn only_what_works_takes_the_mouse() {
        let h = (HIGH + FOOT) as i32;
        let centre = |z| {
            let r = zone_rect(z, 360, h, 1.0).unwrap();
            [r[0] + r[2] / 2, r[1] + r[3] / 2]
        };
        let mut t = t();
        for z in BUTTONS {
            assert_eq!(zone_at(centre(z), 360, h, 1.0, &t), Some(z));
        }
        assert_eq!(zone_at([2, 2], 360, h, 1.0, &t), None);
        t.shuffle = None;
        t.can_seek = false;
        for z in [Zone::Shuffle, Zone::Seek] {
            assert_eq!(zone_at(centre(z), 360, h, 1.0, &t), None);
        }
    }

    #[test]
    fn dragging_the_seek_bar_shows_where_it_goes() {
        let t = t();
        let h = (HIGH + FOOT) as i32;
        look(&t, 360, h, 1.0);
        let r = zone_rect(Zone::Seek, 360, h, 1.0).unwrap();
        let y = r[1] + 4;
        pressed([r[0] + r[2] / 2, y]);
        assert_eq!(look(&t, 360, h, 1.0).fill, r[2] / 2);
        // way past the end
        moved([900, 0]);
        let l = look(&t, 360, h, 1.0);
        assert_eq!((l.fill, l.at.as_str()), (r[2], "3:20"));
        let_go();
        assert_eq!(look(&t, 360, h, 1.0).at, "1:20");
    }

    /// CINDER_PLAYER_PREVIEW = where the bmp goes
    #[test]
    #[ignore = "writes a picture; set CINDER_PLAYER_PREVIEW"]
    fn player_preview() {
        let Some(out) = std::env::var_os("CINDER_PLAYER_PREVIEW") else {
            return;
        };
        let art: Vec<[u8; 4]> = (0..COVER * COVER)
            .map(|i| {
                [
                    (i / COVER * 2) as u8 + 40,
                    60,
                    (i % COVER * 2) as u8 + 60,
                    255,
                ]
            })
            .collect();
        let art = crate::spotify::cover(art);
        let song = |f: &dyn Fn(&mut Track)| {
            let mut t = Track::sample(
                "Midnight Drive",
                "The Example Band",
                true,
                Some(art.clone()),
            );
            f(&mut t);
            t
        };
        let cases: Vec<(Track, f32, f32, Option<Zone>)> = vec![
            (song(&|_| {}), 360.0, HIGH, None),
            (
                song(&|t| {
                    t.title = "A really long song title that never ends (Extended Remix)".into();
                    t.artist = "Someone, Someone Else, Another One, And Another".into();
                    t.playing = false;
                    t.shuffle = Some(false);
                    t.repeat = Some(Repeat::One);
                }),
                360.0,
                HIGH,
                Some(Zone::Seek),
            ),
            (
                song(&|t| {
                    t.title = "夜に駆ける".into();
                    t.album = t.title.clone();
                    t.shuffle = None;
                    t.can_previous = false;
                    t.cover = None;
                }),
                240.0,
                HIGH,
                Some(Zone::Next),
            ),
            (song(&|_| {}), 360.0, LOW, Some(Zone::Song)),
            (song(&|_| {}), 360.0, TINY, None),
            (song(&|_| {}), 360.0, TINY, Some(Zone::Fold)),
        ];
        let mut columns = Vec::new();
        for s in [1.0_f32, 1.5] {
            let mut col = Canvas::new((380.0 * s) as i32, (860.0 * s) as i32);
            let all = [0.0, 0.0, col.w as f32, col.h as f32];
            col.round_rect(all, 0.0, rgba(style::sidebar()));
            let mut y = (8.0 * s) as i32;
            // with the user panel under it
            let mut put = |img: Canvas, panel: bool, col: &mut Canvas| {
                let x0 = (8.0 * s) as i32;
                if panel {
                    let top = y as f32 + img.h as f32 - FOOT * s;
                    let r = [x0 as f32, top, img.w as f32, 44.0 * s];
                    col.round_rect(r, FOOT * s, hex(0x5a1430));
                }
                for (i, p) in img.px.iter().enumerate() {
                    let (x, yy) = (i as i32 % img.w + x0, i as i32 / img.w + y);
                    let d = &mut col.px[(yy * col.w + x) as usize];
                    let a = p[3] as f32 / 255.0;
                    (0..3).for_each(|k| d[k] = (p[k] as f32 + d[k] as f32 * (1.0 - a)) as u8);
                }
                y += img.h + if panel { (44.0 * s) as i32 } else { 0 };
            };
            for (t, w, h, hover) in &cases {
                let (w, h) = ((w * s) as i32, ((h + FOOT) * s) as i32);
                let mut l = look(t, w, h, s);
                l.hover = *hover;
                let l = super::super::Look {
                    w,
                    h,
                    scale_bits: s.to_bits(),
                    player: Some(l),
                    ..Default::default()
                };
                let cover: Option<Arc<Cover>> = t.cover.clone();
                put(draw(&l, cover.as_deref()), true, &mut col);
            }
            let bell = [0, 0, (24.0 * s) as i32, (24.0 * s) as i32];
            let r = super::super::timer_place(bell, false, "12:34", s);
            let l = super::super::Look {
                w: r[2],
                h: r[3],
                scale_bits: s.to_bits(),
                text: "12:34".into(),
                ..Default::default()
            };
            put(super::super::draw_timer(&l), false, &mut col);
            columns.push(col);
        }
        super::super::tests::write_bmp(&columns, 2, out);
    }
}
