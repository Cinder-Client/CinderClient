//! where cinder's buttons go in discord's window, every frame
//!
//! anchored on discord's views: the composer (ComposerView) and the rail items
//! (Rail*View, the top one is the discord logo). same trick as page_area: found by
//! type name, bounds read when they ask layout_bounds
//!
//! read all goes in the top bar right after back/forward (same size + spacing)
//! the composer's buttons (gift, gif, stickers, emoji) are small squares in a row on
//! its right, everything inside it gets seen while it's laid out, the file-name toggle
//! goes just left of that row
//!
//! discord only lays out what changed so a view missing from a frame can still be on
//! screen. the composer counts as gone when something else gets laid out over the
//! toggle without it. the views holding it (its "ancestors") don't count

use crate::page_area::{self, View};
use crate::switch;
use cinder_locator::Pe;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// the rail crate got renamed in 2.0.101989
const NAMES: [&str; 6] = [
    "discord_desktop_chat::chat::pane_parts::ComposerView",
    "discord_desktop_guild_rail_view::rail::tile_view::RailActionView",
    "discord_desktop_guild_rail_view::rail::tile_view::RailDmView",
    "discord_desktop_guild_rail_view::rail::tile_view::RailTileView",
    "discord_desktop_guild_rail_view::rail::tile_view::RailFolderTileView",
    "discord_desktop_guild_rail_view::rail::tile_view::RailFolderView",
];
/// same views in older builds
const OLD_NAMES: [&str; 6] = [
    "discord_desktop_chat::chat::pane_parts::ComposerView",
    "discord_desktop_guild_rail::rail::tile_view::RailActionView",
    "discord_desktop_guild_rail::rail::tile_view::RailDmView",
    "discord_desktop_guild_rail::rail::tile_view::RailTileView",
    "discord_desktop_guild_rail::rail::tile_view::RailFolderTileView",
    "discord_desktop_guild_rail::rail::tile_view::RailFolderView",
];

fn names(pe: &Pe) -> &'static [&'static str; 6] {
    let new = cinder_locator::scan::find_bytes(pe, NAMES[1].as_bytes(), &[".rdata"]);
    if new.is_empty() {
        &OLD_NAMES
    } else {
        &NAMES
    }
}
const SHORT: [&str; 6] = [
    "ComposerView",
    "RailActionView",
    "RailDmView",
    "RailTileView",
    "RailFolderTileView",
    "RailFolderView",
];
const COMPOSER: usize = 0;
const MAX_RAIL: usize = 16;

/// x, y, w, h in logical pixels from the window's top left
pub(crate) type Bounds = [f32; 4];

// locating

#[derive(Debug, Clone, PartialEq, Eq)]
struct Located {
    bounds_fn: u32,
    views: Vec<View>,
}

fn format(l: &Located) -> String {
    let mut s = format!("{:x}\n", l.bounds_fn);
    for v in &l.views {
        s += &format!(
            "{:x} {:x} {:x} {:x} {:x}\n",
            v.diag, v.request_layout, v.slot, v.prepaint, v.site
        );
    }
    s
}

fn parse(s: &str) -> Option<Located> {
    let mut lines = s.lines();
    let bounds_fn = u32::from_str_radix(lines.next()?.trim(), 16).ok()?;
    let views = lines
        .map(|l| {
            let n: Vec<u32> = l
                .split_whitespace()
                .map(|w| u32::from_str_radix(w, 16).ok())
                .collect::<Option<_>>()?;
            match n.as_slice() {
                &[diag, request_layout, slot, prepaint, site] => Some(View {
                    diag,
                    request_layout,
                    slot,
                    prepaint,
                    site,
                }),
                _ => None,
            }
        })
        .collect::<Option<Vec<_>>>()?;
    (views.len() == NAMES.len()).then_some(Located { bounds_fn, views })
}

fn locate_cached(pe: &Pe, ptr_base: u64) -> Result<Located, String> {
    switch::cached(
        pe,
        "anchors",
        || {
            let (bounds_fn, views) = page_area::locate_views(pe, ptr_base, names(pe), &SHORT)?;
            Ok(Located { bounds_fn, views })
        },
        |l| page_area::views_still_there(pe, ptr_base, l.bounds_fn, &l.views, names(pe)),
        parse,
        format,
    )
}

static RETURNS: [AtomicU64; 6] = [const { AtomicU64::new(u64::MAX) }; 6];
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();

