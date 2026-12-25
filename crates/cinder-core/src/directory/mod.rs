//! the plugin and theme directory on cinderclient.xyz: the list, installs and updates,
//! and switching off what the site took down. only copies installed from here get
//! touched, a local plugin that happens to share an id stays as it is

mod install;
mod registry;
mod zip;

pub(crate) use install::{Installed, Record};
pub(crate) use registry::{newer, Item, Kind, Registry};

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const REGISTRY_URL: &str = "https://cinderclient.xyz/api/registry";
const MAX_LIST: usize = 4 * 1024 * 1024;
/// the site caches for a minute, no point asking more often than this
const FRESH: Duration = Duration::from_secs(10 * 60);
/// first look after discord starts, for removals
const FIRST_LOOK: Duration = Duration::from_secs(20);

struct Inner {
    registry: Option<Arc<Registry>>,
    etag: Option<String>,
    checked: Option<Instant>,
    fetching: bool,
    error: Option<String>,
    installed: Option<Installed>,
    busy: BTreeSet<(Kind, String)>,
    outcome: BTreeMap<(Kind, String), Result<String, String>>,
}

static STATE: Mutex<Inner> = Mutex::new(Inner {
    registry: None,
    etag: None,
    checked: None,
    fetching: false,
    error: None,
    installed: None,
    busy: BTreeSet::new(),
    outcome: BTreeMap::new(),
});

fn state() -> std::sync::MutexGuard<'static, Inner> {
    STATE.lock().unwrap_or_else(|p| p.into_inner())
}

fn dir() -> Option<PathBuf> {
    crate::paths::root().map(|r| r.join("directory"))
}

fn record_file() -> Option<PathBuf> {
    dir().map(|d| d.join("installed.json"))
}

/// next to plugins and themes so moving in is a rename on the same drive
fn staging() -> Option<PathBuf> {
    dir().map(|d| d.join("staging"))
}

/// what the ui shows
pub(crate) struct View {
    pub registry: Option<Arc<Registry>>,
    pub fetching: bool,
    pub error: Option<String>,
    pub installed: Installed,
    pub busy: BTreeSet<(Kind, String)>,
    pub outcome: BTreeMap<(Kind, String), Result<String, String>>,
}

pub(crate) fn view() -> View {
    let mut s = state();
    if s.registry.is_none() && !s.fetching {
        s.registry = load_cache().map(|(r, e)| {
            s.etag = e;
            Arc::new(r)
        });
    }
    let installed = s
        .installed
        .get_or_insert_with(|| {
            record_file()
                .map(|f| Installed::load(&f))
                .unwrap_or_default()
        })
        .clone();
    View {
        registry: s.registry.clone(),
        fetching: s.fetching,
        error: s.error.clone(),
        installed,
        busy: s.busy.clone(),
        outcome: s.outcome.clone(),
    }
}

/// whether the site took this copy down (and cinder switched it off)
pub(crate) fn taken_down(kind: Kind, id: &str) -> bool {
    view().installed.of(kind).get(id).is_some_and(|r| r.removed)
}

/// discord started: clean up and look at the list once, for removals
pub(crate) fn start() {
    let spawned = std::thread::Builder::new()
        .name("cinder-directory".into())
        .spawn(|| {
            if let Some(s) = staging() {
                // whatever an install that got cut off left behind
                let _ = std::fs::remove_dir_all(s);
            }
            std::thread::sleep(FIRST_LOOK);
            refresh(false);
        });
    if let Err(e) = spawned {
        log::warn!("directory: not started ({e})");
    }
}

/// asks the site for the list, unless it was asked recently. `force` = the refresh button
pub(crate) fn refresh(force: bool) {
    {
        let mut s = state();
        let recent = s.checked.is_some_and(|t| t.elapsed() < FRESH);
        if s.fetching || (recent && !force) {
            return;
        }
        s.fetching = true;
    }
    let spawned = std::thread::Builder::new()
        .name("cinder-directory-list".into())
        .spawn(|| {
            let _ = crate::breaker::guard("directory.list", fetch_list);
            state().fetching = false;
        });
    if let Err(e) = spawned {
        let mut s = state();
        s.fetching = false;
        s.error = Some(format!("can't ask the site: {e}"));
    }
}

