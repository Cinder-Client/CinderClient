//! cinder badges on discord profiles, configured by the Cinder website
//!
//! discord reads a profile's json with one typed parse fn (utf8 check, then
//! serde_json over the borrowed bytes). for an assigned user's profile the hook
//! adds badges before discord reads them. each is a copy of an existing badge
//! so every field discord wants keeps the right type. the icon URL builder
//! ("{cdn}/badge-icons/{icon}.png") gets that badge's website image as cdn,
//! ending in '?' so discord's own path becomes a query the site ignores
//!
//! finding it:
//! - the profile badge visitor uses the "struct ProfileBadge with 5 elements" message
//!   (through a &str record in .rdata)
//! - its callers, up to DEPTH levels, lead to the parse fn: exactly two calls, one of
//!   them the serde_json setup (sets the 128 depth limit)
//! - the url builder loads the "/badge-icons/" format string and reads the cdn String
//!   at +8/+0x10 of its 2nd arg
//!
//! anything off and the json goes to discord untouched

use crate::message_log::channels::{calls_in, decode, loaders};
use crate::switch;
use cinder_locator::{scan::find_bytes, unwind::FunctionTable, Backing, Pe};
use iced_x86::{Mnemonic, OpKind, Register};
use retour::RawDetour;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, RwLock};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Badge {
    id: String,
    description: String,
    link: String,
    icon_url: String,
    users: Vec<String>,
}

#[derive(Deserialize)]
struct Manifest {
    version: u32,
    badges: Vec<Badge>,
}

#[derive(Default)]
struct Snapshot {
    by_user: HashMap<String, Vec<Badge>>,
    by_icon: HashMap<String, String>,
}

impl Snapshot {
    fn from_badges(badges: Vec<Badge>) -> Self {
        let mut snapshot = Self::default();
        for badge in badges {
            snapshot
                .by_icon
                .insert(format!("cinder-{}", badge.id), badge.icon_url.clone());
            for user in &badge.users {
                snapshot
                    .by_user
                    .entry(user.clone())
                    .or_default()
                    .push(badge.clone());
            }
        }
        snapshot
    }
}

static BADGES: LazyLock<RwLock<Snapshot>> = LazyLock::new(|| RwLock::new(Snapshot::default()));

fn valid_badge(b: &Badge) -> bool {
    let id = b.id.as_bytes();
    !id.is_empty()
        && id.len() <= 40
        && id[0].is_ascii_lowercase()
        && id
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && !b.description.is_empty()
        && b.description.len() <= 80
        && (b.link.is_empty() || b.link.starts_with("https://"))
        && b.icon_url.starts_with("https://cinderclient.xyz/")
        && b.icon_url.len() <= 512
        && b.users.len() <= 200
        && b.users
            .iter()
            .all(|u| u.len() >= 17 && u.len() <= 20 && u.bytes().all(|c| c.is_ascii_digit()))
}

fn read_manifest(bytes: &[u8]) -> Result<Vec<Badge>, String> {
    let m: Manifest =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid manifest: {e}"))?;
    if m.version != 1 || m.badges.len() > 100 {
        return Err("unsupported badge manifest".into());
    }
    let mut ids = HashSet::new();
    if !m
        .badges
        .iter()
        .all(|b| valid_badge(b) && ids.insert(b.id.clone()))
    {
        return Err("invalid or repeated badge in manifest".into());
    }
    Ok(m.badges)
}

fn refresh() -> Result<(), String> {
    let bytes = crate::web::get_badge_manifest()?;
    let badges = read_manifest(&bytes)?;
    let count = badges.len();
    *BADGES.write().map_err(|_| "badge snapshot lock failed")? = Snapshot::from_badges(badges);
    log::info!("badges: loaded {count} badge definition(s)");
    Ok(())
}

const VISITOR_MESSAGE: &[u8] = b"struct ProfileBadge with 5 elements";
const URL_PATH: &[u8] = b"/badge-icons/";
const DEPTH: usize = 10;
const MAX_FRONTIER: usize = 64;
const MAX_HOOKS: usize = 4;
const SPAN: usize = 0x100;
/// rewritten profiles kept alive, discord reads them while parsing
const KEPT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    /// typed profile parse fns: (out, json ptr, json len) -> out
    pub parse: Vec<u32>,
    /// icon url builders: (out, &config, icon ptr, icon len) -> out
    pub icons: Vec<u32>,
}