pub(crate) fn install() -> Result<(), String> {
    INSTALLED
        .get_or_init(|| {
            let module =
                crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
            let pe = module
                .parse()
                .map_err(|e| format!("can't read Discord's image: {e}"))?;
            let t0 = Instant::now();
            let l = locate_cached(&pe, module.base as u64)?;
            page_area::install_alone()?;
            for (slot, v) in RETURNS.iter().zip(&l.views) {
                slot.store(
                    (module.base as usize + v.site as usize + 5) as u64,
                    Ordering::SeqCst,
                );
            }
            page_area::set_others(true);
            log::info!(
                "buttons: following the composer and the server rail ({} ms)",
                t0.elapsed().as_millis()
            );
            Ok(())
        })
        .clone()
}

pub(crate) fn warm_up() {
    let Some(module) = crate::image::MainModule::current() else {
        return;
    };
    let Ok(pe) = module.parse() else { return };
    if let Err(e) = locate_cached(&pe, module.base as u64) {
        log::warn!("buttons: {e}");
    }
}

// frames

#[derive(Default)]
struct Frame {
    id: u64,
    last_note: Option<Instant>,
    done: bool,
    composer: Option<Bounds>,
    /// highest first
    rail: Vec<Bounds>,
    rail_kinds: Vec<usize>,
    icons: Vec<Bounds>,
    /// small squares near the top of the window (the top bar buttons among them)
    top: Vec<Bounds>,
    /// stuff laid out over the toggle: before the composer (or without it), and after
    /// it the ones holding all of it
    over_toggle: Vec<Bounds>,
}

#[derive(Default)]
struct State {
    frame: Frame,
    scale: f32,
    composer: Option<Bounds>,
    toggle: Option<Bounds>,
    /// between the composer's buttons
    toggle_gap: f32,
    toggle_shown: bool,
    ancestors: Vec<Bounds>,
    logo: Option<Bounds>,
    /// before any scrolling
    logo_top: Option<f32>,
    /// set once a whole rail was seen, so a server tile never gets taken for it
    logo_kind: Option<usize>,
    most_rail: usize,
    top_buttons: Vec<Bounds>,
    read_all: Settle,
    /// logged once each (geometry only)
    told_toggle: bool,
    told_rail: bool,
    told_top: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    frame: Frame {
        id: 0,
        last_note: None,
        done: true,
        composer: None,
        rail: Vec::new(),
        rail_kinds: Vec::new(),
        top: Vec::new(),
        icons: Vec::new(),
        over_toggle: Vec::new(),
    },
    scale: 0.0,
    composer: None,
    toggle: None,
    toggle_gap: 0.0,
    toggle_shown: false,
    ancestors: Vec::new(),
    logo: None,
    logo_top: None,
    logo_kind: None,
    most_rail: 0,
    top_buttons: Vec::new(),
    read_all: Settle {
        at: None,
        next: None,
    },
    told_toggle: false,
    told_rail: false,
    told_top: false,
});

/// frames are further apart than this when discord's drawing isn't seen
const FRAME_GAP: Duration = Duration::from_millis(4);
const MAX_LISTED: usize = 256;

fn which(ret: u64) -> Option<usize> {
    RETURNS
        .iter()
        .position(|r| r.load(Ordering::Relaxed) == ret)
}

fn inside(a: &Bounds, b: &Bounds) -> bool {
    a[0] >= b[0] - 0.5
        && a[1] >= b[1] - 0.5
        && a[0] + a[2] <= b[0] + b[2] + 0.5
        && a[1] + a[3] <= b[1] + b[3] + 0.5
}

fn contains_point(b: &Bounds, (x, y): (f32, f32)) -> bool {
    x >= b[0] && y >= b[1] && x < b[0] + b[2] && y < b[1] + b[3]
}

fn center(b: &Bounds) -> (f32, f32) {
    (b[0] + b[2] / 2.0, b[1] + b[3] / 2.0)
}

fn same(a: &Bounds, b: &Bounds) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5)
}