fn load_cache() -> Option<(Registry, Option<String>)> {
    let d = dir()?;
    let body = std::fs::read(d.join("registry.json")).ok()?;
    let etag = std::fs::read_to_string(d.join("registry.etag")).ok();
    Some((registry::parse(&body).ok()?, etag))
}

fn fetch_list() {
    let etag = {
        let mut s = state();
        if s.registry.is_none() {
            if let Some((r, e)) = load_cache() {
                s.registry = Some(Arc::new(r));
                s.etag = e;
            }
        }
        s.registry.as_ref().and(s.etag.clone())
    };
    let t0 = Instant::now();
    let got = crate::web::fetch(
        REGISTRY_URL,
        &[install::SITE_HOST],
        etag.as_deref(),
        MAX_LIST,
    );
    // a new list: parsed, as sent, its etag. none = unchanged
    type Fresh = Option<(Registry, Vec<u8>, Option<String>)>;
    let result: Result<Fresh, String> = match got {
        Ok(g) if g.status == 304 => Ok(None),
        Ok(g) if g.status == 200 => registry::parse(&g.body).map(|r| Some((r, g.body, g.etag))),
        Ok(g) => Err(format!("the site answered {}", g.status)),
        Err(e) => Err(e),
    };
    let reg = {
        let mut s = state();
        s.checked = Some(Instant::now());
        match result {
            Ok(Some((r, body, etag))) => {
                log::info!(
                    "directory: {} plugin(s), {} theme(s), {} taken down{} ({} ms)",
                    r.plugins.len(),
                    r.themes.len(),
                    r.removed.len(),
                    if r.skipped > 0 {
                        format!(", {} entries skipped", r.skipped)
                    } else {
                        String::new()
                    },
                    t0.elapsed().as_millis()
                );
                if let Some(d) = dir() {
                    let _ = std::fs::create_dir_all(&d);
                    let _ = std::fs::write(d.join("registry.json"), &body);
                    match &etag {
                        Some(e) => std::fs::write(d.join("registry.etag"), e),
                        None => std::fs::remove_file(d.join("registry.etag")),
                    }
                    .ok();
                }
                s.registry = Some(Arc::new(r));
                s.etag = etag;
                s.error = None;
            }
            Ok(None) => {
                log::info!(
                    "directory: list unchanged ({} ms)",
                    t0.elapsed().as_millis()
                );
                s.error = None;
            }
            Err(e) => {
                log::warn!("directory: list not loaded: {e}");
                s.error = Some(e);
            }
        }
        s.registry.clone()
    };
    if let Some(r) = reg {
        apply_removals(&r);
    }
}

/// switches off copies cinder installed that the site took down
fn apply_removals(reg: &Registry) {
    let Some(file) = record_file() else { return };
    let mut installed = Installed::load(&file);
    let mut settings = crate::settings::Settings::load();
    let (mut changed, mut settings_changed) = (false, false);
    let mut gone = Vec::new();
    for kind in [Kind::Plugin, Kind::Theme] {
        for (id, rec) in installed.of_mut(kind).iter_mut() {
            let removed = reg.is_removed(kind, id);
            if removed == rec.removed {
                continue;
            }
            rec.removed = removed;
            changed = true;
            if !removed {
                log::info!("directory: {} {id} is listed again", kind.word());
                continue;
            }
            log::warn!(
                "directory: {} {id} was taken down from the directory, switching it off",
                kind.word()
            );
            gone.push(id.clone());
            match kind {
                Kind::Plugin => settings_changed |= settings.enabled_plugins.remove(id),
                Kind::Theme if settings.active_theme.as_deref() == Some(id) => {
                    settings.active_theme = None;
                    settings_changed = true;
                }
                Kind::Theme => {}
            }
        }
    }
    if changed {
        if let Err(e) = installed.save(&file) {
            log::warn!("directory: couldn't save what's installed: {e}");
        }
        state().installed = Some(installed);
    }
    if settings_changed {
        if let Err(e) = settings.save() {
            log::warn!("directory: couldn't save settings: {e}");
        }
        crate::plugins::sync();
    }
    if !gone.is_empty() {
        let text = format!(
            "{} {} taken down from the Cinder directory, so Cinder switched {} off.",
            gone.join(", "),
            if gone.len() == 1 { "was" } else { "were" },
            if gone.len() == 1 { "it" } else { "them" },
        );
        crate::notifications::cinder(
            "Taken down from the directory",
            &text,
            crate::notifications::Kind::Warning,
        );
    }
}

