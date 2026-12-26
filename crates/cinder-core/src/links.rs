//! clean links: tracking bits come off links pasted into discord (?si=, utm_..., fbclid)
//!
//! discord reads pasted text with user32 GetClipboardData. while on, its import slot
//! points here: text with a link carrying tracking comes back cleaned, as a copy of
//! mine. the clipboard itself stays as it was, and only discord's own calls come here
//!
//! what comes off: TRACKING on any site, plus each site's own (youtube si/feature/pp,
//! spotify si, x s/t, tiktok's share bits...). amazon product links can get cut down to
//! /dp/<id>. only the number of links cleaned ever gets logged

use crate::switch::Switch;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};

const CF_UNICODETEXT: u32 = 13;
/// bigger pastes go through as they are
const MAX_TEXT: usize = 256 * 1024;
pub(crate) const MAX_ALSO: usize = 50;
const MAX_NAME: usize = 64;

/// off everywhere
const TRACKING: &[&str] = &[
    "utm_*",
    "fbclid",
    "gclid",
    "gclsrc",
    "dclid",
    "gbraid",
    "wbraid",
    "msclkid",
    "yclid",
    "mc_cid",
    "mc_eid",
    "igshid",
    "igsh",
    "_hsenc",
    "_hsmi",
    "__hssc",
    "__hstc",
    "__hsfp",
    "hsctatracking",
    "mkt_tok",
    "oly_anon_id",
    "oly_enc_id",
    "rb_clickid",
    "s_cid",
    "vero_conv",
    "vero_id",
    "wickedid",
    "ttclid",
    "twclid",
    "li_fat_id",
    "srsltid",
    "_gl",
    "ref_src",
    "ref_url",
    "si",
];

/// off on these sites only, where they're just tracking
const PER_SITE: &[(&[&str], &[&str])] = &[
    (
        &["youtube.com", "youtu.be"],
        &["feature", "pp", "embeds_referring_euri", "source_ve_path"],
    ),
    (&["spotify.com"], &["context", "nd", "go", "sp_cid"]),
    (&["x.com", "twitter.com"], &["s", "t"]),
    (
        &["tiktok.com"],
        &[
            "_r",
            "_t",
            "is_from_webapp",
            "is_copy_url",
            "sender_device",
            "sender_web_id",
            "share_app_id",
            "share_item_id",
            "share_link_id",
            "social_sharing",
            "tt_from",
            "u_code",
            "timestamp",
            "user_id",
            "sec_user_id",
            "checksum",
            "refer",
            "enter_from",
            "web_id",
            "q_id",
        ],
    ),
    (&["instagram.com"], &["img_index"]),
    (&["reddit.com"], &["share_id", "ref", "ref_source", "rdt"]),
    (
        &["facebook.com", "fb.watch"],
        &[
            "mibextid",
            "rdid",
            "share_url",
            "sfnsn",
            "__tn__",
            "__cft__[0]",
        ],
    ),
    (
        &["linkedin.com"],
        &[
            "trk",
            "trackingid",
            "lipi",
            "midtoken",
            "midsig",
            "trkemail",
            "eid",
        ],
    ),
    (
        &["google.com"],
        &[
            "ved", "ei", "sxsrf", "gs_lcrp", "aqs", "oq", "sca_esv", "sca_upv", "uact", "iflsig",
            "sourceid", "gs_lp",
        ],
    ),
    (
        &["bing.com"],
        &[
            "form", "cvid", "sp", "ghc", "qs", "pq", "sc", "sk", "ghsh", "ghacc",
        ],
    ),
    (&["twitch.tv"], &["tt_medium", "tt_content"]),
    (&["soundcloud.com"], &["si", "ref", "p", "c"]),
];

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Options {
    /// more parameter names, "ref_*" = anything starting with ref_
    pub also: Vec<String>,
    pub shorten_amazon: bool,
    pub notice: bool,
}

/// lowercase, no "www."-like front
fn site(host: &str) -> String {
    let h = host.to_ascii_lowercase();
    let h = h.split(':').next().unwrap_or_default().to_string();
    for front in [
        "www.", "m.", "mobile.", "music.", "vm.", "vt.", "open.", "old.", "new.",
    ] {
        if let Some(rest) = h.strip_prefix(front) {
            return rest.to_string();
        }
    }
    h
}

fn on_site(site: &str, domain: &str) -> bool {
    site == domain || site.ends_with(&format!(".{domain}"))
}

fn matches(name: &str, pattern: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(start) => name.starts_with(start),
        None => name == pattern,
    }
}