/// `ret` = caller, `b` = the answer. ui thread, inside layout_bounds
///
/// # Safety
/// `window` is layout_bounds' window arg
pub(crate) unsafe fn note(ret: u64, b: Bounds, window: *const u8) {
    if b.iter().any(|v| !v.is_finite()) {
        return;
    }
    let k = which(ret);
    let scale = if k.is_some() {
        page_area::scale_of(window)
    } else {
        0.0
    };
    let Ok(mut s) = STATE.try_lock() else { return };
    let now = Instant::now();
    let id = page_area::frame();
    let new_frame = s.frame.id != id
        || s.frame
            .last_note
            .is_some_and(|t| now.duration_since(t) > FRAME_GAP);
    if new_frame {
        s.finish();
        s.frame = Frame {
            id,
            done: false,
            ..Frame::default()
        };
    }
    s.frame.last_note = Some(now);
    if scale > 0.0 && scale.is_finite() {
        s.scale = scale;
    }
    match k {
        Some(COMPOSER) => {
            // the main chat's composer is the widest one
            if s.frame.composer.is_none_or(|c| b[2] > c[2]) {
                s.frame.composer = Some(b);
            }
        }
        Some(k) => {
            if s.frame.rail.len() < MAX_RAIL && b[2] > 0.0 && b[3] > 0.0 {
                s.frame.rail.push(b);
                s.frame.rail_kinds.push(k);
            }
        }
        None => {
            if is_top_button(&b) && s.frame.top.len() < MAX_LISTED {
                s.frame.top.push(b);
            }
            if let Some(c) = s.frame.composer {
                let small = (14.0..=48.0).contains(&b[2])
                    && (14.0..=48.0).contains(&b[3])
                    && (b[2] - b[3]).abs() <= 4.0;
                if small && inside(&b, &c) && s.frame.icons.len() < MAX_LISTED {
                    s.frame.icons.push(b);
                }
                // a view that lays itself out after its children
                if inside(&c, &b) && s.frame.over_toggle.len() < MAX_LISTED {
                    s.frame.over_toggle.push(b);
                }
            } else if let Some(t) = s.toggle {
                if contains_point(&b, center(&t)) && s.frame.over_toggle.len() < MAX_LISTED {
                    s.frame.over_toggle.push(b);
                }
            }
        }
    }
}

pub(crate) fn frame_drawn() {
    if let Ok(mut s) = STATE.try_lock() {
        s.finish();
    }
}

impl State {
    /// a frame only lays out what changed: a few tiles (hover, folder opening) say
    /// nothing unless they're above it (scrolling). the logo only moves down
    /// (scrolling back) in a frame with a whole rail
    fn logo_from(&mut self, f: &Frame) -> Option<(Bounds, Option<f32>)> {
        let (top, under) = rail_top(&f.rail)?;
        let kind = f
            .rail
            .iter()
            .position(|b| same(b, &top))
            .and_then(|i| f.rail_kinds.get(i).copied());
        if self.logo_kind.is_some() && kind != self.logo_kind {
            return None;
        }
        let n = f.rail.len();
        let whole = n >= 4 && n * 4 >= self.most_rail * 3;
        let ok = match self.logo {
            Some(l) => top[1] <= l[1] + 0.5 || whole,
            None => n >= 4,
        };
        if !ok {
            return None;
        }
        if self.logo_kind.is_none() && whole {
            self.logo_kind = kind;
        }
        Some((top, under))
    }

    fn finish(&mut self) {
        if self.frame.done {
            return;
        }
        self.frame.done = true;
        let f = std::mem::take(&mut self.frame);
        self.frame.done = true;
        self.frame.id = f.id;
        self.frame.last_note = f.last_note;

        if let Some(c) = f.composer {
            let toggle = toggle_place(&c, &f.icons);
            if !self.told_toggle {
                self.told_toggle = true;
                log::info!(
                    "buttons: composer at {:.0},{:.0} {:.0}x{:.0}, {} of its buttons seen{}",
                    c[0],
                    c[1],
                    c[2],
                    c[3],
                    row_of(&c, &f.icons).len(),
                    if toggle.1 {
                        ""
                    } else {
                        " (toggle placed by default)"
                    }
                );
            }
            // the caret blinking lays out only the composer, so keep what held it across frames
            if self.composer.is_none_or(|old| !same(&old, &c)) {
                self.ancestors.clear();
            }
            for b in f.over_toggle.iter().filter(|b| inside(&c, b)) {
                if self.ancestors.len() < MAX_LISTED && !self.ancestors.iter().any(|a| same(a, b)) {
                    self.ancestors.push(*b);
                }
            }
            self.composer = Some(c);
            self.toggle_gap = row_of(&c, &f.icons)
                .first()
                .filter(|_| toggle.1)
                .map_or(4.0, |r| r[0] - (toggle.0[0] + toggle.0[2]));
            self.toggle = Some(toggle.0);
            self.toggle_shown = true;
        } else if let (true, Some(c)) = (self.toggle_shown, self.composer) {
            // gone only when something new covers all of it (another page). stuff scrolling
            // under it (messages) or inside it doesn't count
            let replaced = f
                .over_toggle
                .iter()
                .any(|b| inside(&c, b) && !self.ancestors.iter().any(|a| same(a, b)));
            if replaced {
                self.toggle_shown = false;
            }
        }

        let rail = self.logo_from(&f);
        self.most_rail = self.most_rail.max(f.rail.len());
        if let Some((logo, under)) = rail {
            self.logo = Some(logo);
            if self.logo_top.is_none_or(|t| logo[1] > t) {
                self.logo_top = Some(logo[1]);
            }
            if !self.told_rail && under.is_some() {
                self.told_rail = true;
                log::info!(
                    "buttons: top of the server rail at {:.0},{:.0} {:.0}x{:.0}, next item at {:.0} ({} items laid out)",
                    logo[0],
                    logo[1],
                    logo[2],
                    logo[3],
                    under.unwrap_or_default(),
                    f.rail.len()
                );
            }
        }

        if let Some(logo) = self.logo {
            if let Some(row) = back_forward(&f.top, logo[0], logo[0] + logo[2]) {
                if !self.told_top {
                    self.told_top = true;
                    let at: Vec<String> = row
                        .iter()
                        .map(|b| format!("{:.0},{:.0} {:.0}x{:.0}", b[0], b[1], b[2], b[3]))
                        .collect();
                    log::info!(
                        "buttons: {} buttons in the top bar above the rail: {}",
                        row.len(),
                        at.join("; ")
                    );
                }
                merge_pair(&mut self.top_buttons, row);
            }
        }
    }
}