/// the dll release the launcher installed, when the loaded dll is that one
pub(crate) fn cinder_release() -> Option<String> {
    static RELEASE: OnceLock<Option<String>> = OnceLock::new();
    RELEASE
        .get_or_init(|| {
            let bin = crate::paths::root()?.join("bin");
            let me = own_path()?;
            if !me.eq_ignore_ascii_case(bin.join("cinder.dll").as_os_str()) {
                return None;
            }
            let v: serde_json::Value =
                serde_json::from_slice(&std::fs::read(bin.join("versions.json")).ok()?).ok()?;
            let dll = v.get("dll")?.as_str()?;
            registry::version(dll).map(|_| dll.to_string())
        })
        .clone()
}

fn own_path() -> Option<std::ffi::OsString> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    let mut module = std::ptr::null_mut();
    let flags =
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let here = own_path as *const () as *const u16;
    if unsafe { GetModuleHandleExW(flags, here, &mut module) } == 0 {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    (n > 0 && n < buf.len()).then(|| std::ffi::OsString::from_wide(&buf[..n]))
}

/// why it can't be installed now, none if it can
pub(crate) fn blocker(reg: &Registry, kind: Kind, item: &Item) -> Option<String> {
    if reg.is_removed(kind, &item.id) {
        return Some("Taken down from the directory".into());
    }
    if item.download.is_none() {
        return Some("No download yet".into());
    }
    if let Err(e) = install::url(kind, item) {
        return Some(capital(&e));
    }
    if let Some(min) = &item.min_cinder_version {
        match cinder_release() {
            Some(v) if !registry::newer(min, &v) => {}
            Some(v) => return Some(format!("Needs Cinder {min} or newer (this is {v})")),
            None => {
                return Some(format!(
                    "Needs Cinder {min} or newer; start Discord with the Cinder launcher so Cinder knows its version"
                ))
            }
        }
    }
    None
}

pub(crate) fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// where a listing would go on disk, and whether cinder may write there
fn target(kind: Kind, id: &str) -> Option<PathBuf> {
    match kind {
        Kind::Plugin => crate::paths::plugins_dir().map(|d| d.join(id)),
        Kind::Theme => crate::paths::themes_dir().map(|d| d.join(format!("{id}.json"))),
    }
}

/// installs or updates it in the background, its plugin dependencies first
pub(crate) fn install(kind: Kind, id: &str) {
    let key = (kind, id.to_string());
    {
        let mut s = state();
        if !s.busy.insert(key.clone()) {
            return;
        }
        s.outcome.remove(&key);
    }
    let spawned = std::thread::Builder::new()
        .name("cinder-directory-install".into())
        .spawn(move || {
            let mut result = Err("something went wrong in Cinder".to_string());
            let _ = crate::breaker::guard("directory.install", || {
                result = install_now(kind, &key.1, &mut BTreeSet::new());
            });
            if let Err(e) = &result {
                log::warn!("directory: {} {} not installed: {e}", kind.word(), key.1);
            }
            tell(kind, &key.1, &result);
            let mut s = state();
            s.busy.remove(&key);
            s.outcome.insert(key, result);
        });
    if let Err(e) = spawned {
        let mut s = state();
        s.busy.remove(&(kind, id.to_string()));
        s.outcome
            .insert((kind, id.to_string()), Err(format!("can't start: {e}")));
    }
}

/// how an install went, as a notification
fn tell(kind: Kind, id: &str, result: &Result<String, String>) {
    use crate::notifications::{cinder, Kind as N};
    match result {
        Ok(done) => cinder(done, "", N::Success),
        Err(e) => {
            let name = state()
                .registry
                .as_ref()
                .and_then(|r| r.find(kind, id).map(|i| i.name.clone()))
                .unwrap_or_else(|| id.to_string());
            cinder(&format!("Couldn't install {name}"), e, N::Error);
        }
    }
}