// the json

/// the profile with the badge in, None = leave it alone
pub(crate) fn rewrite(json: &[u8]) -> Option<Vec<u8>> {
    if BADGES.read().ok()?.by_user.is_empty() {
        return None;
    }
    let mut v: Value = serde_json::from_slice(json).ok()?;
    let obj = v.as_object_mut()?;
    let user = obj
        .get("user")
        .and_then(|u| u.get("id"))
        .and_then(Value::as_str)?;
    let assigned = BADGES
        .read()
        .ok()?
        .by_user
        .get(user)
        .cloned()
        .unwrap_or_default();
    if assigned.is_empty() {
        return None;
    }
    let Some(badges) = obj.get_mut("badges").and_then(Value::as_array_mut) else {
        shape_once(obj);
        return None;
    };
    let template = badges.first().cloned();
    let mut added = 0;
    for badge in assigned.iter().rev() {
        let id = format!("cinder_{}", badge.id.replace('-', "_"));
        if badges
            .iter()
            .any(|b| b.get("id").and_then(Value::as_str) == Some(id.as_str()))
        {
            continue;
        }
        badges.insert(0, make_badge(template.as_ref(), badge));
        added += 1;
    }
    (added > 0).then(|| serde_json::to_vec(&v).ok()).flatten()
}

/// a copy of `template` (fields + types discord expects) made into ours
fn make_badge(template: Option<&Value>, badge: &Badge) -> Value {
    let mut b = template
        .filter(|t| t.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Some(o) = b.as_object_mut() {
        o.insert(
            "id".into(),
            json!(format!("cinder_{}", badge.id.replace('-', "_"))),
        );
        o.insert("description".into(), json!(badge.description));
        o.insert("link".into(), json!(badge.link));
        o.insert("icon".into(), json!(format!("cinder-{}", badge.id)));
        // a full url if it's text, anything else stays as discord sent it
        if o.get("icon_src").is_none_or(Value::is_string) {
            o.insert("icon_src".into(), json!(badge.icon_url));
        }
    }
    b
}

/// field names only, once: what a profile looked like when the badge list wasn't found
fn shape_once(obj: &serde_json::Map<String, Value>) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::SeqCst) {
        let keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        log::warn!("badges: a matching profile has no badge list; its fields: {keys:?}");
    }
}

// locating

/// data pointers point at the header base in the file, at the load address once
/// the loader relocated them
fn bases(pe: &Pe) -> Vec<u64> {
    let mut v = vec![pe.image_base];
    if pe.backing() == Backing::Mapped {
        if let Some(b) = pe.read_rva(0, 1) {
            v.push(b.as_ptr() as u64);
        }
    }
    v.dedup();
    v
}

/// &str records {ptr, len} in .rdata pointing at `text`
fn str_records(pe: &Pe, text: &[u8]) -> Result<HashSet<u32>, String> {
    let rdata = pe.section_by_name(".rdata").ok_or("no .rdata section")?;
    let bytes = pe.section_bytes(rdata).ok_or("can't read .rdata")?;
    let mut out = HashSet::new();
    for s in find_bytes(pe, text, &[".rdata"]) {
        for base in bases(pe) {
            let mut pat = (base + s.rva as u64).to_le_bytes().to_vec();
            pat.extend_from_slice(&(text.len() as u64).to_le_bytes());
            for i in memchr::memmem::find_iter(bytes, &pat) {
                if i % 8 == 0 {
                    out.insert(rdata.virtual_address + i as u32);
                }
            }
        }
    }
    if out.is_empty() {
        return Err("Discord's profile badge code wasn't found".into());
    }
    Ok(out)
}

