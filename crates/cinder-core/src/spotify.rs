//! spotify controls: what's playing, for the player above the user panel
//!
//! all of it comes from windows' media sessions (what the volume flyout shows), which
//! the spotify app fills in. no login, no token, nothing sent anywhere. only a session
//! of the spotify app counts, not a browser tab. what's playing never gets logged

use crate::com::{self, Com, Obj};
use crate::switch::Switch;
use crate::winrt::{self, check, combase, HString};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::core::{GUID, HRESULT};

static ON: AtomicBool = AtomicBool::new(false);
static HOLDERS: Switch = Switch::new(&ON);
static NOW: Mutex<Option<Arc<Track>>> = Mutex::new(None);
static SENDER: OnceLock<Result<SyncSender<Msg>, String>> = OnceLock::new();

const EVERY: Duration = Duration::from_millis(500);
/// after a click, until windows has the new state
const AFTER_CLICK: Duration = Duration::from_millis(150);
const PATIENCE: Duration = Duration::from_secs(2);
/// a new song's cover can come a moment after its title
const COVER_TRIES: u32 = 8;
const MAX_COVER: usize = 8 << 20;
pub(crate) const COVER: usize = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    PlayPause,
    Next,
    Previous,
    Shuffle(bool),
    Repeat(Repeat),
    Seek(Duration),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeat {
    Off,
    /// the playlist or album
    All,
    One,
}

impl Repeat {
    /// windows' MediaPlaybackAutoRepeatMode: none, track, list
    fn from_windows(v: i32) -> Repeat {
        match v {
            1 => Repeat::One,
            2 => Repeat::All,
            _ => Repeat::Off,
        }
    }

    fn to_windows(self) -> i32 {
        match self {
            Repeat::Off => 0,
            Repeat::One => 1,
            Repeat::All => 2,
        }
    }

    /// what a click on the button does
    pub fn next(self) -> Repeat {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
}

enum Msg {
    Wake,
    Do(Command),
}

/// COVER x COVER straight rgba
pub(crate) struct Cover {
    pub id: u64,
    pub px: Vec<[u8; 4]>,
}

#[derive(Clone)]
pub(crate) struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    /// none = can't be changed (ads, some radios)
    pub shuffle: Option<bool>,
    pub repeat: Option<Repeat>,
    /// at `at`
    position: Duration,
    pub length: Duration,
    at: Instant,
    pub cover: Option<Arc<Cover>>,
}

impl Track {
    pub fn position(&self) -> Duration {
        let run = if self.playing {
            self.at.elapsed()
        } else {
            Duration::ZERO
        };
        (self.position + run).min(self.length)
    }

    #[cfg(test)]
    pub fn sample(title: &str, artist: &str, playing: bool, cover: Option<Arc<Cover>>) -> Track {
        Track {
            title: title.into(),
            artist: artist.into(),
            album: "An Album".into(),
            playing,
            can_next: true,
            can_previous: true,
            can_seek: true,
            shuffle: Some(true),
            repeat: Some(Repeat::Off),
            position: Duration::from_secs(80),
            length: Duration::from_secs(200),
            at: Instant::now(),
            cover,
        }
    }
}

// windows' media sessions, ids and slots from Windows.Media.winmd

const MANAGER: &str = "Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager";
const IID_MANAGER_STATICS: GUID = GUID::from_u128(0x2050c4ee_11a0_57de_aed7_c97c70338245);
const REQUEST_ASYNC: usize = 6;
const GET_SESSIONS: usize = 7;
const VIEW_GET_AT: usize = 6;
const VIEW_SIZE: usize = 7;
const SESSION_APP: usize = 6;
const SESSION_PROPERTIES: usize = 7;
const SESSION_TIMELINE: usize = 8;
const SESSION_PLAYBACK: usize = 9;
const SESSION_NEXT: usize = 16;
const SESSION_PREVIOUS: usize = 17;
const SESSION_TOGGLE: usize = 20;
const SESSION_REPEAT: usize = 21;
const SESSION_SHUFFLE: usize = 23;
const SESSION_SEEK: usize = 24;
const PROPERTIES_TITLE: usize = 6;
const PROPERTIES_ARTIST: usize = 9;
const PROPERTIES_ALBUM: usize = 10;
const PROPERTIES_THUMBNAIL: usize = 15;
const TIMELINE_END: usize = 7;
const TIMELINE_POSITION: usize = 10;
const TIMELINE_UPDATED: usize = 11;
const PLAYBACK_CONTROLS: usize = 6;
const PLAYBACK_STATUS: usize = 7;
const PLAYBACK_REPEAT: usize = 9;
const PLAYBACK_SHUFFLE: usize = 11;
/// IReference<T>
const REFERENCE_VALUE: usize = 6;
const PLAYING: i32 = 4;
const CONTROLS_NEXT: usize = 12;
const CONTROLS_PREVIOUS: usize = 13;
const CONTROLS_SHUFFLE: usize = 17;
const CONTROLS_REPEAT: usize = 18;
const CONTROLS_SEEK: usize = 20;
const OPEN_READ_ASYNC: usize = 6;
const IID_STREAM: GUID = GUID::from_u128(0x0000000c_0000_0000_c000_000000000046);
const STREAM_READ: usize = 3;

