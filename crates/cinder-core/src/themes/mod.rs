//! applying cinder themes to phoenix
//!
//! phoenix embeds its themes as one json doc (dark, light, midnight, darker, ~750
//! colours each), parses it once at startup into a table in .data and copies the
//! active palette into a few heap objects
//! - startup (apply_at_startup, DllMain, before phoenix code): rewrite colour values
//!   in the json, same length, so phoenix parses mine as its own. see mana
//! - live (apply_live, from the settings window): rewrite the parsed table + every
//!   heap copy, then ask discord to redraw. see live
//! - discord's gradient presets would mix over all of it, they follow the theme. see presets
//!
//! model: original colours (from the untouched doc), the table currently in effect,
//! and the target table computed from a theme. themes are explicit colours or a
//! palette that derives everything from discord's own
//! doc found by a string anchor (exactly once), cached per build, verified before use

pub mod areas;
pub mod builtin;
pub mod live;
pub mod mana;
pub mod palette;
pub mod presets;
pub mod tweaks;

use crate::{catalog, image, paths, settings::Settings};
use cinder_locator::{scan::find_bytes, Pe};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use windows_sys::Win32::System::Memory::{
    VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, PAGE_WRITECOPY,
};

/// it's ~220KB
const MAX_DOCUMENT: usize = 16 * 1024 * 1024;

// theme specs

#[derive(Debug, Clone)]
pub struct ThemeSpec {
    /// "dark", "light", or all if None
    pub mode: Option<String>,
    pub palette: Option<palette::Palette>,
    /// area id -> colour, after the palette
    pub areas: BTreeMap<String, u32>,
    /// applied after the palette and areas
    pub colors: BTreeMap<String, u32>,
    /// customize sliders, run over the finished colours
    pub adjust: tweaks::Adjust,
}

/// builtin:<name> or a file stem in the themes folder
pub fn load_spec(id: &str) -> Result<ThemeSpec, String> {
    let bytes: Vec<u8> = match builtin::get(id) {
        Some(json) => json.as_bytes().to_vec(),
        None if id.starts_with(builtin::PREFIX) => {
            return Err(format!(
                "the built-in theme \"{id}\" isn't in this version of Cinder"
            ))
        }
        None => {
            let dir = paths::themes_dir().ok_or("LOCALAPPDATA is not set")?;
            let path = dir.join(format!("{id}.json"));
            std::fs::read(&path).map_err(|e| format!("can't read {}: {e}", path.display()))?
        }
    };
    spec_from_bytes(&bytes)
}

/// a theme file's json as a spec, also for unsaved ones from the builder
pub fn spec_from_bytes(bytes: &[u8]) -> Result<ThemeSpec, String> {
    let src = catalog::read_theme_source(bytes)?;
    let palette = src
        .palette
        .map(|p| palette::Palette {
            tint: p.tint.as_deref().and_then(mana::parse_color),
            accent: p.accent.as_deref().and_then(mana::parse_color),
            strength: p
                .strength
                .unwrap_or(palette::DEFAULT_STRENGTH)
                .clamp(0.0, 1.0),
        })
        .filter(|p| p.tint.is_some() || p.accent.is_some());
    let colors: BTreeMap<String, u32> = src
        .colors
        .iter()
        .filter_map(|(k, v)| mana::parse_color(v).map(|c| (k.clone(), c)))
        .collect();
    let areas: BTreeMap<String, u32> = src
        .areas
        .iter()
        .filter(|(k, _)| areas::get(k).is_some())
        .filter_map(|(k, v)| mana::parse_color(v).map(|c| (k.clone(), c)))
        .collect();
    if palette.is_none() && colors.is_empty() && areas.is_empty() {
        return Err("the theme has no valid palette or colours".into());
    }
    Ok(ThemeSpec {
        mode: src.mode,
        palette,
        areas,
        colors,
        adjust: tweaks::Adjust::default(),
    })
}