fn tracking(site: &str, name: &str, o: &Options) -> bool {
    let name = name.to_ascii_lowercase();
    TRACKING.iter().any(|p| matches(&name, p))
        || o.also.iter().any(|p| matches(&name, p))
        || PER_SITE.iter().any(|(sites, names)| {
            sites.iter().any(|d| on_site(site, d)) && names.contains(&name.as_str())
        })
}

/// amazon.<anything>/.../dp/<10 letters or digits> -> amazon.<anything>/dp/<id>
fn amazon(scheme_host: &str, site: &str, path: &str) -> Option<String> {
    if !site.split('.').next().is_some_and(|l| l == "amazon") {
        return None;
    }
    let parts: Vec<&str> = path.split('/').collect();
    let id = parts.windows(2).find_map(|w| {
        (matches!(w[0], "dp" | "product")
            && w[1].len() == 10
            && w[1].bytes().all(|b| b.is_ascii_alphanumeric()))
        .then_some(w[1])
    })?;
    Some(format!("{scheme_host}/dp/{id}"))
}

/// the same link without its tracking, none if there was nothing to take off
pub(crate) fn clean_url(url: &str, o: &Options) -> Option<String> {
    let (rest, fragment) = match url.split_once('#') {
        Some((r, f)) => (r, Some(f)),
        None => (url, None),
    };
    let (base, query) = match rest.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (rest, None),
    };
    let after_scheme = base.find("://")? + 3;
    let host_end = base[after_scheme..]
        .find('/')
        .map_or(base.len(), |i| after_scheme + i);
    let s = site(&base[after_scheme..host_end]);
    if o.shorten_amazon {
        if let Some(short) = amazon(&base[..host_end], &s, &base[host_end..]) {
            return (short != url).then_some(short);
        }
    }
    let query = query?;
    let kept: Vec<&str> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .filter(|p| !tracking(&s, p.split('=').next().unwrap_or_default(), o))
        .collect();
    let mut out = base.to_string();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    (out != url).then_some(out)
}