/// a pair inside the known one (the icons in the buttons) or smaller isn't the
/// buttons, anything else is (resize, rescale)
fn merge_pair(known: &mut Vec<Bounds>, pair: [Bounds; 2]) {
    if let [a, b] = known[..] {
        let icons = inside(&pair[0], &a) && inside(&pair[1], &b);
        let smaller = pair[0][2] < a[2] - 0.5 && overlap(&pair[0], &a);
        if icons || smaller {
            return;
        }
    }
    *known = pair.to_vec();
}

fn overlap(a: &Bounds, b: &Bounds) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// only moves once the new place held for SETTLE, so it doesn't jump around while
/// discord lays out bits of the bar
#[derive(Default)]
struct Settle {
    at: Option<Bounds>,
    next: Option<(Option<Bounds>, Instant)>,
}

const SETTLE: Duration = Duration::from_millis(250);

impl Settle {
    fn see(&mut self, wanted: Option<Bounds>, now: Instant) -> Option<Bounds> {
        let same = |a: &Option<Bounds>, b: &Option<Bounds>| match (a, b) {
            (Some(a), Some(b)) => (0..4).all(|i| (a[i] - b[i]).abs() < 0.5),
            (None, None) => true,
            _ => false,
        };
        if same(&wanted, &self.at) {
            self.next = None;
        } else if self.at.is_none() {
            // first place: right away
            self.at = wanted;
            self.next = None;
        } else {
            match self.next {
                Some((n, since)) if same(&n, &wanted) => {
                    if now.duration_since(since) >= SETTLE {
                        self.at = wanted;
                        self.next = None;
                    }
                }
                _ => self.next = Some((wanted, now)),
            }
        }
        self.at
    }
}

fn is_top_button(b: &Bounds) -> bool {
    (12.0..=40.0).contains(&b[2])
        && (12.0..=40.0).contains(&b[3])
        && (b[2] - b[3]).abs() <= 6.0
        && b[1] >= -0.5
        && b[1] + b[3] <= 72.0
}

/// the bar only, above the rail and the channel list header (its banner, badges)
const TOP_BAR: f32 = 36.0;

/// back/forward: two same-size buttons side by side at the top, over the rail. the
/// biggest such pair (a button + its icon make two pairs). hover backdrops, the logo
/// and badges have no twin there
fn back_forward(top: &[Bounds], left: f32, right: f32) -> Option<[Bounds; 2]> {
    let near: Vec<Bounds> = top
        .iter()
        .copied()
        .filter(|b| {
            b[0] >= left - 0.5
                && b[0] + b[2] <= right + 0.5
                && b[1] + b[3] <= TOP_BAR
                && (16.0..=32.0).contains(&b[2])
        })
        .collect();
    let mut best: Option<[Bounds; 2]> = None;
    for a in &near {
        for b in &near {
            let twin = (a[2] - b[2]).abs() <= 1.0
                && (a[3] - b[3]).abs() <= 1.0
                && (center(a).1 - center(b).1).abs() <= 2.0;
            let gap = b[0] - (a[0] + a[2]);
            if twin && (0.0..=16.0).contains(&gap) && best.is_none_or(|p| a[2] > p[0][2]) {
                best = Some([*a, *b]);
            }
        }
    }
    best
}