/// what `id` (None = discord's own) looks like with the customize tweaks on top.
/// None = discord's own colours, untouched
pub fn effective_spec(id: Option<&str>) -> Result<Option<ThemeSpec>, String> {
    let spec = id.map(load_spec).transpose()?;
    Ok(tweaks::apply(spec, &Settings::load().theme_tweaks))
}

// the model

#[derive(Debug, Clone)]
pub struct Original {
    pub themes: Vec<OrigTheme>,
}

#[derive(Debug, Clone)]
pub struct OrigTheme {
    pub id: String,
    pub mode: String,
    /// document order = phoenix's table order
    pub tokens: Vec<String>,
    pub values: Vec<u32>,
}

pub type Table = Vec<Vec<u32>>;

impl Original {
    pub fn from_doc(buf: &[u8], doc: &mana::ManaDoc) -> Result<Original, String> {
        let themes = doc
            .themes
            .iter()
            .map(|t| {
                let values = mana::read_values(buf, t)
                    .ok_or_else(|| format!("can't read the colours of theme {}", t.id))?;
                Ok(OrigTheme {
                    id: t.id.clone(),
                    mode: t.mode.clone(),
                    tokens: t.colors.iter().map(|(k, _)| k.clone()).collect(),
                    values,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Original { themes })
    }

    pub fn table(&self) -> Table {
        self.themes.iter().map(|t| t.values.clone()).collect()
    }
}

#[derive(Debug, Clone)]
pub struct Computed {
    pub table: Table,
    pub changed_tokens: usize,
    pub themes: Vec<String>,
    pub unknown: Vec<String>,
}

pub fn compute(orig: &Original, spec: Option<&ThemeSpec>) -> Computed {
    let mut table = orig.table();
    let Some(spec) = spec else {
        return Computed {
            table,
            changed_tokens: 0,
            themes: Vec::new(),
            unknown: Vec::new(),
        };
    };
    let known: HashSet<&str> = orig
        .themes
        .iter()
        .flat_map(|t| t.tokens.iter().map(String::as_str))
        .collect();
    let mut changed = BTreeSet::new();
    let mut themes = Vec::new();

    for (n, theme) in orig.themes.iter().enumerate() {
        if spec.mode.as_deref().is_some_and(|m| m != theme.mode) {
            continue;
        }
        let dark = theme.mode != "light";
        let reference = theme
            .tokens
            .iter()
            .position(|t| t == "background-base-lower")
            .map(|i| theme.values[i])
            .unwrap_or(if dark { 0x3233_39ff } else { 0xffff_ffff });
        let mut touched = false;
        for (i, token) in theme.tokens.iter().enumerate() {
            let before = theme.values[i];
            let mut v = before;
            if let Some(p) = &spec.palette {
                v = palette::transform(before, reference, dark, p);
            }
            let set = spec.areas.iter().map(|(k, &c)| (k.as_str(), c));
            if let Some(c) = areas::colour_of(token, set) {
                v = areas::shade(c, v, token, dark);
            }
            if let Some(&c) = spec.colors.get(token) {
                v = c;
            }
            if !spec.adjust.is_none() {
                v = tweaks::adjust(v, token, dark, &spec.adjust);
            }
            if v != before {
                table[n][i] = v;
                changed.insert(token.as_str());
                touched = true;
            }
        }
        if touched {
            themes.push(theme.id.clone());
        }
    }
    // the other mode's themes get the same colours so it looks the same whichever mode
    // discord is in (light theme turns dark mode light and the other way round)
    //
    // a copy can't be byte-identical to another theme because live switching finds them
    // by exact contents. copy n has colour n's blue off by one (1/255, invisible)
    if let Some(mode) = spec.mode.as_deref() {
        let src = orig
            .themes
            .iter()
            .position(|t| t.id == mode)
            .or_else(|| orig.themes.iter().position(|t| t.mode == mode));
        if let Some(src) = src {
            let from: HashMap<&str, u32> = orig.themes[src]
                .tokens
                .iter()
                .map(String::as_str)
                .zip(table[src].iter().copied())
                .collect();
            for (n, theme) in orig.themes.iter().enumerate() {
                if theme.mode == mode {
                    continue;
                }
                let mut touched = false;
                for (i, token) in theme.tokens.iter().enumerate() {
                    let Some(&v) = from.get(token.as_str()) else {
                        continue;
                    };
                    let v = if i == n % theme.tokens.len() {
                        v ^ 0x100
                    } else {
                        v
                    };
                    if v != theme.values[i] {
                        table[n][i] = v;
                        changed.insert(token.as_str());
                        touched = true;
                    }
                }
                if touched {
                    themes.push(theme.id.clone());
                }
            }
        }
    }
    let unknown = spec
        .colors
        .keys()
        .filter(|k| !known.contains(k.as_str()))
        .cloned()
        .collect();
    Computed {
        table,
        changed_tokens: changed.len(),
        themes,
        unknown,
    }
}

// live state

struct State {
    original: Option<Original>,
    current: Option<Table>,
}

static STATE: Mutex<State> = Mutex::new(State {
    original: None,
    current: None,
});
/// None = discord's own colours
static EFFECTIVE: Mutex<Option<String>> = Mutex::new(None);

/// bumped whenever discord's colours change
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MODE: Mutex<Option<String>> = Mutex::new(None);

pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

fn changed(mode: Option<String>) {
    if let Ok(mut m) = MODE.lock() {
        *m = mode;
    }
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let theme = serde_json::to_string(&effective_theme()).unwrap_or_else(|_| "null".into());
    crate::plugins::emit("cinder.theme-changed", &format!("{{\"theme\":{theme}}}"));
}

/// what discord uses now for `tokens` (dark theme, light if the theme is light)
/// None before cinder read discord's colours
pub fn current_colors(tokens: &[&str]) -> Option<Vec<Option<u32>>> {
    let light = MODE.lock().ok()?.as_deref() == Some("light");
    let st = STATE.lock().ok()?;
    let (original, current) = (st.original.as_ref()?, st.current.as_ref()?);
    let n = original
        .themes
        .iter()
        .position(|t| t.id == if light { "light" } else { "dark" })?;
    let theme = &original.themes[n];
    let row = current.get(n)?;
    Some(
        tokens
            .iter()
            .map(|tok| {
                theme
                    .tokens
                    .iter()
                    .position(|t| t == tok)
                    .and_then(|i| row.get(i).copied())
            })
            .collect(),
    )
}

pub fn effective_theme() -> Option<String> {
    EFFECTIVE.lock().ok().and_then(|g| g.clone())
}

fn set_effective(id: Option<&str>) {
    if let Ok(mut g) = EFFECTIVE.lock() {
        *g = id.map(str::to_string);
    }
}

// startup

#[derive(Debug, Clone)]
pub enum StartupTheme {
    None,
    Applied {
        id: String,
        tokens: usize,
        unknown: Vec<String>,
        themes: Vec<String>,
    },
    Failed {
        id: String,
        reason: String,
    },
}

static STARTUP: OnceLock<StartupTheme> = OnceLock::new();

pub fn startup_result() -> Option<&'static StartupTheme> {
    STARTUP.get()
}

/// rewrites the theme doc before phoenix parses it. loader lock: file reads and
/// memory writes only, nothing written until every check passes
pub fn apply_at_startup() {
    let t0 = Instant::now();
    let s = Settings::load();
    let result = if s.active_theme.is_none() && !s.theme_tweaks.active() {
        StartupTheme::None
    } else {
        let id = s.active_theme.as_deref();
        match apply_to_document(id) {
            Ok(r) => r,
            Err(reason) => StartupTheme::Failed {
                id: id.unwrap_or(DISCORD_ID).to_string(),
                reason,
            },
        }
    };
    let ms = t0.elapsed().as_millis();
    match &result {
        StartupTheme::None => {}
        StartupTheme::Applied {
            id,
            tokens,
            unknown,
            themes,
            ..
        } => {
            log::info!(
                "theme \"{id}\" applied at start-up in {ms} ms: {tokens} colour(s) in {themes:?}"
            );
            if !unknown.is_empty() {
                log::warn!(
                    "theme \"{id}\": {} token(s) not in this Discord build: {unknown:?}",
                    unknown.len()
                );
            }
        }
        StartupTheme::Failed { id, reason } => {
            log::warn!("theme \"{id}\" not applied ({ms} ms): {reason}")
        }
    }
    let _ = STARTUP.set(result);
}

/// what the log + about page call discord's own colours with only tweaks on top
const DISCORD_ID: &str = "discord";

fn apply_to_document(id: Option<&str>) -> Result<StartupTheme, String> {
    let spec = effective_spec(id)?.ok_or("nothing to change")?;
    let module = image::MainModule::current().ok_or("can't find Discord's main module")?;
    let pe = module
        .parse()
        .map_err(|e| format!("can't parse Discord's image: {e}"))?;
    let rva = locate_document(&pe)?;
    let (buf, doc) = read_document(&pe, rva)?;
    let original = Original::from_doc(buf, &doc)?;
    let computed = compute(&original, Some(&spec));
    if computed.changed_tokens == 0 {
        return Err("the theme changes nothing in this Discord build".into());
    }

    let mut writes = Vec::new();
    for (n, theme) in doc.themes.iter().enumerate() {
        for (i, (_, off)) in theme.colors.iter().enumerate() {
            let v = computed.table[n][i];
            if v != original.themes[n].values[i] {
                writes.push((*off, mana::to_hex9(v)));
            }
        }
    }
    let doc_addr = module.base as usize + rva as usize;
    unsafe { write_values(doc_addr, doc.len, &writes)? };
    // nothing has copied a preset yet, the table is all there is
    let colour = presets::colour_for(&original, &computed.table, Some(&spec));
    match presets::plan(colour).and_then(presets::commit) {
        Ok(n) => log::info!("theme presets: {n} gradient preset(s) follow the theme"),
        Err(e) => log::warn!("theme presets left as they are: {e}"),
    }

    if let Ok(mut st) = STATE.lock() {
        st.original = Some(original);
        st.current = Some(computed.table);
    }
    set_effective(id);
    changed(spec.mode.clone());
    Ok(StartupTheme::Applied {
        id: id.unwrap_or(DISCORD_ID).to_string(),
        tokens: computed.changed_tokens,
        unknown: computed.unknown,
        themes: computed.themes,
    })
}

// live

#[derive(Debug, Clone, Default)]
pub struct LiveResult {
    pub tokens: usize,
    pub themes: Vec<String>,
    pub unknown: Vec<String>,
}

/// what effective_theme says while the builder shows an unsaved theme
pub const PREVIEW_ID: &str = "cinder:preview";

/// None = discord's own colours, no restart
pub fn apply_live(id: Option<&str>) -> Result<LiveResult, String> {
    let spec = effective_spec(id)?;
    apply_spec(id, spec.as_ref())
}

/// an unsaved theme from the builder, live. settings stay as they are
pub fn preview_live(spec: &ThemeSpec) -> Result<LiveResult, String> {
    apply_spec(Some(PREVIEW_ID), Some(spec))
}

/// nothing applied at startup means the doc is still original, read it now
fn ensure_original(st: &mut State) -> Result<(), String> {
    if st.original.is_some() {
        return Ok(());
    }
    let module = image::MainModule::current().ok_or("can't find Discord's main module")?;
    let pe = module
        .parse()
        .map_err(|e| format!("can't parse Discord's image: {e}"))?;
    let rva = locate_document(&pe)?;
    let (buf, doc) = read_document(&pe, rva)?;
    let original = Original::from_doc(buf, &doc)?;
    st.current = Some(original.table());
    st.original = Some(original);
    Ok(())
}

/// discord's colour names (dark theme's, document order). None outside discord
pub fn token_names() -> Option<Vec<String>> {
    let mut st = STATE.lock().ok()?;
    ensure_original(&mut st).ok()?;
    let o = st.original.as_ref()?;
    let t = o
        .themes
        .iter()
        .find(|t| t.id == "dark")
        .or(o.themes.first())?;
    Some(t.tokens.clone())
}

/// what `tokens` would be under `spec` (None = discord's own), light or dark.
/// None outside discord
pub fn derived_colors(
    spec: Option<&ThemeSpec>,
    light: bool,
    tokens: &[&str],
) -> Option<Vec<Option<u32>>> {
    let mut st = STATE.lock().ok()?;
    ensure_original(&mut st).ok()?;
    let o = st.original.as_ref()?;
    let computed = compute(o, spec);
    let n = o
        .themes
        .iter()
        .position(|t| t.id == if light { "light" } else { "dark" })?;
    let theme = &o.themes[n];
    let row = computed.table.get(n)?;
    Some(
        tokens
            .iter()
            .map(|tok| {
                theme
                    .tokens
                    .iter()
                    .position(|t| t == tok)
                    .and_then(|i| row.get(i).copied())
            })
            .collect(),
    )
}

fn apply_spec(id: Option<&str>, spec: Option<&ThemeSpec>) -> Result<LiveResult, String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _one = ONE_AT_A_TIME
        .lock()
        .map_err(|_| "a previous theme switch failed badly; restart Discord")?;

    let mut st = STATE
        .lock()
        .map_err(|_| "theme state is unavailable; restart Discord")?;
    ensure_original(&mut st)?;
    let (Some(original), Some(current)) = (st.original.as_ref(), st.current.as_ref()) else {
        return Err("theme state is incomplete; restart Discord".into());
    };

    let computed = compute(original, spec);
    // my own palette copies must never be taken for phoenix's
    let mut ours: Vec<(usize, usize)> = Vec::new();
    for v in original
        .themes
        .iter()
        .map(|t| &t.values)
        .chain(current.iter())
        .chain(computed.table.iter())
    {
        ours.push((v.as_ptr() as usize, v.len() * 4));
    }
    // presets follow along. their heap copies go in the same pass, the table after it works
    let plan = presets::plan(presets::colour_for(original, &computed.table, spec))
        .map_err(|e| log::warn!("theme presets left as they are: {e}"))
        .ok();
    let swaps: &[presets::Swap] = plan.as_ref().map_or(&[], |p| &p.swaps);
    ours.extend(presets::ours());
    for s in swaps {
        ours.push((s.old.as_ptr() as usize, s.old.len() * 4));
        ours.push((s.new.as_ptr() as usize, s.new.len() * 4));
    }
    live::rewrite(current, &computed.table, swaps, &ours)?;
    if let Some(plan) = plan {
        if let Err(e) = presets::commit(plan) {
            log::warn!("theme presets: {e}");
        }
    }

    st.current = Some(computed.table);
    set_effective(id);
    drop(st);
    changed(spec.and_then(|s| s.mode.clone()));
    Ok(LiveResult {
        tokens: computed.changed_tokens,
        themes: computed.themes,
        unknown: computed.unknown,
    })
}

// document

fn read_document<'a>(pe: &Pe<'a>, rva: u32) -> Result<(&'a [u8], mana::ManaDoc), String> {
    let buf = pe
        .read_to_section_end(rva, MAX_DOCUMENT)
        .ok_or("can't read the theme document")?;
    let doc = mana::scan(buf)
        .map_err(|e| format!("Discord's theme document has an unexpected shape: {e}"))?;
    Ok((buf, doc))
}

