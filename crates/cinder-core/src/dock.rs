//! room above discord's user panel, for the spotify player
//!
//! the panel is a card at the bottom left, over the server rail and the sidebar. discord
//! doesn't name its view where it's laid out, so it's known by its shape: a low card
//! near the window's left and bottom edges, wider than the rail. the voice panel is a
//! card of the same width right on top of it, so anything like that counts as part of it
//!
//! making room: the server list and the channel list end where the card starts. while
//! the player is up they get told they're that much shorter, so they scroll to their
//! last row above it. nothing of discord's gets moved
//!
//! the player is drawn over discord, so it hides while something opens over that spot
//! (settings, a profile, a menu). it's back once a click or esc made that go away

use crate::anchors::Bounds;
use crate::page_area;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// discord's server rail
const RAIL: f32 = 80.0;
/// between the player and the panel
pub(crate) const GAP: f32 = 8.0;
/// how far a list can end from the panel's top
const NEAR: f32 = 14.0;
const LIST_MIN: f32 = 200.0;
const VOICE_MAX: f32 = 260.0;
const MAX_LISTED: usize = 128;
const FRAME_GAP: Duration = Duration::from_millis(4);
/// a click gets this long to close what's open
const CLOSES_IN: Duration = Duration::from_millis(300);
/// what's closing can fade out this long after the click
const FADES_IN: Duration = Duration::from_millis(800);

// what discord laid out

#[derive(Default)]
struct Frame {
    id: u64,
    last: Option<Instant>,
    /// the biggest thing at 0,0: the window
    window: Option<Bounds>,
    /// could be the panel, or a part of it
    cards: Vec<Bounds>,
    covered: bool,
}

#[derive(Default)]
struct State {
    frame: Frame,
    scale: f32,
    window: Option<Bounds>,
    card: Option<Bounds>,
    /// where the player is now
    player: Option<Bounds>,
    covered: Option<Instant>,
    /// last time all of the window was laid out with nothing over the player
    clear: Option<Instant>,
    clicked: Option<Instant>,
    told: u8,
    told_covers: u8,
}

static STATE: Mutex<State> = Mutex::new(State {
    frame: Frame {
        id: 0,
        last: None,
        window: None,
        cards: Vec::new(),
        covered: false,
    },
    scale: 0.0,
    window: None,
    card: None,
    player: None,
    covered: None,
    clear: None,
    clicked: None,
    told: 0,
    told_covers: 0,
});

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

/// the panel with whatever sits on it (the voice panel), as one card
fn card_from(user: Bounds, cards: &[Bounds]) -> Bounds {
    let mut top = user[1];
    let end = bottom(&user);
    loop {
        let next = cards
            .iter()
            .filter(|c| same_column(c, &user) && c[1] < top - 0.5)
            // on top of it, or around both
            .filter(|c| (bottom(c) - top).abs() <= 10.0 || (bottom(c) - end).abs() <= 2.0)
            .map(|c| c[1])
            .min_by(f32::total_cmp);
        match next {
            Some(t) => top = t,
            None => break,
        }
    }
    [user[0], top, user[2], end - top]
}

/// something open over the player: it reaches past the rail or the sidebar (settings, a
/// profile), or it's a menu inside the sidebar. rows and lists aren't, and what holds
/// them goes to the window's edges, things that open keep a margin
fn covers(b: &Bounds, player: &Bounds, card: &Bounds, window: &Bounds) -> bool {
    if !overlap(b, player) || holds(b, card) || b[3] < 100.0 || b[2] < 60.0 {
        return false;
    }
    if right(b) >= right(window) - 2.0 || bottom(b) >= bottom(window) - 2.0 {
        return false;
    }
    let past_sidebar = right(b) > right(card) + 12.0 && b[0] < right(card);
    let over_rail = b[0] < RAIL - 6.0 && right(b) > RAIL + 6.0 && !same_column(b, card);
    let menu =
        b[0] > RAIL + 4.0 && right(b) < right(card) - 4.0 && b[2] < 0.86 * (right(card) - RAIL);
    past_sidebar || over_rail || menu
}

/// `b` = what discord got. ui thread, inside layout_bounds
///
/// # Safety
/// `window` is layout_bounds' window arg
pub(crate) unsafe fn note(b: Bounds, window: *const u8) {
    if b.iter().any(|v| !v.is_finite()) || b[2] <= 0.0 || b[3] <= 0.0 {
        return;
    }
    let scale = page_area::scale_of(window);
    if let Ok(mut s) = STATE.try_lock() {
        s.see(b, scale, page_area::frame(), Instant::now());
    }
}