/// where a link that starts at `from` ends, without punctuation after it
fn link_end(text: &str, from: usize) -> usize {
    let rest = &text[from..];
    let mut end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '|' | '`'))
        .unwrap_or(rest.len());
    loop {
        let link = &rest[..end];
        let Some(last) = link.chars().last() else {
            break;
        };
        let unmatched = |open: char, close: char| {
            last == close && link.matches(close).count() > link.matches(open).count()
        };
        if matches!(
            last,
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_' | '~'
        ) || unmatched('(', ')')
            || unmatched('[', ']')
        {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    from + end
}

/// the text with every link in it cleaned, and how many changed. none if nothing did
pub(crate) fn clean_text(text: &str, o: &Options) -> Option<(String, usize)> {
    if text.len() > MAX_TEXT {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let (mut at, mut n) = (0, 0);
    while let Some(i) = ["https://", "http://"]
        .iter()
        .filter_map(|s| lower[at..].find(s))
        .min()
    {
        let start = at + i;
        let end = link_end(text, start);
        out.push_str(&text[at..start]);
        match clean_url(&text[start..end], o) {
            Some(c) => {
                out.push_str(&c);
                n += 1;
            }
            None => out.push_str(&text[start..end]),
        }
        at = end.max(start + 1);
    }
    out.push_str(&text[at..]);
    (n > 0).then_some((out, n))
}

/// a parameter name from a plugin: letters, digits, - _ . [ ] and a * at the end
pub(crate) fn valid_name(n: &str) -> bool {
    let body = n.strip_suffix('*').unwrap_or(n);
    !body.is_empty()
        && n.len() <= MAX_NAME
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.[]".contains(&b))
}

// switching

static ON: AtomicBool = AtomicBool::new(false);
static HOLDERS: Switch = Switch::new(&ON);
/// plugin id -> (its name, what it asked for)
static WANTED: Mutex<BTreeMap<String, (String, Options)>> = Mutex::new(BTreeMap::new());
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();

/// what discord got for the last clipboard text: (sequence, its handle, mine or 0)
static LAST: Mutex<(u32, usize, usize)> = Mutex::new((0, 0, 0));

fn install() -> Result<(), String> {
    // the test runner's own import stays alone
    if cfg!(test) {
        return Ok(());
    }
    INSTALLED
        .get_or_init(|| unsafe {
            let module =
                crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
            let slot =
                crate::imports::slot(module.base, module.size, "user32.dll", "GetClipboardData")
                    .ok_or("Discord doesn't read the clipboard the usual way")?;
            if *slot == 0 {
                return Err("Discord's clipboard import isn't filled in".into());
            }
            ORIGINAL.store(*slot, Ordering::SeqCst);
            let hook = get_clipboard_data as *const () as usize;
            crate::image::write_readonly(slot as usize, &hook.to_le_bytes())?;
            log::info!("links: pasted links get cleaned while on");
            Ok(())
        })
        .clone()
}

/// all plugins' wishes together
pub(crate) fn merged() -> (Options, Option<String>) {
    let w = WANTED.lock().unwrap_or_else(|e| e.into_inner());
    let mut o = Options::default();
    let mut source = None;
    for (name, opts) in w.values() {
        o.also.extend(opts.also.iter().cloned());
        o.shorten_amazon |= opts.shorten_amazon;
        if opts.notice && !o.notice {
            o.notice = true;
            source = Some(name.clone());
        }
    }
    (o, source)
}

pub(crate) fn set_on(by: &str, name: &str, on: bool, o: Options) -> Result<(), String> {
    if let Some(bad) = o.also.iter().find(|n| !valid_name(n)) {
        return Err(format!(
            "\"{bad}\" isn't a link parameter name (letters, digits, - _ . [ ], a * at the end)"
        ));
    }
    if o.also.len() > MAX_ALSO {
        return Err(format!("up to {MAX_ALSO} more names"));
    }
    if on {
        install().map_err(|e| format!("can't clean links in this version of Discord: {e}"))?;
    }
    {
        let mut w = WANTED.lock().unwrap_or_else(|e| e.into_inner());
        let lower = |o: Options| Options {
            also: o.also.iter().map(|n| n.to_ascii_lowercase()).collect(),
            ..o
        };
        if on {
            w.insert(by.to_string(), (name.to_string(), lower(o)));
        } else {
            w.remove(by);
        }
    }
    // other options: the next paste gets looked at again
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0, 0);
    if let Some(now) = HOLDERS.set(by, on) {
        log::info!("links: cleaning {}", if now { "on" } else { "off" });
    }
    Ok(())
}

pub(crate) fn release(by: &str) {
    let _ = set_on(by, "", false, Options::default());
}

// the hook

type GetClipboardData = unsafe extern "system" fn(u32) -> HANDLE;

unsafe extern "system" fn get_clipboard_data(format: u32) -> HANDLE {
    let original: GetClipboardData = std::mem::transmute(ORIGINAL.load(Ordering::SeqCst));
    let h = original(format);
    if format != CF_UNICODETEXT || h.is_null() || !ON.load(Ordering::Relaxed) {
        return h;
    }
    std::panic::catch_unwind(|| cleaned(h))
        .ok()
        .flatten()
        .unwrap_or(h)
}

/// a cleaned copy of the clipboard text in `h`, none to hand over the original
unsafe fn cleaned(h: HANDLE) -> Option<HANDLE> {
    let seq = GetClipboardSequenceNumber();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.0 == seq && last.1 == h as usize {
        return (last.2 != 0).then_some(last.2 as HANDLE);
    }
    let text = read(h);
    let (o, source) = merged();
    let fresh = text
        .as_deref()
        .and_then(|t| clean_text(t, &o))
        .and_then(|(t, n)| Some((write(&t)?, n)));
    if last.2 != 0 {
        GlobalFree(last.2 as HANDLE);
    }
    *last = (seq, h as usize, fresh.map_or(0, |(m, _)| m as usize));
    drop(last);
    let (mine, n) = fresh?;
    log::info!("links: cleaned {n} pasted link(s)");
    if let Some(source) = source {
        let text = if n == 1 {
            "Took the tracking off the link.".to_string()
        } else {
            format!("Took the tracking off {n} links.")
        };
        let _ = crate::notifications::push(
            "Link cleaned",
            &text,
            crate::notifications::Kind::Success,
            Some(&source),
        );
    }
    Some(mine)
}

unsafe fn read(h: HANDLE) -> Option<String> {
    let size = GlobalSize(h);
    let p = GlobalLock(h) as *const u16;
    if p.is_null() {
        return None;
    }
    let units = std::slice::from_raw_parts(p, size / 2);
    let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    let text = String::from_utf16(&units[..len]).ok();
    GlobalUnlock(h);
    text
}

unsafe fn write(text: &str) -> Option<HANDLE> {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let h = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
    if h.is_null() {
        return None;
    }
    let p = GlobalLock(h) as *mut u16;
    if p.is_null() {
        GlobalFree(h);
        return None;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
    GlobalUnlock(h);
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o() -> Options {
        Options {
            also: vec![],
            shorten_amazon: true,
            notice: false,
        }
    }

    fn c(url: &str) -> String {
        clean_url(url, &o()).unwrap_or_else(|| url.to_string())
    }

    #[test]
    fn tracking_comes_off_links() {
        assert_eq!(
            c("https://youtu.be/dQw4w9WgXcQ?si=abc123"),
            "https://youtu.be/dQw4w9WgXcQ"
        );
        assert_eq!(
            c("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42&si=x&feature=shared&pp=ygU"),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42"
        );
        assert_eq!(
            c("https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC?si=1f2e3d&context=x"),
            "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC"
        );
        assert_eq!(
            c("https://x.com/a/status/1?s=20&t=abc"),
            "https://x.com/a/status/1"
        );
        assert_eq!(
            c("https://example.com/p?id=5&utm_source=tw&utm_medium=social&fbclid=Iw#top"),
            "https://example.com/p?id=5#top"
        );
        assert_eq!(
            c("https://www.amazon.co.uk/Some-Thing-Long/dp/B08N5WRWNW/ref=sr_1_1?keywords=x&qid=1"),
            "https://www.amazon.co.uk/dp/B08N5WRWNW"
        );
        assert_eq!(
            c("https://www.tiktok.com/@a/video/7?is_from_webapp=1&sender_device=pc&lang=en"),
            "https://www.tiktok.com/@a/video/7?lang=en"
        );
        // left alone: nothing to take off, or not tracking on that site
        for same in [
            "https://example.com/p?id=5",
            "https://example.com/search?s=shoes&t=2",
            "https://www.google.com/search?q=cinder",
            "https://en.wikipedia.org/wiki/Rust_(programming_language)",
            "https://www.amazon.com/gp/help/customer/display.html",
        ] {
            assert_eq!(clean_url(same, &o()), None, "{same}");
        }
        let more = Options {
            also: vec!["ref_*".into(), "campaign".into()],
            ..o()
        };
        assert_eq!(
            clean_url("https://shop.example/x?ref_a=1&campaign=2&ok=3", &more).as_deref(),
            Some("https://shop.example/x?ok=3")
        );
        let no_amazon = Options {
            shorten_amazon: false,
            ..o()
        };
        assert_eq!(
            clean_url("https://amazon.com/X/dp/B08N5WRWNW", &no_amazon),
            None
        );
    }

    #[test]
    fn links_in_text_keep_whats_around_them() {
        let t = "look: https://youtu.be/abc?si=1. and (https://x.com/a?s=20) ||https://youtu.be/d?si=2||";
        let (out, n) = clean_text(t, &o()).unwrap();
        assert_eq!(
            out,
            "look: https://youtu.be/abc. and (https://x.com/a) ||https://youtu.be/d||"
        );
        assert_eq!(n, 3);
        assert_eq!(clean_text("no links here, http is just a word", &o()), None);
        assert_eq!(
            clean_text("HTTPS://YOUTU.BE/a?SI=1", &o()).unwrap().0,
            "HTTPS://YOUTU.BE/a"
        );
        assert_eq!(
            clean_text("<https://youtu.be/a?si=1>", &o()).unwrap().0,
            "<https://youtu.be/a>"
        );
        assert!(valid_name("ref_*") && valid_name("__cft__[0]"));
        for bad in ["", "*", "a b", "a=b", "a*b", &"x".repeat(70)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn discord_gets_a_cleaned_copy_once_per_clipboard() {
        WANTED.lock().unwrap().insert("t".into(), ("Test".into(), o()));
        unsafe {
            let h = write("see https://youtu.be/a?si=1").unwrap();
            let mine = cleaned(h).unwrap();
            assert_ne!(mine, h);
            assert_eq!(read(mine).as_deref(), Some("see https://youtu.be/a"));
            assert_eq!(cleaned(h), Some(mine), "the same paste again");
            let plain = write("nothing to clean").unwrap();
            assert_eq!(cleaned(plain), None);
            GlobalFree(h);
            GlobalFree(plain);
        }
        WANTED.lock().unwrap().remove("t");
    }

    #[test]
    fn the_clipboard_text_round_trips() {
        let h = unsafe { write("héllo https://x.y") }.unwrap();
        assert_eq!(unsafe { read(h) }.as_deref(), Some("héllo https://x.y"));
        unsafe { GlobalFree(h) };
    }
}