fn find_document(pe: &Pe) -> Result<u32, String> {
    let hits = find_bytes(pe, mana::ANCHOR, &[".rdata"]);
    match hits.as_slice() {
        [one] => Ok(one.rva),
        [] => Err("Discord's theme document wasn't found in this build".into()),
        many => Err(format!(
            "found {} copies of Discord's theme document; refusing to guess",
            many.len()
        )),
    }
}

fn locate_document(pe: &Pe) -> Result<u32, String> {
    let build = pe.build_id();
    let cache = build
        .as_ref()
        .and_then(|b| paths::root().map(|r| r.join("cache").join(format!("theme-doc-{b}.txt"))));

    if let Some(path) = &cache {
        if let Some(rva) = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| u32::from_str_radix(s.trim(), 16).ok())
        {
            if pe.read_rva(rva, mana::ANCHOR.len()) == Some(mana::ANCHOR) {
                return Ok(rva);
            }
            log::info!("theme: cached document location is stale; searching again");
        }
    }

    let rva = find_document(pe)?;
    if let Some(path) = &cache {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format!("{rva:x}"));
    }
    Ok(rva)
}

/// # Safety
/// `doc_addr..+doc_len` is the live theme doc and every write lands inside it (mana::scan makes sure)
unsafe fn write_values(
    doc_addr: usize,
    doc_len: usize,
    writes: &[(usize, mana::Color)],
) -> Result<(), String> {
    if writes.iter().any(|(off, _)| off + 9 > doc_len) {
        return Err("internal error: a write falls outside the theme document".into());
    }
    let region = doc_addr as *const core::ffi::c_void;
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    // image pages take PAGE_READWRITE (become private cow pages), PAGE_WRITECOPY as a fallback
    if VirtualProtect(region, doc_len, PAGE_READWRITE, &mut old) == 0
        && VirtualProtect(region, doc_len, PAGE_WRITECOPY, &mut old) == 0
    {
        return Err(format!(
            "can't make the theme document writable (error {})",
            windows_sys::Win32::Foundation::GetLastError()
        ));
    }
    for (off, value) in writes {
        std::ptr::copy_nonoverlapping(value.as_ptr(), (doc_addr + off) as *mut u8, value.len());
    }
    let mut ignored: PAGE_PROTECTION_FLAGS = 0;
    VirtualProtect(region, doc_len, old, &mut ignored);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// cinder's pages follow discord's colours after a theme change
    #[test]
    fn current_colors_follow_the_applied_theme() {
        let theme = |id: &str, mode: &str, values: Vec<u32>| OrigTheme {
            id: id.into(),
            mode: mode.into(),
            tokens: vec!["background-base-lower".into(), "text-default".into()],
            values,
        };
        let original = Original {
            themes: vec![
                theme("dark", "dark", vec![0x323339ff, 0xdbdee1ff]),
                theme("light", "light", vec![0xffffffff, 0x000000ff]),
            ],
        };
        {
            let mut st = STATE.lock().unwrap();
            st.current = Some(vec![
                vec![0x200810ff, 0xdbdee1ff],
                vec![0xfff0f0ff, 0x000000ff],
            ]);
            st.original = Some(original);
        }
        let before = generation();
        changed(Some("dark".into()));
        assert!(generation() > before);
        assert_eq!(
            current_colors(&["background-base-lower", "nope"]),
            Some(vec![Some(0x200810ff), None])
        );
        changed(Some("light".into()));
        assert_eq!(
            current_colors(&["background-base-lower"]),
            Some(vec![Some(0xfff0f0ff)])
        );
        let mut st = STATE.lock().unwrap();
        st.original = None;
        st.current = None;
        drop(st);
        changed(None);
        assert_eq!(current_colors(&["background-base-lower"]), None);
    }
    use cinder_locator::Backing;

    fn tiny_original() -> Original {
        Original {
            themes: vec![
                OrigTheme {
                    id: "dark".into(),
                    mode: "dark".into(),
                    tokens: vec![
                        "background-base-lower".into(),
                        "background-brand".into(),
                        "text-danger".into(),
                    ],
                    values: vec![0x3233_39ff, 0x5865_f2ff, 0xf23f_43ff],
                },
                OrigTheme {
                    id: "light".into(),
                    mode: "light".into(),
                    tokens: vec![
                        "background-base-lower".into(),
                        "background-brand".into(),
                        "text-danger".into(),
                    ],
                    values: vec![0xf5f5_f7ff, 0x5865_f2ff, 0xd22d_39ff],
                },
            ],
        }
    }

    #[test]
    fn a_theme_shows_in_either_mode() {
        let orig = tiny_original();
        // each copy is off by one in one colour's blue, keeps every theme unique
        let nearly = |a: &[u32], b: &[u32]| {
            let off: Vec<u32> = a
                .iter()
                .zip(b)
                .map(|(x, y)| x ^ y)
                .filter(|d| *d != 0)
                .collect();
            off == [0x100]
        };
        let c = compute(&orig, Some(&load_spec("builtin:abyss").unwrap()));
        assert_eq!(c.themes, ["dark", "light"]);
        assert!(nearly(&c.table[1], &c.table[0]), "{:x?}", c.table);
        let c = compute(&orig, Some(&load_spec("builtin:rosewater").unwrap()));
        assert_eq!(c.themes, ["light", "dark"]);
        assert!(nearly(&c.table[0], &c.table[1]), "{:x?}", c.table);
        assert_ne!(
            c.table[0][1], orig.themes[0].values[1],
            "dark mode turned light"
        );
    }

    #[test]
    fn copies_are_all_different() {
        let theme = |id: &str, mode: &str, v: u32| OrigTheme {
            id: id.into(),
            mode: mode.into(),
            tokens: vec![
                "background-base-lower".into(),
                "background-brand".into(),
                "text-default".into(),
            ],
            values: vec![v, 0x5865_f2ff, 0xdbde_e1ff],
        };
        let orig = Original {
            themes: vec![
                theme("dark", "dark", 0x3233_39ff),
                theme("midnight", "dark", 0x0000_00ff),
                theme("darker", "dark", 0x1111_11ff),
                theme("light", "light", 0xffff_ffff),
            ],
        };
        let c = compute(&orig, Some(&load_spec("builtin:rosewater").unwrap()));
        for a in 0..c.table.len() {
            for b in a + 1..c.table.len() {
                assert_ne!(c.table[a], c.table[b], "themes {a} and {b}");
            }
        }
    }

    #[test]
    fn builtin_palettes_recolour_their_mode() {
        let orig = tiny_original();
        let spec = load_spec("builtin:abyss").unwrap();
        let c = compute(&orig, Some(&spec));
        assert_eq!(c.themes, ["dark", "light"]);
        assert_ne!(
            c.table[0][0], orig.themes[0].values[0],
            "background follows the tint"
        );
        assert_ne!(
            c.table[0][1], orig.themes[0].values[1],
            "brand follows the accent"
        );
        assert_eq!(
            c.table[0][2], orig.themes[0].values[2],
            "status colours are kept"
        );
    }

    #[test]
    fn explicit_colours_win_and_unknown_tokens_are_reported() {
        let orig = tiny_original();
        let spec = ThemeSpec {
            adjust: Default::default(),
            mode: None,
            palette: None,
            areas: BTreeMap::new(),
            colors: [
                ("background-brand".to_string(), 0x1122_33ff),
                ("nope".to_string(), 0),
            ]
            .into_iter()
            .collect(),
        };
        let c = compute(&orig, Some(&spec));
        assert_eq!(c.table[0][1], 0x1122_33ff);
        assert_eq!(c.table[1][1], 0x1122_33ff, "no mode = every theme");
        assert_eq!(c.changed_tokens, 1);
        assert_eq!(c.unknown, ["nope"]);
    }

    #[test]
    fn areas_come_between_palette_and_single_colours() {
        let orig = tiny_original();
        let spec = ThemeSpec {
            adjust: Default::default(),
            mode: Some("dark".into()),
            palette: None,
            areas: [
                ("channel-list".to_string(), 0x1020_30ff),
                ("buttons".to_string(), 0x4050_60ff),
            ]
            .into_iter()
            .collect(),
            colors: [("background-base-lower".to_string(), 0x0102_03ff)]
                .into_iter()
                .collect(),
        };
        let c = compute(&orig, Some(&spec));
        assert_eq!(c.table[0][0], 0x0102_03ff, "single colour wins");
        let spec = ThemeSpec {
            adjust: Default::default(),
            colors: BTreeMap::new(),
            ..spec
        };
        let c = compute(&orig, Some(&spec));
        assert_eq!(c.table[0][0], 0x1020_30ff);
        assert_eq!(c.table[0][1], orig.themes[0].values[1], "no area for brand");
        let json = br##"{"areas":{"chat":"#112233","nope":"#000000"}}"##;
        let s = spec_from_bytes(json).unwrap();
        assert_eq!(s.areas.len(), 1, "unknown areas are dropped");
    }

    #[test]
    fn no_theme_computes_the_original() {
        let orig = tiny_original();
        assert_eq!(compute(&orig, None).table, orig.table());
    }

    #[test]
    fn every_builtin_loads() {
        for b in builtin::BUILTINS {
            let id = format!("{}{}", builtin::PREFIX, b.id);
            let spec = load_spec(&id).unwrap_or_else(|e| panic!("{id}: {e}"));
            assert!(spec.palette.is_some(), "{id}");
        }
        assert!(load_spec("builtin:does-not-exist").is_err());
    }

    /// end to end against the installed phoenix mapped like the loader does. read-only
    /// CINDER_PHOENIX_EXE=path cargo test -p cinder-core -- --ignored
    #[test]
    #[ignore]
    fn real_image_mapped_layout() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let file = std::fs::read(path).unwrap();
        let on_disk = Pe::parse(&file, Backing::File).unwrap();

        let mut image = vec![0u8; on_disk.size_of_image as usize];
        let headers = on_disk.size_of_headers as usize;
        image[..headers].copy_from_slice(&file[..headers]);
        for s in &on_disk.sections {
            let n = s.raw_size.min(s.virtual_size) as usize;
            let (src, dst) = (s.raw_pointer as usize, s.virtual_address as usize);
            image[dst..dst + n].copy_from_slice(&file[src..src + n]);
        }
        let pe = Pe::parse(&image, Backing::Mapped).unwrap();

        let t0 = Instant::now();
        let rva = find_document(&pe).unwrap();
        println!(
            "document at rva 0x{rva:x}, found in {} ms",
            t0.elapsed().as_millis()
        );
        let (buf, doc) = read_document(&pe, rva).unwrap();
        let original = Original::from_doc(buf, &doc).unwrap();
        let len = doc.len;

        for b in builtin::BUILTINS {
            let spec = load_spec(&format!("{}{}", builtin::PREFIX, b.id)).unwrap();
            let c = compute(&original, Some(&spec));
            println!(
                "{:10} {} colours changed in {:?}",
                b.id, c.changed_tokens, c.themes
            );
            assert!(
                c.changed_tokens > 100,
                "{}: a palette theme should recolour a lot",
                b.id
            );
            for x in 0..c.table.len() {
                for y in x + 1..c.table.len() {
                    assert_ne!(c.table[x], c.table[y], "{}: themes {x} and {y} match", b.id);
                }
            }
        }

        // apply one to my copy of the doc, it still has to parse
        let spec = load_spec("builtin:abyss").unwrap();
        let c = compute(&original, Some(&spec));
        let mut copy = buf[..len].to_vec();
        for (n, theme) in doc.themes.iter().enumerate() {
            for (i, (_, off)) in theme.colors.iter().enumerate() {
                copy[*off..off + 9].copy_from_slice(&mana::to_hex9(c.table[n][i]));
            }
        }
        let json: serde_json::Value = serde_json::from_slice(&copy).unwrap();
        assert!(json["themes"][0]["colors"]["background-brand"]
            .as_str()
            .unwrap()
            .starts_with('#'));
    }
}