fn manager() -> Result<Com, String> {
    let c = combase()?;
    unsafe {
        let class = HString::new(c, MANAGER)?;
        let mut f: Obj = std::ptr::null_mut();
        check(
            (c.factory)(class.0, &IID_MANAGER_STATICS, &mut f),
            "Windows' media sessions",
        )?;
        let f = winrt::out(f, "Windows' media sessions")?;
        let op = winrt::object(f.0, REQUEST_ASYNC, "asking for media sessions")?;
        winrt::wait(&op, PATIENCE, "asking for media sessions")
    }
}

fn is_spotify(app: &str) -> bool {
    app.to_ascii_lowercase().contains("spotify")
}

fn session(manager: &Com, wanted: fn(&str) -> bool) -> Result<Option<Com>, String> {
    unsafe {
        let all = winrt::object(manager.0, GET_SESSIONS, "listing media sessions")?;
        let get: unsafe extern "system" fn(Obj, u32, *mut Obj) -> HRESULT =
            com::method(all.0, VIEW_GET_AT);
        for i in 0..winrt::value::<u32>(all.0, VIEW_SIZE)? {
            let mut s: Obj = std::ptr::null_mut();
            // one can close while going through them
            if get(all.0, i, &mut s) < 0 || s.is_null() {
                continue;
            }
            let s = Com(s);
            if winrt::string(s.0, SESSION_APP).is_ok_and(|app| wanted(&app)) {
                return Ok(Some(s));
            }
        }
    }
    Ok(None)
}

/// 100ns since 1601
fn filetime_now() -> i64 {
    const TO_1970: i64 = 116_444_736_000_000_000;
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    TO_1970 + (d.as_nanos() / 100) as i64
}

fn ticks(v: i64) -> Duration {
    Duration::from_micros(v.max(0) as u64 / 10)
}

/// spotify writes its position now and then, the rest is time passed since
fn position(at: i64, updated: i64, end: i64, now: i64, playing: bool) -> Duration {
    // never written: year 1601
    const A_DAY: i64 = 24 * 3600 * 10_000_000;
    let run = now.saturating_sub(updated);
    let run = if playing && (0..A_DAY).contains(&run) {
        run
    } else {
        0
    };
    ticks(at.saturating_add(run).min(end.max(0)))
}

/// the cover gets read separately, the Com is the properties it's in
fn read(s: &Com) -> Result<(Track, Com), String> {
    unsafe {
        let op = winrt::object(s.0, SESSION_PROPERTIES, "asking what's playing")?;
        let props = winrt::wait(&op, PATIENCE, "asking what's playing")?;
        let playback = winrt::object(s.0, SESSION_PLAYBACK, "the playback state")?;
        let playing = winrt::value::<i32>(playback.0, PLAYBACK_STATUS)? == PLAYING;
        let controls = winrt::object(playback.0, PLAYBACK_CONTROLS, "the controls")?;
        let can = |slot| winrt::value::<u8>(controls.0, slot).is_ok_and(|v| v != 0);
        let shuffle = winrt::object(playback.0, PLAYBACK_SHUFFLE, "shuffle")
            .and_then(|r| winrt::value::<u8>(r.0, REFERENCE_VALUE))
            .unwrap_or(0);
        let repeat = winrt::object(playback.0, PLAYBACK_REPEAT, "repeat")
            .and_then(|r| winrt::value::<i32>(r.0, REFERENCE_VALUE))
            .unwrap_or(0);
        let (mut at, mut length) = (Duration::ZERO, Duration::ZERO);
        if let Ok(t) = winrt::object(s.0, SESSION_TIMELINE, "the position") {
            let get = |slot| winrt::value::<i64>(t.0, slot).unwrap_or(0);
            let end = get(TIMELINE_END);
            length = ticks(end);
            at = position(
                get(TIMELINE_POSITION),
                get(TIMELINE_UPDATED),
                end,
                filetime_now(),
                playing,
            );
        }
        let track = Track {
            title: winrt::string(props.0, PROPERTIES_TITLE)?,
            artist: winrt::string(props.0, PROPERTIES_ARTIST).unwrap_or_default(),
            album: winrt::string(props.0, PROPERTIES_ALBUM).unwrap_or_default(),
            playing,
            can_next: can(CONTROLS_NEXT),
            can_previous: can(CONTROLS_PREVIOUS),
            can_seek: can(CONTROLS_SEEK),
            shuffle: can(CONTROLS_SHUFFLE).then_some(shuffle != 0),
            repeat: can(CONTROLS_REPEAT).then(|| Repeat::from_windows(repeat)),
            position: at,
            length,
            at: Instant::now(),
            cover: None,
        };
        Ok((track, props))
    }
}

