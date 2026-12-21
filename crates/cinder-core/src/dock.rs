//! room above discord's user panel, for the spotify player
//!
//! the panel is a card at the bottom left, over the server rail and the sidebar. discord
//! doesn't name its view where it's laid out, so it's known by its shape: a low card
//! near the window's left and bottom edges, wider than the rail. it's in a card of the
//! same width that grows up when the voice panel is in it
//!
//! making room: the server list and the channel list end where the card starts. while
//! the player is up they get told they're that much shorter, so they scroll to their
//! last row above it. nothing of discord's gets moved
//!
//! the player is drawn over discord, so it hides while something opens over that spot
//! (settings, a profile, a menu). a frame without that says little, discord can redraw
//! the window without laying out open settings again. so it takes something that closes
//! it (esc, a click outside, its close button) and then a frame without it

use crate::anchors::Bounds;
use crate::page_area;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;

/// discord's server rail
const RAIL: f32 = 80.0;
/// how far a list can end from the panel's top
const NEAR: f32 = 14.0;
const LIST_MIN: f32 = 200.0;
/// the server list starts at the top, open folders in it anywhere
const RAIL_LIST_TOP: f32 = 120.0;
const VOICE_MAX: f32 = 260.0;
const MAX_LISTED: usize = 128;
/// how long a click or esc can take to close something, fading out included
const CLOSES_IN: Duration = Duration::from_millis(1500);
/// nothing over it for this long, then it's back
const SETTLES_IN: Duration = Duration::from_millis(250);
/// a click this soon after it opened is the one that opened it
const OPENS_IN: Duration = Duration::from_millis(60);
/// menus close on a click inside too, they're narrower than this
const MENU: f32 = 280.0;
/// a card that opened without a click (the pointer rested on something) closes without
/// one too. this wide at most, and gone for a bit longer
const HOVER_CARD: f32 = 480.0;
const CLICK_OPENS_IN: Duration = Duration::from_millis(700);
const CARD_SETTLES_IN: Duration = Duration::from_millis(500);
/// from the window's edges, for the layer discord puts its windows in
const LAYER: f32 = 48.0;
/// the close button's corner
const CORNER: f32 = 72.0;
/// without discord's drawing being seen, a frame is over after this. with it, that's
/// only for when it stops being seen: settings can take a while to lay out
const FRAME_OVER: Duration = Duration::from_millis(40);
const FRAME_LOST: Duration = Duration::from_secs(1);
const MAX_LISTS: usize = 16;
/// log lines of each kind
const TELL: u8 = 24;

// what discord laid out

#[derive(Clone, Copy)]
struct Alone {
    /// the stack where it started
    sp: usize,
    height: f32,
    /// it's one of the lists that end at the panel
    list: bool,
}

#[derive(Default)]
struct Frame {
    id: u64,
    last: Option<Instant>,
    /// all of it was laid out
    window: Option<Bounds>,
    /// could be the panel, or a part of it
    cards: Vec<Bounds>,
    covered: bool,
    /// the view being laid out on its own
    alone: Option<Alone>,
    layer: Option<Bounds>,
}

/// open over the player
#[derive(Clone, Copy)]
struct Over {
    /// the biggest part of it
    b: Bounds,
    since: Instant,
    seen: Instant,
    /// last esc or click that closes such a thing
    closed: Option<Instant>,
    /// opened by the pointer resting on something
    hover: bool,
    gone: bool,
}

impl Over {
    /// `at` = none for esc
    fn closes(&self, at: Option<[f32; 2]>) -> bool {
        let Some([x, y]) = at else { return true };
        let b = &self.b;
        let inside = x >= b[0] && y >= b[1] && x < right(b) && y < bottom(b);
        let button = x >= right(b) - CORNER && y < b[1] + CORNER;
        !inside || button || b[2] < MENU
    }
}

#[derive(Default)]
struct State {
    frame: Frame,
    /// discord's main window, only to tell it from others
    main: usize,
    scale: f32,
    window: Option<Bounds>,
    card: Option<Bounds>,
    /// where the player is now
    player: Option<Bounds>,
    /// how much shorter the lists get
    room: f32,
    /// width and height of the lists that end at the panel, before getting shorter
    lists: Vec<[f32; 2]>,
    over: Option<Over>,
    /// last whole frame with nothing over the player
    clear: Option<Instant>,
    pressed: Option<Instant>,
    /// discord's drawing gets seen, so frames have an end
    drawn: bool,
    told: u8,
    told_covers: u8,
    told_lists: u8,
    told_views: u8,
}