fn install_now(kind: Kind, id: &str, visiting: &mut BTreeSet<String>) -> Result<String, String> {
    let reg = state()
        .registry
        .clone()
        .ok_or("the directory hasn't loaded yet")?;
    let item = reg
        .find(kind, id)
        .ok_or("it isn't listed in the directory any more")?
        .clone();
    if let Some(why) = blocker(&reg, kind, &item) {
        return Err(why);
    }
    visiting.insert(item.id.clone());
    for dep in &item.dependencies {
        if visiting.contains(dep) {
            continue;
        }
        let have = target(Kind::Plugin, dep).is_some_and(|p| p.exists());
        if have {
            continue;
        }
        visiting.insert(dep.clone());
        install_now(Kind::Plugin, dep, visiting)
            .map_err(|e| format!("it needs {dep}, which couldn't be installed: {e}"))?;
    }

    let file = record_file().ok_or("LOCALAPPDATA isn't set")?;
    let mut installed = Installed::load(&file);
    let to = target(kind, &item.id).ok_or("LOCALAPPDATA isn't set")?;
    let ours = installed.of(kind).contains_key(&item.id);
    if to.exists() && !ours && !(kind == Kind::Plugin && item.official) {
        return Err(format!(
            "there's already a {} called {} that wasn't installed from the directory. Rename or remove it first",
            kind.word(),
            item.id
        ));
    }

    let t0 = Instant::now();
    let bytes = install::fetch(kind, &item)?;
    match kind {
        Kind::Plugin => {
            let plugins = crate::paths::plugins_dir().ok_or("LOCALAPPDATA isn't set")?;
            let staging = staging().ok_or("LOCALAPPDATA isn't set")?;
            install::put_plugin(&item, &bytes, &plugins, &staging)?;
        }
        Kind::Theme => {
            let themes = crate::paths::themes_dir().ok_or("LOCALAPPDATA isn't set")?;
            install::put_theme(&item, &bytes, &themes)?;
        }
    }
    installed.of_mut(kind).insert(
        item.id.clone(),
        Record {
            version: item.version.clone(),
            sha256: Some(install::sha256_hex(&bytes)),
            commit: item.merged_sha.clone(),
            removed: false,
        },
    );
    installed.save(&file)?;
    state().installed = Some(installed);
    let version = item.version.as_deref().unwrap_or("");
    log::info!(
        "directory: installed {} {} {version} ({} bytes, {} ms)",
        kind.word(),
        item.id,
        bytes.len(),
        t0.elapsed().as_millis()
    );
    Ok(format!("Installed {} {version}", item.name)
        .trim_end()
        .to_string())
}

/// whether the listing is newer than the copy cinder installed: a higher version, or
/// the same one at another commit the site picked
pub(crate) fn update_for(item: &Item, rec: &Record) -> bool {
    if let (Some(new), Some(old)) = (&item.version, &rec.version) {
        if registry::newer(new, old) {
            return true;
        }
        if registry::newer(old, new) {
            return false;
        }
    }
    item.merged_sha.is_some() && rec.commit.is_some() && item.merged_sha != rec.commit
}