fn cover_bytes(props: &Com) -> Result<Vec<u8>, String> {
    type OverStream = unsafe extern "system" fn(Obj, *const GUID, *mut Obj) -> HRESULT;
    unsafe {
        let r = winrt::object(props.0, PROPERTIES_THUMBNAIL, "the cover")?;
        let op = winrt::object(r.0, OPEN_READ_ASYNC, "opening the cover")?;
        let ras = winrt::wait(&op, PATIENCE, "opening the cover")?;
        let over = std::mem::transmute::<usize, OverStream>(com::proc_address(
            "shcore.dll",
            b"CreateStreamOverRandomAccessStream\0",
        )?);
        let mut s: Obj = std::ptr::null_mut();
        check(over(ras.0, &IID_STREAM, &mut s), "reading the cover")?;
        let s = winrt::out(s, "reading the cover")?;
        let read: unsafe extern "system" fn(Obj, *mut u8, u32, *mut u32) -> HRESULT =
            com::method(s.0, STREAM_READ);
        let mut bytes = Vec::new();
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut n = 0u32;
            check(
                read(s.0, buf.as_mut_ptr(), buf.len() as u32, &mut n),
                "reading the cover",
            )?;
            if n == 0 {
                return Ok(bytes);
            }
            bytes.extend_from_slice(&buf[..(n as usize).min(buf.len())]);
            if bytes.len() > MAX_COVER {
                return Err("the cover is too big".into());
            }
        }
    }
}

/// spotify can hand windows a 300x300 card: the cover at 33,0 234x234 and its logo
/// under it, with plain sides
fn is_card(img: &image::RgbaImage) -> bool {
    img.dimensions() == (300, 300)
        && [4u32, 16, 28, 272, 284, 296].iter().all(|&x| {
            let first = img.get_pixel(4, 0);
            (0..300).step_by(10).all(|y| img.get_pixel(x, y) == first)
        })
}

fn decode_cover(bytes: &[u8]) -> Result<Vec<[u8; 4]>, String> {
    use image::imageops;
    let mut r = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(96 << 20);
    r.limits(limits);
    let mut img = r.decode().map_err(|e| e.to_string())?.to_rgba8();
    if is_card(&img) {
        img = imageops::crop_imm(&img, 34, 1, 232, 232).to_image();
    }
    let (w, h) = img.dimensions();
    let side = w.min(h);
    let img = imageops::crop_imm(&img, (w - side) / 2, (h - side) / 2, side, side).to_image();
    let img = imageops::resize(
        &img,
        COVER as u32,
        COVER as u32,
        imageops::FilterType::Triangle,
    );
    Ok(img.pixels().map(|p| p.0).collect())
}

pub(crate) fn cover(px: Vec<[u8; 4]>) -> Arc<Cover> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    Arc::new(Cover {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        px,
    })
}

#[derive(Default)]
struct Player {
    manager: Option<Com>,
    session: Option<Com>,
    /// title and artist the cover belongs to
    song: (String, String),
    cover: Option<Arc<Cover>>,
    cover_tries: u32,
    told: bool,
}