static STATE: Mutex<State> = Mutex::new(State {
    frame: Frame {
        id: 0,
        last: None,
        window: None,
        cards: Vec::new(),
        covered: false,
        alone: None,
        layer: None,
    },
    main: 0,
    scale: 0.0,
    window: None,
    card: None,
    player: None,
    room: 0.0,
    lists: Vec::new(),
    over: None,
    clear: None,
    pressed: None,
    drawn: false,
    told: 0,
    told_covers: 0,
    told_lists: 0,
    told_views: 0,
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn show(b: &Bounds) -> String {
    format!("{:.0},{:.0} {:.0}x{:.0}", b[0], b[1], b[2], b[3])
}

fn right(b: &Bounds) -> f32 {
    b[0] + b[2]
}

fn bottom(b: &Bounds) -> f32 {
    b[1] + b[3]
}

fn holds(a: &Bounds, b: &Bounds) -> bool {
    a[0] <= b[0] + 0.5
        && a[1] <= b[1] + 0.5
        && right(a) >= right(b) - 0.5
        && bottom(a) >= bottom(b) - 0.5
}

fn overlap(a: &Bounds, b: &Bounds) -> bool {
    a[0] < right(b) && b[0] < right(a) && a[1] < bottom(b) && b[1] < bottom(a)
}

fn same_column(a: &Bounds, card: &Bounds) -> bool {
    (a[0] - card[0]).abs() <= 4.0 && (a[2] - card[2]).abs() <= 8.0
}

fn like_a_card(b: &Bounds) -> bool {
    (4.0..=16.0).contains(&b[0])
        && (200.0..=640.0).contains(&b[2])
        && right(b) > RAIL + 60.0
        && (20.0..=VOICE_MAX + 90.0).contains(&b[3])
}

/// the user panel: the widest low card at the window's bottom. what's inside it is
/// inset, so with one known only another at the same x or outside it counts
fn user_panel(cards: &[Bounds], window: &Bounds, known: Option<&Bounds>) -> Option<Bounds> {
    cards
        .iter()
        .filter(|c| (40.0..=90.0).contains(&c[3]))
        .filter(|c| (2.0..=20.0).contains(&(bottom(window) - bottom(c))))
        .filter(|c| known.is_none_or(|k| (c[0] - k[0]).abs() <= 1.0 || !holds(k, c)))
        .copied()
        .max_by(|a, b| a[2].total_cmp(&b[2]).then(a[3].total_cmp(&b[3])))
}

/// the card around the panel, taller while the voice panel is in it. what's laid out right
/// above it doesn't count: discord keeps things there that aren't on screen
fn card_from(user: Bounds, cards: &[Bounds]) -> Bounds {
    let end = bottom(&user);
    let top = cards
        .iter()
        .filter(|c| same_column(c, &user) && (bottom(c) - end).abs() <= 2.0)
        .map(|c| c[1])
        .fold(user[1], f32::min);
    [user[0], top, user[2], end - top]
}

/// all of the window but a margin: what discord puts its windows in. it's there with
/// nothing in it too
fn is_layer(b: &Bounds, window: &Bounds) -> bool {
    let margins = [
        b[0] - window[0],
        b[1] - window[1],
        right(window) - right(b),
        bottom(window) - bottom(b),
    ];
    margins.iter().all(|m| (0.0..=LAYER).contains(m))
}

/// something open over the player: it reaches past the rail or the sidebar (settings, a
/// profile), or it's a menu inside the sidebar. rows and lists aren't, and what holds
/// them goes to the window's edges, things that open keep a margin
fn covers(b: &Bounds, player: &Bounds, card: &Bounds, window: &Bounds) -> bool {
    if !overlap(b, player) || holds(b, card) || b[3] < 100.0 || b[2] < 60.0 {
        return false;
    }
    let to_the_edge = right(b) >= right(window) - 2.0 || bottom(b) >= bottom(window) - 2.0;
    if to_the_edge || is_layer(b, window) {
        return false;
    }
    let past_sidebar = right(b) > right(card) + 12.0 && b[0] < right(card);
    let over_rail = b[0] < RAIL - 6.0 && right(b) > RAIL + 6.0 && !same_column(b, card);
    let menu =
        b[0] > RAIL + 4.0 && right(b) < right(card) - 4.0 && b[2] < 0.86 * (right(card) - RAIL);
    past_sidebar || over_rail || menu
}

/// discord's client area in logical pixels, if its window is known yet
fn client(scale: f32) -> Option<[f32; 2]> {
    let hwnd = crate::overlay::main_hwnd();
    let mut r: RECT = unsafe { std::mem::zeroed() };
    let ok = !hwnd.is_null() && scale > 0.0 && unsafe { GetClientRect(hwnd, &mut r) } != 0;
    (ok && r.right > 0 && r.bottom > 0).then(|| [r.right as f32 / scale, r.bottom as f32 / scale])
}

fn at_origin(b: &Bounds) -> bool {
    b[0].abs() < 0.5 && b[1].abs() < 0.5
}

/// `b` = what discord got, `sp` = the stack where it asked. ui thread, inside
/// layout_bounds. gives a shorter height for the lists while the player is up
///
/// # Safety
/// `window` is layout_bounds' window arg
pub(crate) unsafe fn note(b: Bounds, window: *const u8, sp: usize) -> Option<f32> {
    if b.iter().any(|v| !v.is_finite()) || b[2] <= 0.0 || b[3] <= 0.0 {
        return None;
    }
    let scale = page_area::scale_of(window);
    let client = at_origin(&b).then(|| client(scale)).flatten();
    let mut s = state();
    if scale > 0.0 && scale.is_finite() {
        s.scale = scale;
    }
    let seen = Seen {
        b,
        sp,
        window: window as usize,
        client,
    };
    let in_window = s.see(seen, page_area::frame(), Instant::now());
    s.shorter(&b, in_window)
}

/// discord is about to draw what it laid out
pub(crate) fn frame_drawn() {
    let mut s = state();
    s.drawn = true;
    s.finish();
    s.frame.alone = None;
}

/// one answer of layout_bounds
struct Seen {
    b: Bounds,
    sp: usize,
    window: usize,
    /// only looked up for what's at 0,0
    client: Option<[f32; 2]>,
}

impl State {
    /// `in_window` = it's a place in the window, not in a view laid out on its own
    fn shorter(&self, b: &Bounds, in_window: bool) -> Option<f32> {
        let (card, window) = (self.card.as_ref()?, self.window.as_ref()?);
        if self.room <= 0.0 {
            return None;
        }
        if in_window {
            return shorter_by(b, card, window[3], self.room);
        }
        let list = self.frame.alone.filter(|a| a.list)?;
        let ends = (bottom(b) - list.height).abs() <= NEAR;
        (ends && b[2] >= 40.0 && b[3] >= LIST_MIN + self.room).then_some(b[3] - self.room)
    }

    /// a view this big laid out on its own is a list ending at the panel. compared to
    /// what was seen in the window, once shorter it doesn't get shorter again
    fn is_list(&self, w: f32, h: f32) -> bool {
        let Some(card) = &self.card else { return false };
        let same = |a: f32, b: f32| (a - b).abs() <= 2.0;
        // the server list goes on behind the panel
        if same(w, RAIL) {
            let window = self.window.map_or(0.0, |w| w[3]);
            return [card[1], window]
                .iter()
                .any(|end| (30.0..RAIL_LIST_TOP).contains(&(end - h)));
        }
        if self.lists.iter().any(|l| same(l[0], w)) {
            return self.lists.iter().any(|l| same(l[0], w) && same(l[1], h));
        }
        let column = (RAIL + w - right(card) - 9.0).abs() <= 8.0;
        column && (LIST_MIN..=card[1] - 32.0).contains(&h) && !same(h, card[1] - self.room - 32.0)
    }

    fn see(&mut self, seen: Seen, id: u64, now: Instant) -> bool {
        let Seen { b, sp, .. } = seen;
        if self.frame.id != id {
            self.finish();
            self.frame.id = id;
            self.frame.alone = None;
        }
        let first = self.frame.last.is_none();
        self.frame.last = Some(now);
        // out of the view that was laid out on its own
        if self.frame.alone.is_some_and(|a| sp >= a.sp) {
            self.frame.alone = None;
        }
        if self.frame.alone.is_some() {
            return false;
        }
        if at_origin(&b) {
            let whole = match seen.client {
                Some(c) => (b[2] - c[0]).abs() <= 3.0 && (b[3] - c[1]).abs() <= 3.0,
                // too early to know, the window comes first
                None => first && b[2] >= 600.0 && b[3] >= 400.0,
            };
            if whole {
                self.main = seen.window;
                self.frame.window = Some(b);
                return true;
            }
            // discord lays out a view that changed on its own (a list with the pointer on
            // it), from 0,0 wherever it is. everything in it is deeper in the stack
            let list = self.is_list(b[2], b[3]);
            if (list || b[2] < 420.0) && self.told_lists < TELL {
                self.told_lists += 1;
                log::info!(
                    "dock: a view laid out on its own, {:.0}x{:.0}{}",
                    b[2],
                    b[3],
                    if list { ", a list" } else { "" }
                );
            }
            self.frame.alone = Some(Alone {
                sp,
                height: b[3],
                list,
            });
            return false;
        }
        // a popped out call is another window
        if self.main != 0 && self.main != seen.window {
            return false;
        }
        if like_a_card(&b) && self.frame.cards.len() < MAX_LISTED {
            self.frame.cards.push(b);
        }
        if let (Some(card), Some(w)) = (&self.card, &self.window) {
            let size = [b[2], b[3]];
            let known = self
                .lists
                .iter()
                .any(|l| (0..2).all(|i| (l[i] - size[i]).abs() < 1.0));
            if !known && self.lists.len() < MAX_LISTS && shorter_by(&b, card, w[3], 1.0).is_some() {
                log::info!("dock: a list ends at the panel, {}", show(&b));
                self.lists.push(size);
            }
        }
        if self.window.as_ref().is_some_and(|w| is_layer(&b, w)) {
            self.frame.layer = Some(b);
        }
        if let (Some(p), Some(card), Some(w)) = (&self.player, &self.card, &self.window) {
            if covers(&b, p, card, w) {
                // settings fill that layer in a small window
                let b = match self.frame.layer {
                    Some(l) if (b[0] - l[0]).abs() <= 1.0 && (b[1] - l[1]).abs() <= 1.0 => l,
                    _ => b,
                };
                match &mut self.over {
                    Some(o) => {
                        o.seen = now;
                        o.gone = false;
                        o.hover &= b[2] <= HOVER_CARD;
                        if b[2] * b[3] > o.b[2] * o.b[3] {
                            o.b = b;
                        }
                    }
                    None => {
                        let clicked = self.pressed.is_some_and(|p| p + CLICK_OPENS_IN >= now);
                        self.over = Some(Over {
                            b,
                            since: now,
                            seen: now,
                            closed: None,
                            hover: !clicked && b[2] <= HOVER_CARD,
                            gone: false,
                        });
                        if self.told_covers < TELL {
                            self.told_covers += 1;
                            log::info!("dock: the player makes way for something at {}", show(&b));
                        }
                    }
                }
                self.frame.covered = true;
            }
        }
        true
    }

    fn finish(&mut self) {
        let f = std::mem::take(&mut self.frame);
        // a slow frame gets here halfway through
        self.frame.id = f.id;
        self.frame.alone = f.alone;
        if let Some(w) = f.window {
            let resized = self
                .window
                .is_some_and(|o| (o[2] - w[2]).abs() > 1.0 || (o[3] - w[3]).abs() > 1.0);
            if resized {
                self.card = None;
                self.lists.clear();
            }
            self.window = Some(w);
            if f.covered && self.told_views < 6 {
                self.told_views += 1;
                let v = page_area::current();
                log::info!(
                    "dock: settings views now {:?}, ever {:?}",
                    v.views.map(|v| v.is_some()),
                    v.last.map(|v| v.is_some())
                );
            }
            if !f.covered {
                self.clear = f.last;
                self.check_gone();
            }
        }
        let Some(window) = self.window else { return };
        let Some(user) = user_panel(&f.cards, &window, self.card.as_ref()) else {
            return;
        };
        let card = card_from(user, &f.cards);
        // just the panel laid out again says nothing about the card around it
        if f.window.is_none() && self.card.is_some_and(|c| c[1] < card[1] - 0.5) {
            return;
        }
        let moved = |c: Bounds| (0..4).any(|i| (c[i] - card[i]).abs() > 1.0);
        if self.told < TELL && self.card.is_none_or(moved) {
            self.told += 1;
            let around: Vec<String> = f
                .cards
                .iter()
                .filter(|c| same_column(c, &user) && c[1] > window[3] / 2.0)
                .map(show)
                .collect();
            log::info!(
                "dock: user panel at {}, the card around it from {:.0} (window {:.0}x{:.0}; there: {})",
                show(&user),
                card[1],
                window[2],
                window[3],
                around.join("; ")
            );
        }
        self.card = Some(card);
    }

    fn check_gone(&mut self) {
        let (Some(o), Some(clear)) = (&mut self.over, self.clear) else {
            return;
        };
        if clear > o.seen && (o.hover || o.closed.is_some_and(|c| c + CLOSES_IN >= clear)) {
            o.gone = true;
        }
    }

    fn click(&mut self, at: Option<[f32; 2]>, now: Instant) {
        self.pressed = Some(now);
        if let Some(o) = &mut self.over {
            if now.saturating_duration_since(o.since) >= OPENS_IN && o.closes(at) {
                o.closed = Some(now);
                self.check_gone();
            }
        }
    }

    fn hidden(&mut self, now: Instant) -> bool {
        // it may still fade out after the click
        let gone = self.over.is_some_and(|o| {
            let last = o.closed.map_or(o.seen, |c| c.max(o.seen));
            let settles = if o.hover { CARD_SETTLES_IN } else { SETTLES_IN };
            o.gone && now.saturating_duration_since(last) >= settles
        });
        if gone {
            self.over = None;
            if self.told_covers < TELL {
                log::info!("dock: the player is back");
            }
        }
        self.over.is_some()
    }
}

/// logical pixels from the client area's top left, and the scale
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Place {
    pub card: Bounds,
    pub scale: f32,
    pub covered: bool,
}

pub(crate) fn place() -> Option<Place> {
    let mut s = state();
    let now = Instant::now();
    let over = if s.drawn { FRAME_LOST } else { FRAME_OVER };
    if s.frame
        .last
        .is_some_and(|t| now.saturating_duration_since(t) > over)
    {
        s.finish();
    }
    let covered = s.hidden(now);
    Some(Place {
        card: s.card?,
        scale: Some(s.scale).filter(|v| *v > 0.0)?,
        covered,
    })
}

/// the mouse got pressed in discord, in pixels of its client area. none = esc
pub(crate) fn clicked(at: Option<[i32; 2]>) {
    let mut s = state();
    if s.scale > 0.0 {
        let at = at.map(|p| p.map(|v| v as f32 / s.scale));
        s.click(at, Instant::now());
    }
}

/// where the player is and how much shorter the lists get for it
pub(crate) fn set_player(player: Option<Bounds>, room: f32) {
    let mut s = state();
    s.player = player;
    s.room = if player.is_some() { room } else { 0.0 };
}

fn shorter_by(b: &Bounds, card: &Bounds, height: f32, room: f32) -> Option<f32> {
    let in_columns = b[0] >= card[0] - 12.0 && right(b) <= right(card) + 12.0;
    let in_rail = right(b) <= RAIL + 4.0 && b[1] > RAIL_LIST_TOP;
    if !in_columns || in_rail || b[2] < 40.0 || b[3] < LIST_MIN + room || b[1] > card[1] - LIST_MIN
    {
        return None;
    }
    let end = bottom(b);
    // up to the panel, or behind it down to the window's edge
    let ends_here =
        (end - card[1]).abs() <= NEAR || ((end - height).abs() <= NEAR && !holds(b, card));
    ends_here.then_some(b[3] - room)
}

#[cfg(test)]
mod tests {
    use super::*;

    // from a screenshot, 1920x1032 at 100%
    const CARD: Bounds = [8.0, 964.0, 360.0, 60.0];
    const PLAYER: Bounds = [8.0, 838.0, 360.0, 118.0];
    const HEIGHT: f32 = 1032.0;

    const WINDOW: Bounds = [0.0, 0.0, 1920.0, HEIGHT];

    #[test]
    fn the_panel_is_the_wide_low_card() {
        let inner = [16.0, 972.0, 344.0, 44.0];
        let chat = [376.0, 964.0, 1544.0, 68.0];
        let dm = [89.0, 940.0, 279.0, 48.0];
        let cards: Vec<Bounds> = [inner, CARD, chat, dm]
            .into_iter()
            .filter(like_a_card)
            .collect();
        assert_eq!(user_panel(&cards, &WINDOW, None), Some(CARD));
        // only the inside laid out again
        assert_eq!(user_panel(&[inner], &WINDOW, Some(&CARD)), None);
        // a narrower sidebar
        let narrow = [8.0, 964.0, 300.0, 60.0];
        assert_eq!(user_panel(&[narrow], &WINDOW, Some(&CARD)), Some(narrow));
    }

    #[test]
    fn the_card_grows_with_the_voice_panel() {
        assert_eq!(card_from(CARD, &[CARD]), CARD);
        assert_eq!(
            card_from(CARD, &[[8.0, 860.0, 360.0, 164.0], CARD])[1],
            860.0
        );
        // discord 2.0.101989 has one right above it without showing it
        assert_eq!(card_from(CARD, &[[8.0, 895.0, 360.0, 69.0], CARD]), CARD);
        assert_eq!(card_from(CARD, &[[8.0, 300.0, 360.0, 60.0], CARD]), CARD);
    }

    #[test]
    fn only_the_lists_get_shorter() {
        let s = |b: Bounds| shorter_by(&b, &CARD, HEIGHT, 126.0);
        assert_eq!(s([80.0, 82.0, 296.0, 878.0]), Some(752.0), "channel list");
        assert_eq!(s([0.0, 32.0, 80.0, 928.0]), Some(802.0), "server rail");
        assert_eq!(
            s([80.0, 82.0, 296.0, 950.0]),
            Some(824.0),
            "behind the panel"
        );
        assert_eq!(s([376.0, 82.0, 1544.0, 878.0]), None, "the chat");
        assert_eq!(
            s([0.0, 32.0, 1920.0, 1000.0]),
            None,
            "what holds everything"
        );
        assert_eq!(
            s([0.0, 32.0, 376.0, 1000.0]),
            None,
            "both columns, the panel too"
        );
        assert_eq!(s([89.0, 920.0, 279.0, 40.0]), None, "a row");
        assert_eq!(s([89.0, 100.0, 279.0, 2400.0]), None, "a list's content");
        assert_eq!(s(CARD), None);
    }

    #[test]
    fn things_opening_over_the_player() {
        let c = |b: Bounds| covers(&b, &PLAYER, &CARD, &WINDOW);
        assert!(c([260.0, 72.0, 1400.0, 888.0]), "settings");
        assert!(c([16.0, 500.0, 300.0, 456.0]), "my profile");
        assert!(c([140.0, 700.0, 200.0, 240.0]), "a channel's menu");
        assert!(!c([0.0, 0.0, 1920.0, 1032.0]), "the window");
        assert!(!c([80.0, 32.0, 1840.0, 1000.0]), "sidebar and chat");
        assert!(!c([24.0, 24.0, 1872.0, 984.0]), "the layer for windows");
        assert!(!c([80.0, 82.0, 296.0, 878.0]), "the channel list");
        assert!(!c([0.0, 32.0, 80.0, 928.0]), "the rail");
        assert!(!c([89.0, 830.0, 279.0, 180.0]), "a category");
        assert!(!c([89.0, 900.0, 279.0, 40.0]), "a channel");
        assert!(!c([200.0, 920.0, 80.0, 36.0]), "a tooltip");
        assert!(!c([400.0, 700.0, 300.0, 300.0]), "a menu in the chat");
        assert!(!c([8.0, 860.0, 360.0, 104.0]), "the voice panel");
    }

    const CLIENT: Option<[f32; 2]> = Some([1920.0, HEIGHT]);

    impl State {
        fn lay(&mut self, id: u64, at: Instant, all: &[(Bounds, usize)]) -> Vec<bool> {
            all.iter()
                .map(|&(b, sp)| {
                    let client = at_origin(&b).then_some(CLIENT).flatten();
                    let seen = Seen {
                        b,
                        sp,
                        window: 7,
                        client,
                    };
                    self.see(seen, id, at)
                })
                .collect()
        }
    }

    fn known() -> State {
        State {
            window: Some(WINDOW),
            card: Some(CARD),
            player: Some(PLAYER),
            ..State::default()
        }
    }

    const SETTINGS: Bounds = [260.0, 72.0, 1400.0, 888.0];

    #[test]
    fn it_comes_back_once_whats_over_it_is_gone() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut s = known();
        assert!(!s.hidden(t));
        let gear = Some([340.0, 990.0]);
        // opening them: the click, slow to lay out, its release
        s.click(gear, t);
        s.lay(1, ms(50), &[(WINDOW, 900)]);
        s.lay(
            1,
            ms(150),
            &[(SETTINGS, 800), ([260.0, 72.0, 254.0, 888.0], 700)],
        );
        s.finish();
        assert!(s.hidden(ms(160)));
        // whole frames that didn't need them again, clicks in them
        for n in 0..20 {
            s.lay(2 + n, ms(200 + n * 100), &[(WINDOW, 900)]);
            s.finish();
            s.click(Some([900.0, 500.0]), ms(210 + n * 100));
            assert!(s.hidden(ms(290 + n * 100)), "{n}");
        }
        assert!(s.hidden(ms(5000)));
        // the close button: still there while it fades, then a whole frame without it
        s.click(Some([1630.0, 100.0]), ms(8000));
        assert!(s.hidden(ms(8010)));
        s.lay(50, ms(8200), &[(WINDOW, 900), (SETTINGS, 800)]);
        s.finish();
        assert!(s.hidden(ms(8290)));
        s.lay(51, ms(8300), &[(WINDOW, 900)]);
        s.finish();
        assert!(!s.hidden(ms(8500)));
    }

    /// switching servers put that layer there and the player was gone for good
    #[test]
    fn the_empty_layer_hides_nothing() {
        let t = Instant::now();
        let mut s = known();
        s.click(Some([40.0, 300.0]), t);
        s.lay(1, t, &[(WINDOW, 900), ([24.0, 24.0, 1872.0, 984.0], 800)]);
        s.finish();
        assert!(!s.hidden(t));
        // settings fill it in a small window, their sidebar tells
        let ms = |n| t + Duration::from_millis(n);
        let layer = [24.0, 24.0, 1872.0, 984.0];
        s.lay(
            2,
            ms(10),
            &[
                (WINDOW, 900),
                (layer, 800),
                ([24.0, 24.0, 254.0, 984.0], 700),
            ],
        );
        s.finish();
        s.click(Some([900.0, 500.0]), ms(2000));
        s.lay(3, ms(2010), &[(WINDOW, 900)]);
        s.finish();
        assert!(s.hidden(ms(4000)));
    }

    #[test]
    fn a_hover_card_needs_no_click_to_go() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let card = [90.0, 700.0, 400.0, 260.0];
        let mut s = known();
        s.lay(1, t, &[(WINDOW, 900), (card, 800)]);
        s.finish();
        s.lay(2, ms(300), &[(WINDOW, 900)]);
        s.finish();
        assert!(s.hidden(ms(400)));
        assert!(!s.hidden(ms(600)));
        // the same one after a click stays till the next
        s.click(Some([100.0, 990.0]), ms(5000));
        s.lay(3, ms(5050), &[(WINDOW, 900), (card, 800)]);
        s.finish();
        s.lay(4, ms(5300), &[(WINDOW, 900)]);
        s.finish();
        assert!(s.hidden(ms(9000)));
    }

    #[test]
    fn what_closes_things() {
        let t = Instant::now();
        let over = |b| Over {
            b,
            since: t,
            seen: t,
            closed: None,
            hover: false,
            gone: false,
        };
        let settings = over(SETTINGS);
        assert!(settings.closes(None), "esc");
        assert!(settings.closes(Some([100.0, 500.0])), "outside");
        assert!(settings.closes(Some([1640.0, 90.0])), "its button");
        assert!(!settings.closes(Some([700.0, 500.0])));
        assert!(over([140.0, 700.0, 200.0, 240.0]).closes(Some([200.0, 800.0])));
    }

    /// 2.0.101989 lays the lists out on their own
    #[test]
    fn lists_laid_out_on_their_own_get_shorter_too() {
        let t = Instant::now();
        let mut s = known();
        s.room = 124.0;
        let list = [80.0, 97.0, 295.0, 867.0];
        let alone = [0.0, 0.0, 295.0, 867.0];
        s.lay(1, t, &[(WINDOW, 900), (list, 600), (alone, 500)]);
        assert_eq!(s.shorter(&list, true), Some(743.0));
        assert_eq!(s.shorter(&alone, false), Some(743.0));
        assert_eq!(s.shorter(&[8.0, 40.0, 279.0, 827.0], false), Some(703.0));
        assert_eq!(s.shorter(&[8.0, 40.0, 279.0, 44.0], false), None, "a row");
        // it took the shorter one over
        s.lay(2, t, &[([0.0, 0.0, 295.0, 743.0], 500)]);
        assert_eq!(s.shorter(&[0.0, 0.0, 295.0, 743.0], false), None);
        // the chat and the member list
        s.lay(3, t, &[([0.0, 0.0, 1544.0, 862.0], 500)]);
        assert_eq!(s.shorter(&[0.0, 0.0, 1544.0, 862.0], false), None);
        s.lay(4, t, &[([0.0, 0.0, 264.0, 950.0], 500)]);
        assert_eq!(s.shorter(&[0.0, 0.0, 264.0, 950.0], false), None);
        // the server list, behind the panel down to the window's edge
        let rail = [0.0, 0.0, 80.0, 948.0];
        s.lay(5, t, &[(rail, 500)]);
        assert_eq!(s.shorter(&rail, false), Some(824.0));
        s.lay(6, t, &[([0.0, 0.0, 80.0, 824.0], 500)]);
        assert_eq!(s.shorter(&[0.0, 0.0, 80.0, 824.0], false), None);
        // an open folder that happens to end there
        assert_eq!(s.shorter(&[0.0, 545.0, 80.0, 406.0], true), None);
        s.room = 0.0;
        assert_eq!(s.shorter(&list, true), None);
    }

    /// the pointer on a list made it flicker and jump
    #[test]
    fn views_laid_out_on_their_own_dont_count() {
        let t = Instant::now();
        let mut s = known();
        let list = [0.0, 0.0, 295.0, 867.0];
        let row = [8.0, 975.0, 279.0, 44.0];
        let message = [16.0, 700.0, 1500.0, 200.0];
        let chat = [0.0, 0.0, 1544.0, 862.0];
        let seen = s.lay(
            1,
            t,
            &[(list, 500), (row, 400), (chat, 500), (message, 300)],
        );
        assert_eq!(seen, [false; 4]);
        s.finish();
        assert!(!s.hidden(t));
        assert_eq!((s.window, s.card), (Some(WINDOW), Some(CARD)));
        // what comes after one, further up the stack, is in the window again
        let menu = [140.0, 700.0, 200.0, 240.0];
        let seen = s.lay(2, t, &[(WINDOW, 900), (list, 500), (row, 400), (menu, 850)]);
        assert_eq!(seen, [true, false, false, true]);
        assert!(s.hidden(t));
    }

    #[test]
    fn the_card_follows_the_frames() {
        let t = Instant::now();
        let mut s = State::default();
        let voice = [8.0, 860.0, 360.0, 164.0];
        s.lay(1, t, &[(WINDOW, 900), (CARD, 500)]);
        s.finish();
        assert_eq!(s.card, Some(CARD));
        // joining a call
        s.lay(2, t, &[(WINDOW, 900), (voice, 600), (CARD, 500)]);
        s.finish();
        assert_eq!(s.card.unwrap()[1], 860.0);
        // the pointer on the panel lays out just that
        s.lay(3, t, &[(CARD, 500)]);
        s.finish();
        assert_eq!(s.card.unwrap()[1], 860.0);
        // call over
        s.lay(4, t, &[(WINDOW, 900), (CARD, 500)]);
        s.finish();
        assert_eq!(s.card, Some(CARD));
        // another window size, not known until it's laid out there
        let small = Seen {
            b: [0.0, 0.0, 1280.0, 720.0],
            sp: 900,
            window: 7,
            client: Some([1280.0, 720.0]),
        };
        s.see(small, 5, t);
        s.finish();
        assert_eq!(s.card, None);
        // another window's things
        let other = Seen {
            b: [10.0, 652.0, 356.0, 58.0],
            sp: 500,
            window: 8,
            client: None,
        };
        assert!(!s.see(other, 6, t));
    }
}