/// sample listings for the ui preview, marked as just checked so nothing gets fetched
#[cfg(test)]
pub(crate) fn preview(json: &str, busy: &[&str], failed: &[(&str, &str)]) {
    let mut s = state();
    s.registry = Some(Arc::new(registry::parse(json.as_bytes()).unwrap()));
    s.installed = Some(Installed::default());
    s.checked = Some(Instant::now());
    s.busy = busy
        .iter()
        .map(|id| (Kind::Plugin, id.to_string()))
        .collect();
    s.outcome = failed
        .iter()
        .map(|(id, e)| ((Kind::Plugin, id.to_string()), Err(e.to_string())))
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(version: &str, sha: &str) -> Item {
        Item {
            id: "a".into(),
            name: "A".into(),
            author: None,
            author_url: None,
            summary: None,
            version: Some(version.into()),
            min_cinder_version: None,
            merged_sha: Some(sha.into()),
            dependencies: Vec::new(),
            official: false,
            download: None,
        }
    }

    fn rec(version: &str, sha: &str) -> Record {
        Record {
            version: Some(version.into()),
            sha256: None,
            commit: Some(sha.into()),
            removed: false,
        }
    }

    #[test]
    #[ignore = "uses the internet"]
    fn live_directory_list() {
        let hosts = [install::SITE_HOST];
        let g = crate::web::fetch(REGISTRY_URL, &hosts, None, MAX_LIST).unwrap();
        assert_eq!(g.status, 200);
        let r = registry::parse(&g.body).unwrap();
        println!(
            "{} plugin(s), {} theme(s), {} removed, {} skipped",
            r.plugins.len(),
            r.themes.len(),
            r.removed.len(),
            r.skipped
        );
        for i in r.plugins.iter().chain(&r.themes) {
            println!(
                "  {} {:?} download {}",
                i.id,
                i.version,
                i.download.is_some()
            );
        }
        assert!(!r.plugins.is_empty() && r.skipped == 0);
        let etag = g.etag.expect("the site sends an etag");
        let again = crate::web::fetch(REGISTRY_URL, &hosts, Some(&etag), MAX_LIST).unwrap();
        assert_eq!(
            again.status, 304,
            "the same list comes back as not modified"
        );
        assert!(again.body.is_empty());
        let elsewhere = crate::web::fetch("https://example.com/", &hosts, None, 1024);
        assert!(elsewhere.is_err(), "only the listed hosts");
    }

    #[test]
    #[ignore = "uses the internet"]
    fn live_site_install() {
        let g = crate::web::fetch(REGISTRY_URL, &[install::SITE_HOST], None, MAX_LIST).unwrap();
        let reg = registry::parse(&g.body).unwrap();
        let d = crate::testutil::TempDir::new("dir-live-site");
        let (plugins, staging) = (d.path().join("plugins"), d.path().join("staging"));
        let mut done = 0;
        for item in reg.plugins.iter().filter(|i| i.download.is_some()) {
            assert_eq!(blocker(&reg, Kind::Plugin, item), None, "{}", item.id);
            let bytes = install::fetch(Kind::Plugin, item).unwrap();
            install::put_plugin(item, &bytes, &plugins, &staging).unwrap();
            let e = crate::catalog::read_plugin(&item.id, &plugins.join(&item.id));
            assert!(e.problems.is_empty(), "{}: {:?}", item.id, e.problems);
            println!(
                "{} {:?}: {} bytes, checksum ok, installed as {:?} {:?}",
                item.id,
                item.version,
                bytes.len(),
                e.name,
                e.version
            );
            done += 1;
        }
        assert!(done > 0, "nothing on the site to install yet");
        // a byte off and it's refused
        let mut item = reg
            .plugins
            .iter()
            .find(|i| i.download.is_some())
            .unwrap()
            .clone();
        item.download.as_mut().unwrap().size = Some(1);
        assert!(install::fetch(Kind::Plugin, &item)
            .unwrap_err()
            .contains("bytes"));
    }

    #[test]
    fn updates_are_newer_versions_or_a_new_commit() {
        assert!(update_for(&item("1.1.0", "b"), &rec("1.0.0", "a")));
        assert!(update_for(&item("1.0.0", "b"), &rec("1.0.0", "a")));
        assert!(!update_for(&item("1.0.0", "a"), &rec("1.0.0", "a")));
        assert!(
            !update_for(&item("1.0.0", "b"), &rec("1.2.0", "a")),
            "older"
        );
    }

    #[test]
    fn what_stops_an_install() {
        let reg = registry::parse(
            br#"{"schemaVersion":1,"plugins":[
              {"id":"none","name":"N","download":null},
              {"id":"far","name":"F","download":{"url":"https://example.com/x.zip","format":"zip","sha256":"a","size":1}},
              {"id":"new","name":"W","minCinderVersion":"99.0.0","download":{"url":"/api/plugins/new/commits/0123456/download","format":"zip","sha256":"a","size":1}},
              {"id":"ok","name":"O","download":{"url":"/api/plugins/ok/commits/0123456/download","format":"zip","sha256":"a","size":1}}],
              "removed":["gone"]}"#,
        )
        .unwrap();
        let why = |id: &str| blocker(&reg, Kind::Plugin, reg.find(Kind::Plugin, id).unwrap());
        assert_eq!(why("none").as_deref(), Some("No download yet"));
        assert!(why("far").unwrap().contains("cinderclient.xyz"));
        assert!(why("new").unwrap().starts_with("Needs Cinder 99.0.0"));
        assert_eq!(why("ok"), None);
    }
}