impl Player {
    fn poll(&mut self) -> Result<Option<Track>, String> {
        if self.manager.is_none() {
            self.manager = Some(manager()?);
        }
        let Some(m) = &self.manager else {
            return Ok(None);
        };
        self.session = session(m, is_spotify)?;
        let Some(s) = &self.session else {
            return Ok(None);
        };
        let (mut track, props) = read(s)?;
        // between songs and right after spotify starts
        if track.title.is_empty() {
            return Ok(None);
        }
        let song = (track.title.clone(), track.artist.clone());
        if song != self.song {
            self.song = song;
            self.cover = None;
            self.cover_tries = 0;
        }
        if self.cover.is_none() && self.cover_tries < COVER_TRIES {
            self.cover_tries += 1;
            if let Ok(px) = cover_bytes(&props).and_then(|b| decode_cover(&b)) {
                self.cover = Some(cover(px));
            }
        }
        track.cover = self.cover.clone();
        Ok(Some(track))
    }

    fn run(&self, c: Command) -> Result<(), String> {
        let Some(s) = &self.session else {
            return Ok(());
        };
        /// a call with one arg. it carries on without anyone waiting for it
        unsafe fn with<T>(s: &Com, slot: usize, arg: T) -> Result<(), String> {
            let f: unsafe extern "system" fn(Obj, T, *mut Obj) -> HRESULT = com::method(s.0, slot);
            let mut op: Obj = std::ptr::null_mut();
            check(f(s.0, arg, &mut op), "telling Spotify")?;
            winrt::out(op, "telling Spotify").map(drop)
        }
        let plain = |slot| unsafe { winrt::object(s.0, slot, "telling Spotify").map(drop) };
        match c {
            Command::PlayPause => plain(SESSION_TOGGLE),
            Command::Next => plain(SESSION_NEXT),
            Command::Previous => plain(SESSION_PREVIOUS),
            Command::Shuffle(on) => unsafe { with(s, SESSION_SHUFFLE, on as u8) },
            Command::Repeat(r) => unsafe { with(s, SESSION_REPEAT, r.to_windows()) },
            Command::Seek(to) => unsafe { with(s, SESSION_SEEK, (to.as_micros() * 10) as i64) },
        }
    }
}

fn set_now(t: Option<Track>) {
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = t.map(Arc::new);
}