impl State {
    fn see(&mut self, b: Bounds, scale: f32, id: u64, now: Instant) {
        let new = self.frame.id != id
            || self
                .frame
                .last
                .is_some_and(|t| now.saturating_duration_since(t) > FRAME_GAP);
        if new {
            self.finish();
            self.frame.id = id;
        }
        self.frame.last = Some(now);
        if scale > 0.0 && scale.is_finite() {
            self.scale = scale;
        }
        if b[0].abs() < 0.5 && b[1].abs() < 0.5 {
            let bigger = |w: Bounds| b[2] * b[3] > w[2] * w[3];
            if self.frame.window.is_none_or(bigger) {
                self.frame.window = Some(b);
            }
        }
        if like_a_card(&b) && self.frame.cards.len() < MAX_LISTED {
            self.frame.cards.push(b);
        }
        if let (Some(p), Some(card), Some(w)) = (&self.player, &self.card, &self.window) {
            if covers(&b, p, card, w) {
                if self.covered.is_none() && self.told_covers < 8 {
                    self.told_covers += 1;
                    log::info!(
                        "dock: the player makes way for something at {:.0},{:.0} {:.0}x{:.0}",
                        b[0],
                        b[1],
                        b[2],
                        b[3]
                    );
                }
                self.covered = Some(now);
                self.frame.covered = true;
            }
        }
    }

    fn finish(&mut self) {
        let f = std::mem::take(&mut self.frame);
        // small windows and bits of one don't have the panel
        if let Some(w) = f.window.filter(|w| w[2] >= 600.0 && w[3] >= 400.0) {
            let resized = self
                .window
                .is_some_and(|o| (o[2] - w[2]).abs() > 1.0 || (o[3] - w[3]).abs() > 1.0);
            if resized {
                self.card = None;
            }
            self.window = Some(w);
            if !f.covered {
                self.clear = f.last;
            }
        }
        let Some(window) = self.window else { return };
        let Some(user) = user_panel(&f.cards, &window, self.card.as_ref()) else {
            return;
        };
        let card = card_from(user, &f.cards);
        let moved = |c: Bounds| (0..4).any(|i| (c[i] - card[i]).abs() > 1.0);
        if self.told < 6 && self.card.is_none_or(moved) {
            self.told += 1;
            log::info!(
                "dock: user panel at {:.0},{:.0} {:.0}x{:.0}, with what's on it from {:.0} (window {:.0}x{:.0})",
                user[0],
                user[1],
                user[2],
                user[3],
                card[1],
                window[2],
                window[3]
            );
        }
        self.card = Some(card);
    }

    fn hidden(&mut self, now: Instant) -> bool {
        let Some(seen) = self.covered else {
            return false;
        };
        let gone = self.clicked.is_some_and(|c| {
            let settled = now.saturating_duration_since(c) >= CLOSES_IN;
            let faded = seen.saturating_duration_since(c) <= FADES_IN
                && self.clear.is_some_and(|t| t > seen);
            settled && (c > seen || faded)
        });
        if gone {
            self.covered = None;
        }
        !gone
    }
}

/// logical pixels from the client area's top left, and the scale
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Place {
    pub card: Bounds,
    /// the window's height
    pub height: f32,
    pub scale: f32,
    pub covered: bool,
}

pub(crate) fn place() -> Option<Place> {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if s.frame
        .last
        .is_some_and(|t| now.saturating_duration_since(t) > Duration::from_millis(15))
    {
        s.finish();
    }
    // settings can fill a small window, then there's no margin to tell them by
    let settings = page_area::current().views.iter().any(Option::is_some);
    let covered = s.hidden(now) || settings;
    Some(Place {
        card: s.card?,
        height: bottom(&s.window?),
        scale: Some(s.scale).filter(|v| *v > 0.0)?,
        covered,
    })
}

/// a click or esc in discord, whatever was open may be closing
pub(crate) fn clicked() {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).clicked = Some(Instant::now());
}

// making room

/// card x, card right, card top, card bottom, window bottom, room. f32 bits
static ROOM: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];