/// right after back/forward, same size and spacing. without them, in the top bar
/// over the rail's left side
fn read_all_place(buttons: &[Bounds], logo: &Bounds, logo_top: f32) -> Option<Bounds> {
    let last = buttons
        .iter()
        .copied()
        .max_by(|a, b| (a[0] + a[2]).total_cmp(&(b[0] + b[2])));
    if let Some(last) = last {
        // gap between back and forward only, not to a hover backdrop
        let spacing = buttons
            .iter()
            .filter(|b| (b[2] - last[2]).abs() <= 1.0 && (b[3] - last[3]).abs() <= 1.0)
            .filter(|b| b[0] + b[2] <= last[0])
            .map(|b| last[0] - (b[0] + b[2]))
            .min_by(f32::total_cmp)
            .unwrap_or(4.0)
            .clamp(2.0, 12.0);
        return Some([last[0] + last[2] + spacing, last[1], last[2], last[3]]);
    }
    // a logo lower than the bar is a scrolled rail, not its top
    let logo_top = logo_top.min(TOP_BAR - 4.0);
    let size = (logo_top * 0.75).clamp(16.0, 28.0);
    (logo_top >= size).then(|| {
        [
            logo[0] + 8.0,
            ((logo_top - size) / 2.0).max(0.0),
            size,
            size,
        ]
    })
}

/// the logo + top of the next item. a frame with one item (a tile redrawn) says
/// nothing unless it's above the rest
fn rail_top(items: &[Bounds]) -> Option<(Bounds, Option<f32>)> {
    let top = items.iter().copied().min_by(|a, b| a[1].total_cmp(&b[1]))?;
    let under = items
        .iter()
        .filter(|b| b[1] >= top[1] + top[3] - 0.5)
        .map(|b| b[1])
        .min_by(f32::total_cmp);
    (items.len() >= 2).then_some((top, under))
}

/// rightmost row of small squares (a button and its icon count once)
fn row_of(c: &Bounds, icons: &[Bounds]) -> Vec<Bounds> {
    let mut outer: Vec<Bounds> = Vec::new();
    let mut by_size = icons.to_vec();
    by_size.sort_by(|a, b| (b[2] * b[3]).total_cmp(&(a[2] * a[3])));
    for i in by_size {
        if center(&i).0 < c[0] + c[2] * 0.5 {
            continue;
        }
        if !outer.iter().any(|o| inside(&i, o) || inside(o, &i)) {
            outer.push(i);
        }
    }
    let Some(right) = outer
        .iter()
        .copied()
        .max_by(|a, b| (a[0] + a[2]).total_cmp(&(b[0] + b[2])))
    else {
        return Vec::new();
    };
    let cy = center(&right).1;
    let mut row: Vec<Bounds> = outer
        .into_iter()
        .filter(|o| (center(o).1 - cy).abs() <= 4.0)
        .collect();
    row.sort_by(|a, b| a[0].total_cmp(&b[0]));
    // only neighbours, from the right
    let mut keep = vec![*row.last().unwrap()];
    for o in row.iter().rev().skip(1) {
        let next = keep.last().unwrap();
        if next[0] - (o[0] + o[2]) <= o[2] {
            keep.push(*o);
        } else {
            break;
        }
    }
    keep.reverse();
    keep
}

/// left of the buttons row, same size and spacing (true), or a default spot on its right (false)
fn toggle_place(c: &Bounds, icons: &[Bounds]) -> (Bounds, bool) {
    let row = row_of(c, icons);
    if row.len() >= 2 {
        let gaps: Vec<f32> = row
            .windows(2)
            .map(|w| w[1][0] - (w[0][0] + w[0][2]))
            .collect();
        let gap = gaps
            .iter()
            .copied()
            .fold(f32::MAX, f32::min)
            .clamp(0.0, 16.0);
        let first = row[0];
        return (
            [first[0] - gap - first[2], first[1], first[2], first[3]],
            true,
        );
    }
    let size = 32.0;
    let h = c[3].min(56.0);
    (
        [
            c[0] + c[2] - 16.0 - 5.0 * (size + 4.0),
            c[1] + (h - size) / 2.0,
            size,
            size,
        ],
        false,
    )
}

/// physical pixels from the client area's top left
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Places {
    pub toggle: Option<[i32; 4]>,
    pub toggle_gap: i32,
    /// the composer's middle, nothing goes left of it
    pub toggle_limit: i32,
    pub read_all: Option<[i32; 4]>,
    pub scale: f32,
}

pub(crate) fn px(b: Bounds, scale: f32) -> [i32; 4] {
    let x = (b[0] * scale).round() as i32;
    let y = (b[1] * scale).round() as i32;
    let r = ((b[0] + b[2]) * scale).round() as i32;
    let bot = ((b[1] + b[3]) * scale).round() as i32;
    [x, y, r - x, bot - y]
}