fn worker(rx: Receiver<Msg>) {
    if let Err(e) = winrt::init_thread() {
        log::warn!("spotify: {e}");
        return;
    }
    let mut p = Player::default();
    loop {
        if !showing() {
            p = Player::default();
            set_now(None);
            match rx.recv() {
                Ok(_) => continue,
                Err(_) => return,
            }
        }
        match p.poll() {
            Ok(t) => {
                p.told = false;
                set_now(t);
            }
            Err(e) => {
                // spotify closing halfway through ends up here too, start fresh
                if !p.told {
                    p.told = true;
                    log::warn!("spotify: {e}");
                }
                p.manager = None;
                p.session = None;
                set_now(None);
            }
        }
        match rx.recv_timeout(EVERY) {
            Ok(Msg::Do(c)) => {
                if let Err(e) = p.run(c) {
                    log::warn!("spotify: {e}");
                }
                std::thread::sleep(AFTER_CLICK);
            }
            Ok(Msg::Wake) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn sender() -> Result<&'static SyncSender<Msg>, String> {
    SENDER
        .get_or_init(|| {
            let (tx, rx) = sync_channel(16);
            std::thread::Builder::new()
                .name("cinder-spotify".into())
                .spawn(move || {
                    if crate::breaker::guard("spotify.thread", || worker(rx)).is_err() {
                        set_now(None);
                    }
                })
                .map_err(|e| format!("can't start the Spotify player: {e}"))?;
            Ok(tx)
        })
        .as_ref()
        .map_err(|e| e.clone())
}

pub(crate) fn send(c: Command) {
    if let Ok(tx) = sender() {
        let _ = tx.try_send(Msg::Do(c));
    }
}

/// brings spotify's window up
pub(crate) fn open_app() {
    if let Err(e) = std::process::Command::new("explorer.exe")
        .arg("spotify:")
        .spawn()
    {
        log::warn!("spotify: can't open it: {e}");
    }
}

pub(crate) fn now() -> Option<Arc<Track>> {
    if !showing() {
        return None;
    }
    NOW.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn showing() -> bool {
    ON.load(Ordering::Relaxed)
}

pub(crate) fn set_on(by: &str, on: bool) -> Result<(), String> {
    if on {
        crate::buttons::start()
            .map_err(|e| format!("can't show Spotify in this version of Discord: {e}"))?;
        sender()?;
    }
    if let Some(now) = HOLDERS.set(by, on) {
        if now {
            let folded = crate::settings::Settings::load().spotify_folded;
            FOLDED.store(folded, Ordering::Relaxed);
            let _ = sender()?.try_send(Msg::Wake);
        }
        log::info!("spotify: {}", if now { "on" } else { "off" });
    }
    Ok(())
}

static COMPACT: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_compact(on: bool) {
    COMPACT.store(on, Ordering::Relaxed);
}

pub(crate) fn compact() -> bool {
    COMPACT.load(Ordering::Relaxed)
}

static FOLDED: AtomicBool = AtomicBool::new(false);

/// just the seek bar
pub(crate) fn folded() -> bool {
    FOLDED.load(Ordering::Relaxed)
}

/// saved
pub(crate) fn set_folded(on: bool) {
    FOLDED.store(on, Ordering::Relaxed);
    let mut s = crate::settings::Settings::load();
    s.spotify_folded = on;
    if let Err(e) = s.save() {
        log::warn!("spotify: couldn't save the arrow: {e}");
    }
}

pub(crate) fn release(by: &str) {
    let _ = set_on(by, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_spotify_app() {
        assert!(is_spotify("Spotify.exe"));
        assert!(is_spotify("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"));
        assert!(!is_spotify("chrome.exe") && !is_spotify("MSEdge"));
    }

    #[test]
    fn the_position_runs_on_while_playing() {
        const S: i64 = 10_000_000;
        let now = filetime_now();
        let at = |updated, playing| position(30 * S, updated, 200 * S, now, playing).as_secs();
        assert_eq!(at(now - 10 * S, true), 40);
        assert_eq!(at(now - 10 * S, false), 30);
        assert_eq!(at(0, true), 30, "never written");
        assert_eq!(at(now - 900 * S, true), 200, "never past the end");
        assert!(now > 133_000_000_000_000_000, "after 2022");
    }

    #[test]
    fn position_and_repeat() {
        let t = Track::sample("a", "b", false, None);
        assert_eq!(t.position(), Duration::from_secs(80));
        let mut none = t.clone();
        none.length = Duration::ZERO;
        assert_eq!(none.position(), Duration::ZERO);
        for r in [Repeat::Off, Repeat::All, Repeat::One] {
            assert_eq!(Repeat::from_windows(r.to_windows()), r);
            assert_eq!(r.next().next().next(), r);
        }
    }

    fn png(img: &image::RgbaImage) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn covers_are_cut_out_of_spotifys_card() {
        let red = image::Rgba([200, 0, 0, 255]);
        let card = image::RgbaImage::from_fn(300, 300, |x, y| {
            if (33..267).contains(&x) && y < 234 {
                red
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        });
        assert!(is_card(&card));
        let px = decode_cover(&png(&card)).unwrap();
        assert_eq!(px.len(), COVER * COVER);
        assert!(px.iter().all(|p| *p == red.0), "nothing of the card left");
        // a plain cover stays whole
        let plain =
            image::RgbaImage::from_fn(300, 300, |x, y| image::Rgba([x as u8, y as u8, 7, 255]));
        assert!(!is_card(&plain));
        assert!(decode_cover(b"not a picture").is_err());
    }

    /// reads whatever plays on this pc through the same code, changes nothing
    #[test]
    #[ignore = "needs something playing"]
    fn live_media_sessions() {
        winrt::init_thread().unwrap();
        let m = manager().unwrap();
        let spotify = session(&m, is_spotify).unwrap();
        println!("spotify: {}", spotify.is_some());
        let Some(s) = spotify.or_else(|| session(&m, |_| true).unwrap()) else {
            println!("nothing has a media session");
            return;
        };
        let (t, props) = read(&s).unwrap();
        println!(
            "title {} chars, artist {} chars, album {} chars, playing {}, {:?} of {:?}, next {} previous {} seek {} shuffle {:?} repeat {:?}",
            t.title.chars().count(),
            t.artist.chars().count(),
            t.album.chars().count(),
            t.playing,
            t.position,
            t.length,
            t.can_next,
            t.can_previous,
            t.can_seek,
            t.shuffle,
            t.repeat
        );
        let bytes = cover_bytes(&props);
        println!("cover: {:?}", bytes.as_ref().map(Vec::len));
        if let Ok(b) = bytes {
            assert_eq!(decode_cover(&b).unwrap().len(), COVER * COVER);
        }
    }
}