/// the player is at `player` in a `height` high window, or not there
pub(crate) fn set_player(player: Option<Bounds>, room: f32, height: f32) {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    s.player = player;
    let v = match (player, s.card) {
        (Some(_), Some(c)) => [c[0], right(&c), c[1], bottom(&c), height, room],
        _ => [0.0; 6],
    };
    drop(s);
    for (slot, v) in ROOM.iter().zip(v) {
        slot.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// a shorter height for the lists that end at the panel, discord's ui thread
pub(crate) fn shorter(b: &Bounds) -> Option<f32> {
    let get = |i: usize| f32::from_bits(ROOM[i].load(Ordering::Relaxed));
    let room = get(5);
    if room <= 0.0 {
        return None;
    }
    shorter_by(
        b,
        [get(0), get(2), get(1) - get(0), get(3) - get(2)],
        get(4),
        room,
    )
}

fn shorter_by(b: &Bounds, card: Bounds, height: f32, room: f32) -> Option<f32> {
    let in_columns = b[0] >= card[0] - 12.0 && right(b) <= right(&card) + 12.0;
    if !in_columns || b[2] < 40.0 || b[3] < LIST_MIN + room || b[1] > card[1] - LIST_MIN {
        return None;
    }
    let end = bottom(b);
    // up to the panel, or behind it down to the window's edge
    let ends_here =
        (end - card[1]).abs() <= NEAR || ((end - height).abs() <= NEAR && !holds(b, &card));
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
    fn the_voice_panel_is_part_of_the_card() {
        assert_eq!(card_from(CARD, &[CARD]), CARD);
        let voice = [8.0, 860.0, 360.0, 104.0];
        let activity = [8.0, 800.0, 360.0, 60.0];
        let far = [8.0, 300.0, 360.0, 60.0];
        assert_eq!(card_from(CARD, &[voice, CARD, far])[1], 860.0);
        assert_eq!(card_from(CARD, &[activity, voice])[1], 800.0);
        // one card around both
        assert_eq!(card_from(CARD, &[[8.0, 860.0, 360.0, 164.0]])[1], 860.0);
    }

    #[test]
    fn only_the_lists_get_shorter() {
        let s = |b: Bounds| shorter_by(&b, CARD, HEIGHT, 126.0);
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
        assert!(!c([80.0, 82.0, 296.0, 878.0]), "the channel list");
        assert!(!c([0.0, 32.0, 80.0, 928.0]), "the rail");
        assert!(!c([89.0, 830.0, 279.0, 180.0]), "a category");
        assert!(!c([89.0, 900.0, 279.0, 40.0]), "a channel");
        assert!(!c([200.0, 920.0, 80.0, 36.0]), "a tooltip");
        assert!(!c([400.0, 700.0, 300.0, 300.0]), "a menu in the chat");
        assert!(!c([8.0, 860.0, 360.0, 104.0]), "the voice panel");
    }

    #[test]
    fn it_comes_back_after_a_click_closes_it() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let mut s = State {
            window: Some(WINDOW),
            card: Some(CARD),
            player: Some(PLAYER),
            ..State::default()
        };
        assert!(!s.hidden(t));
        let settings = [260.0, 72.0, 1400.0, 888.0];
        s.see(settings, 0.0, 1, t);
        assert!(s.hidden(t + ms(5000)), "stays while nothing's clicked");
        // a click in the settings lays them out again
        s.clicked = Some(t + ms(6000));
        s.see(settings, 0.0, 2, t + ms(6020));
        assert!(s.hidden(t + ms(7000)));
        // the one that closes them doesn't
        s.clicked = Some(t + ms(8000));
        assert!(s.hidden(t + ms(8100)), "give it a moment");
        assert!(!s.hidden(t + ms(8400)));
        // one that fades out is laid out after its click too
        s.see(settings, 0.0, 3, t + ms(9000));
        s.clicked = Some(t + ms(9500));
        s.see(settings, 0.0, 4, t + ms(9700));
        assert!(s.hidden(t + ms(9850)));
        s.see(WINDOW, 0.0, 5, t + ms(9860));
        s.finish();
        assert!(!s.hidden(t + ms(9900)));
    }

    #[test]
    fn the_card_follows_the_frames() {
        let t = Instant::now();
        let mut s = State::default();
        s.see(WINDOW, 1.0, 1, t);
        s.see(CARD, 1.0, 1, t);
        s.finish();
        assert_eq!(s.card, Some(CARD));
        // joining a call: the voice panel shows up on it
        s.see(WINDOW, 1.0, 2, t);
        s.see([8.0, 860.0, 360.0, 104.0], 1.0, 2, t);
        s.see(CARD, 1.0, 2, t);
        s.finish();
        assert_eq!(s.card.unwrap()[1], 860.0);
        // a frame without the panel says nothing
        s.see(WINDOW, 1.0, 3, t);
        s.see([80.0, 82.0, 296.0, 878.0], 1.0, 3, t);
        s.finish();
        assert_eq!(s.card.unwrap()[1], 860.0);
        // call over
        s.see(WINDOW, 1.0, 4, t);
        s.see(CARD, 1.0, 4, t);
        s.finish();
        assert_eq!(s.card, Some(CARD));
        // another window size, not known until it's laid out there
        s.see([0.0, 0.0, 1280.0, 720.0], 1.0, 5, t);
        s.finish();
        assert_eq!(s.card, None);
    }
}