pub(crate) fn places() -> Places {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    // a frame that ended without discord's drawing being seen
    if s.frame
        .last_note
        .is_some_and(|t| t.elapsed() > Duration::from_millis(15))
    {
        s.finish();
    }
    let scale = s.scale;
    if scale <= 0.0 {
        return Places::default();
    }
    let toggle = s.toggle.filter(|_| s.toggle_shown).map(|t| px(t, scale));
    let wanted = s
        .logo
        .zip(s.logo_top)
        .and_then(|(l, t)| read_all_place(&s.top_buttons, &l, t));
    let before = s.read_all.at;
    let now_at = s.read_all.see(wanted, Instant::now());
    if before.is_some() && now_at != before {
        if let Some(b) = now_at {
            let row: Vec<String> = s
                .top_buttons
                .iter()
                .map(|b| format!("{:.0},{:.0} {:.0}x{:.0}", b[0], b[1], b[2], b[3]))
                .collect();
            log::info!(
                "buttons: Read All moved to {:.0},{:.0} (top bar: {})",
                b[0],
                b[1],
                row.join("; ")
            );
        }
    }
    let read_all = now_at.map(|r| px(r, scale));
    Places {
        toggle,
        toggle_gap: (s.toggle_gap * scale).round() as i32,
        toggle_limit: s
            .composer
            .map_or(0, |c| ((c[0] + c[2] / 2.0) * scale).round() as i32),
        read_all,
        scale,
    }
}

/// at startup if a plugin with a button is on, so discord's first frames
/// (which lay out everything) get seen
pub(crate) fn arm_at_startup() {
    let s = crate::settings::Settings::load();
    let wanted = [
        "read-all-notifications",
        "anonymise-file-names",
        "spotify-controls",
        "call-timer",
    ];
    if !wanted.iter().any(|id| s.enabled_plugins.contains(*id))
        && !crate::plugins::any_uses_top_bar()
    {
        return;
    }
    if let Err(e) = install() {
        log::warn!("buttons: {e}");
    }
}

pub(crate) fn following() -> bool {
    matches!(INSTALLED.get(), Some(Ok(())))
}