/// direct callers of anything in `fs`, one pass over .text
fn callers_of(pe: &Pe, ft: &FunctionTable, fs: &BTreeSet<u32>) -> Result<BTreeSet<u32>, String> {
    let (tva, code) = switch::text(pe)?;
    let mut out = BTreeSet::new();
    for i in memchr::memchr_iter(0xe8, code) {
        if i + 5 > code.len() {
            continue;
        }
        let rel = i32::from_le_bytes(code[i + 1..i + 5].try_into().unwrap());
        let to = tva as i64 + i as i64 + 5 + rel as i64;
        if u32::try_from(to).is_ok_and(|t| fs.contains(&t)) {
            if let Some(c) = ft.function_start(tva + i as u32) {
                out.insert(c);
            }
        }
    }
    Ok(out)
}

/// serde_json's deserializer setup: `mov byte [reg+disp], 80h` (remaining_depth = 128)
fn sets_depth_limit(pe: &Pe, f: u32) -> bool {
    decode(pe, f, SPAN).iter().any(|i| {
        i.mnemonic() == Mnemonic::Mov
            && i.op_count() == 2
            && i.op0_kind() == OpKind::Memory
            && i.memory_size() == iced_x86::MemorySize::UInt8
            && matches!(i.op1_kind(), OpKind::Immediate8)
            && i.immediate8() == 0x80
    })
}

/// two calls, one into the serde_json setup
fn is_parse(pe: &Pe, ft: &FunctionTable, f: u32) -> bool {
    let calls = calls_in(pe, ft, f, SPAN);
    calls.len() == 2 && calls.iter().any(|&c| sets_depth_limit(pe, c))
}

fn locate_parse(pe: &Pe, ft: &FunctionTable) -> Result<Vec<u32>, String> {
    let records = str_records(pe, VISITOR_MESSAGE)?;
    let mut frontier = loaders(pe, ft, &records)?;
    if frontier.is_empty() {
        return Err("Discord's profile badge reader wasn't found".into());
    }
    let mut seen = frontier.clone();
    let mut found = BTreeSet::new();
    for _ in 0..DEPTH {
        let up = callers_of(pe, ft, &frontier)?;
        frontier = BTreeSet::new();
        for c in up {
            if !seen.insert(c) {
                continue;
            }
            if is_parse(pe, ft, c) {
                found.insert(c);
            } else {
                frontier.insert(c);
            }
        }
        if frontier.is_empty() {
            break;
        }
        if frontier.len() > MAX_FRONTIER {
            return Err("Discord's profile reading is spread too wide to follow".into());
        }
    }
    match found.len() {
        0 => Err("Discord's profile parser wasn't found".into()),
        n if n > MAX_HOOKS => Err(format!("{n} profile parsers found; refusing to guess")),
        _ => Ok(found.into_iter().collect()),
    }
}

/// reads the cdn String's ptr and len (+8, +0x10 of rdx) and trims a '/' (mov r8d, 2Fh)
fn looks_like_url_builder(pe: &Pe, f: u32) -> bool {
    let code = decode(pe, f, 0x60);
    let reads = |disp: u64| {
        code.iter().any(|i| {
            i.mnemonic() == Mnemonic::Mov
                && i.op1_kind() == OpKind::Memory
                && i.memory_base() == Register::RDX
                && i.memory_displacement64() == disp
        })
    };
    let slash = code.iter().any(|i| {
        i.mnemonic() == Mnemonic::Mov
            && i.op0_register() == Register::R8D
            && i.op1_kind() == OpKind::Immediate32
            && i.immediate32() == 0x2f
    });
    reads(8) && reads(0x10) && slash
}

fn locate_icons(pe: &Pe, ft: &FunctionTable) -> Result<Vec<u32>, String> {
    // the format template starts a few bytes before the text
    let want: HashSet<u32> = find_bytes(pe, URL_PATH, &[".rdata"])
        .into_iter()
        .flat_map(|s| (0..=4).map(move |d| s.rva.saturating_sub(d)))
        .collect();
    let found: Vec<u32> = loaders(pe, ft, &want)?
        .into_iter()
        .filter(|&f| looks_like_url_builder(pe, f))
        .collect();
    match found.len() {
        0 => Err("Discord's badge icon urls weren't found".into()),
        n if n > MAX_HOOKS => Err(format!(
            "{n} badge icon url builders found; refusing to guess"
        )),
        _ => Ok(found),
    }
}

pub(crate) fn locate(pe: &Pe) -> Result<Located, String> {
    let ft = FunctionTable::new(pe).ok_or("can't read Discord's function table")?;
    Ok(Located {
        parse: locate_parse(pe, &ft)?,
        icons: locate_icons(pe, &ft)?,
    })
}

fn verify(pe: &Pe, l: &Located) -> bool {
    let Some(ft) = FunctionTable::new(pe) else {
        return false;
    };
    let starts = |v: &[u32]| {
        !v.is_empty() && v.len() <= MAX_HOOKS && v.iter().all(|&f| ft.function_start(f) == Some(f))
    };
    starts(&l.parse)
        && starts(&l.icons)
        && l.parse.iter().all(|&f| is_parse(pe, &ft, f))
        && l.icons.iter().all(|&f| looks_like_url_builder(pe, f))
}

fn format(l: &Located) -> String {
    let hex = |v: &[u32]| {
        v.iter()
            .map(|f| format!("{f:x}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!("p {};i {}\n", hex(&l.parse), hex(&l.icons))
}

fn parse(s: &str) -> Option<Located> {
    let (p, i) = s.trim().split_once(';')?;
    let list = |part: &str, tag: &str| -> Option<Vec<u32>> {
        let mut w = part.split_whitespace();
        (w.next()? == tag).then_some(())?;
        w.map(|h| u32::from_str_radix(h, 16).ok()).collect()
    };
    Some(Located {
        parse: list(p, "p")?,
        icons: list(i, "i")?,
    })
}

pub(crate) fn locate_cached(pe: &Pe) -> Result<Located, String> {
    switch::cached(
        pe,
        "badges",
        || locate(pe),
        |l| verify(pe, l),
        parse,
        format,
    )
}

// the hooks

type ParseFn = unsafe extern "C-unwind" fn(*mut u8, *const u8, usize) -> *mut u8;
type IconFn = unsafe extern "C-unwind" fn(*mut u8, *const u8, *const u8, usize) -> *mut u8;

static PARSE_ORIG: [AtomicUsize; MAX_HOOKS] = [const { AtomicUsize::new(0) }; MAX_HOOKS];
static ICON_ORIG: [AtomicUsize; MAX_HOOKS] = [const { AtomicUsize::new(0) }; MAX_HOOKS];
static KEEP: Mutex<VecDeque<Box<[u8]>>> = Mutex::new(VecDeque::new());
static ADDED: AtomicBool = AtomicBool::new(false);
static ICON_ASKED: AtomicBool = AtomicBool::new(false);

/// a rewritten profile lives on for a while after its parse
fn keep(buf: Vec<u8>) -> Option<(*const u8, usize)> {
    let b = buf.into_boxed_slice();
    let at = (b.as_ptr(), b.len());
    let mut k = KEEP.lock().ok()?;
    k.push_back(b);
    while k.len() > KEPT {
        k.pop_front();
    }
    Some(at)
}

unsafe fn parse_hook(slot: usize, out: *mut u8, p: *const u8, len: usize) -> *mut u8 {
    let orig: ParseFn = std::mem::transmute(PARSE_ORIG[slot].load(Ordering::SeqCst));
    if !p.is_null() && len > 0 {
        let json = std::slice::from_raw_parts(p, len);
        let changed = std::panic::catch_unwind(|| rewrite(json))
            .ok()
            .flatten()
            .and_then(keep);
        if let Some((np, nl)) = changed {
            if !ADDED.swap(true, Ordering::SeqCst) {
                log::info!("badges: added the Cinder Developer badge to a profile");
            }
            return orig(out, np, nl);
        }
    }
    orig(out, p, len)
}

/// Cinder icons use their configured image as the CDN base. Discord's appended
/// /badge-icons path becomes a harmless query after the question mark.
unsafe fn icon_hook(
    slot: usize,
    out: *mut u8,
    config: *const u8,
    p: *const u8,
    len: usize,
) -> *mut u8 {
    let orig: IconFn = std::mem::transmute(ICON_ORIG[slot].load(Ordering::SeqCst));
    if !p.is_null() && (8..=47).contains(&len) {
        let icon = std::slice::from_raw_parts(p, len);
        let image = BADGES.read().ok().and_then(|badges| {
            std::str::from_utf8(icon)
                .ok()
                .and_then(|icon| badges.by_icon.get(icon))
                .cloned()
        });
        if let Some(image) = image {
            if !ICON_ASKED.swap(true, Ordering::SeqCst) {
                log::info!("badges: discord asked for a Cinder badge icon url");
            }
            let base = format!("{image}?");
            // A String {cap, ptr, len} as the builder reads it.
            let fake: [usize; 3] = [0, base.as_ptr() as usize, base.len()];
            return orig(out, fake.as_ptr() as *const u8, p, len);
        }
    }
    orig(out, config, p, len)
}

// one entry per slot, each knows its own original
macro_rules! parse_slots {
    ($($n:literal),*) => {
        [$({
            unsafe extern "C-unwind" fn h(out: *mut u8, p: *const u8, len: usize) -> *mut u8 {
                parse_hook($n, out, p, len)
            }
            h as ParseFn
        }),*]
    };
}

macro_rules! icon_slots {
    ($($n:literal),*) => {
        [$({
            unsafe extern "C-unwind" fn h(
                out: *mut u8,
                config: *const u8,
                p: *const u8,
                len: usize,
            ) -> *mut u8 {
                icon_hook($n, out, config, p, len)
            }
            h as IconFn
        }),*]
    };
}

const PARSE_HOOKS: [ParseFn; MAX_HOOKS] = parse_slots!(0, 1, 2, 3);
const ICON_HOOKS: [IconFn; MAX_HOOKS] = icon_slots!(0, 1, 2, 3);

fn install() -> Result<(), String> {
    let module = crate::image::MainModule::current().ok_or("can't find Discord's main module")?;
    let pe = module
        .parse()
        .map_err(|e| format!("can't read Discord's image: {e}"))?;
    let t0 = std::time::Instant::now();
    let l = locate_cached(&pe)?;
    let mut detours = Vec::new();
    let targets = l
        .parse
        .iter()
        .enumerate()
        .map(|(i, &f)| (f, PARSE_HOOKS[i] as *const (), &PARSE_ORIG[i]))
        .chain(
            l.icons
                .iter()
                .enumerate()
                .map(|(i, &f)| (f, ICON_HOOKS[i] as *const (), &ICON_ORIG[i])),
        );
    for (rva, hook, orig) in targets {
        let target = module.base as usize + rva as usize;
        let d = unsafe { RawDetour::new(target as *const (), hook) }
            .map_err(|e| format!("can't build a badge hook: {e}"))?;
        let d: &'static RawDetour = Box::leak(Box::new(d));
        orig.store(d.trampoline() as *const () as usize, Ordering::SeqCst);
        detours.push((d, target));
    }
    crate::threads::enable_when_clear(&detours).map_err(|e| format!("badge hooks: {e}"))?;
    log::info!(
        "badges: on ({} profile parser(s), {} icon url builder(s), {} ms)",
        l.parse.len(),
        l.icons.len(),
        t0.elapsed().as_millis()
    );
    Ok(())
}

/// finding takes a few seconds the first time, off the startup path
pub(crate) fn start() {
    let spawned = std::thread::Builder::new()
        .name("cinder-badges".into())
        .spawn(|| {
            match crate::breaker::guard("badges.refresh", refresh) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    log::warn!("badges: couldn't load the manifest: {e}");
                    return;
                }
                Err(_) => return,
            }
            if let Ok(Err(e)) = crate::breaker::guard("badges.install", install) {
                log::warn!("badges: not shown: {e}");
            }
        });
    if let Err(e) = spawned {
        log::warn!("badges: couldn't start: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "1154095936033796226";

    fn load() {
        *BADGES.write().unwrap() = Snapshot::from_badges(read_manifest(br#"{"version":1,"badges":[
            {"id":"developer","description":"Cinder Developer","link":"https://cinderclient.xyz","iconUrl":"https://cinderclient.xyz/favicon.png","users":["1154095936033796226"]},
            {"id":"supporter","description":"Cinder Supporter","link":"","iconUrl":"https://cinderclient.xyz/api/images/abcdef0123456789abcdef0123456789.webp","users":["1154095936033796226"]}
        ]}"#).unwrap());
    }

    fn profile(id: &str, badges: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "user": { "id": id, "username": "someone" },
            "badges": badges,
            "mutual_guilds": []
        }))
        .unwrap()
    }

    #[test]
    fn a_developer_gets_the_badge_first_in_the_list() {
        load();
        let theirs = json!([{
            "id": "active_developer",
            "description": "Active Developer",
            "icon": "6bdc42827a38498929a4920da12695d9",
            "link": "https://support-dev.discord.com",
            "icon_src": "https://cdn.discordapp.com/badge-icons/6bdc42827a38498929a4920da12695d9.png"
        }]);
        let out = rewrite(&profile(USER, theirs)).expect("rewritten");
        let v: Value = serde_json::from_slice(&out).unwrap();
        let badges = v["badges"].as_array().unwrap();
        assert_eq!(badges.len(), 3);
        assert_eq!(badges[0]["id"], "cinder_developer");
        assert_eq!(badges[0]["icon"], "cinder-developer");
        assert_eq!(
            badges[0]["icon_src"],
            "https://cinderclient.xyz/favicon.png"
        );
        assert_eq!(badges[1]["id"], "cinder_supporter");
        assert_eq!(badges[2]["id"], "active_developer", "theirs stay");
        assert_eq!(v["user"]["username"], "someone");
        assert!(rewrite(&out).is_none(), "never twice");
    }

    #[test]
    fn a_copy_keeps_fields_and_types_discord_sent() {
        load();
        let theirs = json!([{"id": "x", "description": "d", "icon": "i", "icon_src": {"kind": 1}, "extra": 5}]);
        let out = rewrite(&profile(USER, theirs)).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            v["badges"][0]["icon_src"],
            json!({"kind": 1}),
            "not text: left alone"
        );
        assert_eq!(v["badges"][0]["extra"], 5);
        assert_eq!(v["badges"][0]["link"], "https://cinderclient.xyz");
        // no badge to copy: all five fields
        let out = rewrite(&profile(USER, json!([]))).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        let b = v["badges"][0].as_object().unwrap();
        for k in ["id", "description", "icon", "link", "icon_src"] {
            assert!(b.contains_key(k), "{k}");
        }
    }

    #[test]
    fn everyone_else_and_odd_json_go_through_untouched() {
        load();
        assert!(rewrite(&profile("123", json!([]))).is_none());
        // a developer's id somewhere else in someone else's profile
        let v = json!({"user": {"id": "123"}, "badges": [], "note": USER});
        assert!(rewrite(&serde_json::to_vec(&v).unwrap()).is_none());
        assert!(rewrite(b"not json 1154095936033796226").is_none());
        assert!(rewrite(&serde_json::to_vec(&json!({"user": {"id": USER}})).unwrap()).is_none());
    }

    #[test]
    fn invalid_manifest_does_not_replace_badges() {
        load();
        assert!(read_manifest(br#"{"version":2,"badges":[]}"#).is_err());
        assert!(read_manifest(br#"{"version":1,"badges":[{"id":"bad_id","description":"x","link":"","iconUrl":"https://example.com/x.png","users":[]}] }"#).is_err());
        assert!(rewrite(&profile(USER, json!([]))).is_some());
    }

    #[test]
    fn cache_round_trip() {
        let l = Located {
            parse: vec![0xd52e286],
            icons: vec![0xf3e134e],
        };
        assert_eq!(parse(&format(&l)), Some(l));
        assert_eq!(
            parse("p ;i 1"),
            Some(Located {
                parse: vec![],
                icons: vec![1]
            })
        );
        assert!(parse("garbage").is_none());
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_badge_code() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, Backing::Mapped).unwrap();
        let t0 = std::time::Instant::now();
        let l = locate(&pe).unwrap();
        println!("{l:x?} ({} ms)", t0.elapsed().as_millis());
        assert!(verify(&pe, &l));
        assert_eq!(l.icons.len(), 1, "the clan badge url builder isn't one");
    }
}