pub(crate) fn set_active(on: bool) {
    if following() {
        page_area::set_others(on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_anchor_views() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let t0 = Instant::now();
        let (bounds_fn, views) =
            page_area::locate_views(&pe, pe.image_base, names(&pe), &SHORT).unwrap();
        println!("bounds fn {bounds_fn:x} ({} ms)", t0.elapsed().as_millis());
        for (v, n) in views.iter().zip(SHORT) {
            println!("  {n}: prepaint {:x}, call {:x}", v.prepaint, v.site);
        }
        assert!(page_area::views_still_there(
            &pe,
            pe.image_base,
            bounds_fn,
            &views,
            names(&pe)
        ));
        let settings = page_area::locate(&pe, pe.image_base).unwrap();
        assert_eq!(settings.bounds_fn, bounds_fn, "the same layout_bounds");
    }

    #[test]
    fn the_toggle_goes_left_of_the_composers_buttons() {
        let c = [300.0, 900.0, 1000.0, 56.0];
        // gift, gif, stickers, emoji (32 buttons with 20 icons), the text box, upload on the left
        let mut icons = Vec::new();
        for i in 0..4 {
            let x = 1140.0 + i as f32 * 36.0;
            icons.push([x, 912.0, 32.0, 32.0]);
            icons.push([x + 6.0, 918.0, 20.0, 20.0]);
        }
        icons.push([312.0, 912.0, 32.0, 32.0]);
        let (t, measured) = toggle_place(&c, &icons);
        assert!(measured);
        assert_eq!(t, [1104.0, 912.0, 32.0, 32.0]);
        assert_eq!(row_of(&c, &icons).len(), 4);
    }

    #[test]
    fn without_its_buttons_the_toggle_has_a_default_place() {
        let c = [300.0, 900.0, 1000.0, 56.0];
        let (t, measured) = toggle_place(&c, &[]);
        assert!(!measured);
        assert!(inside(&t, &c));
    }

    #[test]
    fn the_rail_top_is_its_highest_item() {
        let logo = [12.0, 40.0, 48.0, 48.0];
        let dm = [12.0, 104.0, 48.0, 48.0];
        let server = [12.0, 160.0, 48.0, 48.0];
        assert_eq!(rail_top(&[server, logo, dm]), Some((logo, Some(104.0))));
        assert_eq!(rail_top(&[server]), None, "one tile redrawn");
    }

    fn rail_frame(items: &[(usize, Bounds)]) -> Frame {
        Frame {
            id: 1,
            rail: items.iter().map(|i| i.1).collect(),
            rail_kinds: items.iter().map(|i| i.0).collect(),
            ..Frame::default()
        }
    }

    #[test]
    fn a_few_tiles_redrawn_are_never_the_logo() {
        let tile = |y: f32| (3, [0.0, y, 80.0, 40.0]);
        let mut s = State::default();
        // whole rail: the logo, then servers
        let mut whole = vec![(1, [0.0, 32.0, 80.0, 40.0])];
        whole.extend((0..15).map(|i| tile(83.0 + 51.0 * i as f32)));
        s.frame = rail_frame(&whole);
        s.finish();
        assert_eq!(s.logo.unwrap()[1], 32.0);
        // five tiles further down redrawn (folder opening): the logo stays
        s.frame = rail_frame(
            &(4..9)
                .map(|i| tile(83.0 + 51.0 * i as f32))
                .collect::<Vec<_>>(),
        );
        s.finish();
        assert_eq!(s.logo.unwrap()[1], 32.0);
        assert_eq!(s.logo_top, Some(32.0));
        // scrolled down 100 (whole rail again): moves up, and back
        let moved = |d: f32| {
            whole
                .iter()
                .map(|&(k, b)| (k, [b[0], b[1] + d, b[2], b[3]]))
                .collect::<Vec<_>>()
        };
        s.frame = rail_frame(&moved(-100.0));
        s.finish();
        assert_eq!(s.logo.unwrap()[1], -68.0);
        s.frame = rail_frame(&moved(0.0));
        s.finish();
        assert_eq!(s.logo.unwrap()[1], 32.0);
    }

    #[test]
    fn read_all_goes_after_the_top_bar_buttons() {
        let logo = [0.0, 32.0, 80.0, 40.0];
        // back and forward (button + icon each) and a wide title element elsewhere
        let back = [12.0, 4.0, 24.0, 24.0];
        let fwd = [40.0, 4.0, 24.0, 24.0];
        let seen = [
            back,
            [16.0, 8.0, 16.0, 16.0],
            fwd,
            [44.0, 8.0, 16.0, 16.0],
            [700.0, 4.0, 24.0, 24.0],
        ];
        let row = back_forward(&seen, logo[0], logo[0] + logo[2]).unwrap();
        assert_eq!(row, [back, fwd]);
        let r = read_all_place(&row, &logo, 32.0).unwrap();
        assert_eq!(r, [68.0, 4.0, 24.0, 24.0]);
        // a bigger element behind the first: same
        let r2 = read_all_place(&[[0.0, 0.0, 32.0, 32.0], back, fwd], &logo, 32.0).unwrap();
        assert_eq!(r2, r);
        // none seen: over the rail's left side, in the top bar
        let r = read_all_place(&[], &logo, 32.0).unwrap();
        assert!(r[1] >= 0.0 && r[1] + r[3] <= 32.0 && r[0] >= 0.0);
    }

    #[test]
    fn the_composer_goes_away_when_something_covers_the_toggle() {
        let mut s = State::default();
        let c = [300.0, 900.0, 1000.0, 56.0];
        let root = [0.0, 0.0, 1600.0, 1000.0];
        s.toggle = Some([1104.0, 912.0, 32.0, 32.0]);
        s.frame = Frame {
            id: 1,
            composer: Some(c),
            over_toggle: vec![root],
            ..Frame::default()
        };
        s.finish();
        assert!(s.toggle_shown);
        // the window again (an ancestor): still there
        s.frame = Frame {
            id: 2,
            over_toggle: vec![root],
            ..Frame::default()
        };
        s.finish();
        assert!(s.toggle_shown);
        // something inside the composer: still there
        s.frame = Frame {
            id: 3,
            over_toggle: vec![[310.0, 905.0, 900.0, 46.0]],
            ..Frame::default()
        };
        s.finish();
        assert!(s.toggle_shown);
        // a message scrolling under it: still there
        s.frame = Frame {
            id: 4,
            over_toggle: vec![[300.0, 890.0, 1000.0, 60.0]],
            ..Frame::default()
        };
        s.finish();
        assert!(s.toggle_shown);
        // the caret blinking, then the window again (hover elsewhere): still there
        s.frame = Frame {
            id: 5,
            composer: Some(c),
            ..Frame::default()
        };
        s.finish();
        s.frame = Frame {
            id: 6,
            over_toggle: vec![root],
            ..Frame::default()
        };
        s.finish();
        assert!(s.toggle_shown);
        // another page over it: gone
        s.frame = Frame {
            id: 7,
            over_toggle: vec![root, [280.0, 60.0, 1300.0, 940.0]],
            ..Frame::default()
        };
        s.finish();
        assert!(!s.toggle_shown);
    }

    #[test]
    fn what_holds_the_composer_after_it_is_an_ancestor_too() {
        let mut s = State::default();
        let c = [300.0, 900.0, 1000.0, 56.0];
        let pane = [280.0, 60.0, 1300.0, 940.0];
        s.toggle = Some([1104.0, 912.0, 32.0, 32.0]);
        s.frame = Frame {
            id: 1,
            done: false,
            ..Frame::default()
        };
        let note = |s: &mut State, b: Bounds, composer: bool| {
            if composer {
                s.frame.composer = Some(b);
            } else if let Some(c) = s.frame.composer {
                if inside(&c, &b) {
                    s.frame.over_toggle.push(b);
                }
            }
        };
        note(&mut s, c, true);
        note(&mut s, pane, false);
        s.finish();
        assert!(s.toggle_shown);
        s.frame = Frame {
            id: 2,
            over_toggle: vec![pane],
            ..Frame::default()
        };
        s.finish();
        assert!(s.toggle_shown);
    }

    #[test]
    fn a_partial_frame_doesnt_move_read_all() {
        let (back, fwd) = ([12.0, 4.0, 24.0, 24.0], [44.0, 4.0, 24.0, 24.0]);
        let logo = [0.0, 32.0, 80.0, 40.0];
        let (l, r) = (logo[0], logo[0] + logo[2]);
        let mut known = Vec::new();
        let pair = back_forward(&[[0.0, 0.0, 32.0, 32.0], back, fwd], l, r).unwrap();
        merge_pair(&mut known, pair);
        let at = read_all_place(&known, &logo, 32.0);
        assert_eq!(at, Some([76.0, 4.0, 24.0, 24.0]));
        // what discord laid out of the top bar while switching servers/dms (from a log),
        // none of it is a back/forward pair
        let frames: [&[Bounds]; 5] = [
            &[[20.0, 32.0, 40.0, 40.0], [20.0, 32.0, 40.0, 40.0]],
            &[[8.0, 0.0, 32.0, 32.0], [44.0, 4.0, 24.0, 24.0]],
            &[
                [20.0, 32.0, 40.0, 40.0],
                [20.0, 32.0, 40.0, 40.0],
                [61.0, 44.0, 16.0, 16.0],
            ],
            &[
                [20.0, 10.0, 40.0, 40.0],
                [20.0, 32.0, 40.0, 40.0],
                [61.0, 55.0, 16.0, 16.0],
            ],
            &[back],
        ];
        for f in frames {
            if let Some(p) = back_forward(f, l, r) {
                merge_pair(&mut known, p);
            }
        }
        assert_eq!(known, vec![back, fwd]);
        assert_eq!(read_all_place(&known, &logo, 32.0), at);
        // the icons inside the buttons are a pair too, but not the buttons
        merge_pair(
            &mut known,
            [[16.0, 8.0, 16.0, 16.0], [48.0, 8.0, 16.0, 16.0]],
        );
        assert_eq!(known, vec![back, fwd]);
        let moved = [[12.0, 6.0, 24.0, 24.0], [44.0, 6.0, 24.0, 24.0]];
        merge_pair(&mut known, moved);
        assert_eq!(known, moved.to_vec());
        // a backdrop near the arrows doesn't change the spacing
        let with_backdrop = [[8.0, 0.0, 32.0, 32.0], back, fwd];
        assert_eq!(read_all_place(&with_backdrop, &logo, 32.0), at);
        // a logo far down (scrolled rail) doesn't drag the default spot out of the bar
        let r = read_all_place(&[], &[0.0, 483.0, 80.0, 50.0], 483.0).unwrap();
        assert!(r[1] + r[3] <= TOP_BAR);
    }

    #[test]
    fn a_place_settles_before_it_changes() {
        let t0 = Instant::now();
        let (a, b) = ([76.0, 4.0, 24.0, 24.0], [40.0, 4.0, 24.0, 24.0]);
        let mut s = Settle::default();
        assert_eq!(
            s.see(Some(a), t0),
            Some(a),
            "the first place is taken straight away"
        );
        // a blip somewhere else and back doesn't move it
        assert_eq!(s.see(Some(b), t0 + Duration::from_millis(16)), Some(a));
        assert_eq!(s.see(Some(a), t0 + Duration::from_millis(32)), Some(a));
        // a new place that holds does
        assert_eq!(s.see(Some(b), t0 + Duration::from_millis(100)), Some(a));
        assert_eq!(s.see(Some(b), t0 + Duration::from_millis(200)), Some(a));
        assert_eq!(s.see(Some(b), t0 + Duration::from_millis(400)), Some(b));
    }
}
