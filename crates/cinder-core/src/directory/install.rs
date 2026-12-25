//! downloads from the directory: where they may come from, checking them, and putting
//! them in place without ever leaving a half-installed copy

use super::registry::{Item, Kind};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(crate) const SITE: &str = "https://cinderclient.xyz";
pub(crate) const SITE_HOST: &str = "cinderclient.xyz";
const RAW_HOST: &str = "raw.githubusercontent.com";
/// old theme links, only when pinned to a commit of the client repository
const RAW_REPO: &str = "https://raw.githubusercontent.com/Cinder-Client/CinderClient/";
pub(crate) const MAX_PACKAGE: usize = 16 * 1024 * 1024;
pub(crate) const MAX_THEME: usize = 1024 * 1024;

/// what got installed from the directory, so removals and updates only touch these
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Installed {
    #[serde(default)]
    pub plugins: BTreeMap<String, Record>,
    #[serde(default)]
    pub themes: BTreeMap<String, Record>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Record {
    pub version: Option<String>,
    pub sha256: Option<String>,
    pub commit: Option<String>,
    /// taken down from the directory, switched off
    #[serde(default)]
    pub removed: bool,
}

impl Installed {
    pub(crate) fn load(file: &Path) -> Installed {
        std::fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self, file: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        write_replacing(file, &json)
    }

    pub(crate) fn of(&self, kind: Kind) -> &BTreeMap<String, Record> {
        match kind {
            Kind::Plugin => &self.plugins,
            Kind::Theme => &self.themes,
        }
    }

    pub(crate) fn of_mut(&mut self, kind: Kind) -> &mut BTreeMap<String, Record> {
        match kind {
            Kind::Plugin => &mut self.plugins,
            Kind::Theme => &mut self.themes,
        }
    }
}

/// temp file next to it, then a rename over it
fn write_replacing(file: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, file).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn hex(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// the full address to fetch, if it's one cinder downloads from
pub(crate) fn url(kind: Kind, item: &Item) -> Result<String, String> {
    let d = item
        .download
        .as_ref()
        .ok_or("there's no download for it yet")?;
    let want = match kind {
        Kind::Plugin => "zip",
        Kind::Theme => "json",
    };
    if !d.format.eq_ignore_ascii_case(want) {
        return Err(format!(
            "the download is a {}, a {} has to be a {want}",
            d.format,
            kind.word()
        ));
    }
    let full = if d.url.starts_with('/') {
        format!("{SITE}{}", d.url)
    } else {
        d.url.clone()
    };
    if let Some(path) = full.strip_prefix(&format!("{SITE}/api/")) {
        // <plugins|themes>/<id>/commits/<sha>/download, nothing else
        let parts: Vec<&str> = path.split('/').collect();
        let ok = matches!(parts.as_slice(),
            [p, id, "commits", sha, "download"]
                if *p == kind.plural() && *id == item.id && hex(sha, 7, 64));
        if !ok {
            return Err("the download address isn't one the site uses".into());
        }
        if d.sha256.is_none() || d.size.is_none() {
            return Err("the site didn't give a checksum for it".into());
        }
        return Ok(full);
    }
    if kind == Kind::Theme {
        if let Some(rest) = full.strip_prefix(RAW_REPO) {
            let (commit, file) = rest.split_once('/').unwrap_or((rest, ""));
            if hex(commit, 40, 40)
                && super::zip::safe_name(file)
                && file.ends_with(".json")
                && !file.contains(['?', '#', '%'])
            {
                return Ok(full);
            }
        }
    }
    Err("downloads only come from cinderclient.xyz".into())
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// the whole answer checked against the listing's size and sha-256
pub(crate) fn check(item: &Item, bytes: &[u8]) -> Result<(), String> {
    let Some(d) = &item.download else {
        return Err("there's no download for it yet".into());
    };
    if let Some(size) = d.size {
        if bytes.len() as u64 != size {
            return Err(format!(
                "the download is {} bytes, the site said {size}",
                bytes.len()
            ));
        }
    }
    if let Some(want) = &d.sha256 {
        if !hex(want, 64, 64) {
            return Err("the site's checksum isn't a SHA-256".into());
        }
        if !sha256_hex(bytes).eq_ignore_ascii_case(want) {
            return Err("the download doesn't match the site's checksum".into());
        }
    }
    Ok(())
}

/// over the network, checked
pub(crate) fn fetch(kind: Kind, item: &Item) -> Result<Vec<u8>, String> {
    let url = url(kind, item)?;
    let max = match kind {
        Kind::Plugin => MAX_PACKAGE,
        Kind::Theme => MAX_THEME,
    };
    let got = crate::web::fetch(&url, &[SITE_HOST, RAW_HOST], None, max)?;
    match got.status {
        200 => {}
        404 => return Err("the site doesn't have this version any more, refresh the list".into()),
        s => return Err(format!("the site answered {s}")),
    }
    check(item, &got.body)?;
    Ok(got.body)
}

fn unique(dir: &Path, stem: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    dir.join(format!("{stem}-{}-{nanos}", std::process::id()))
}

/// unpacks into `staging`, checks it like a local plugin, then swaps it in
pub(crate) fn put_plugin(
    item: &Item,
    zip: &[u8],
    plugins: &Path,
    staging: &Path,
) -> Result<(), String> {
    let files = super::zip::files(zip, MAX_PACKAGE)?;
    let (Some(json), Some(wasm)) = (files.get("plugin.json"), files.get("plugin.wasm")) else {
        return Err("the package needs plugin.json and plugin.wasm at its root".into());
    };
    if wasm.get(..8) != Some(&[0, b'a', b's', b'm', 0x0d, 0, 1, 0]) {
        return Err("plugin.wasm isn't a WebAssembly component".into());
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(json).map_err(|e| format!("plugin.json isn't valid: {e}"))?;
    if let Some(main) = manifest.get("main") {
        if main.as_str() != Some("plugin.wasm") {
            return Err("plugin.json has to use plugin.wasm as its \"main\"".into());
        }
    }
    std::fs::create_dir_all(staging).map_err(|e| e.to_string())?;
    let new = unique(staging, &item.id);
    let result = (|| {
        std::fs::create_dir(&new).map_err(|e| e.to_string())?;
        std::fs::write(new.join("plugin.json"), json).map_err(|e| e.to_string())?;
        std::fs::write(new.join("plugin.wasm"), wasm).map_err(|e| e.to_string())?;
        let entry = crate::catalog::read_plugin(&item.id, &new);
        if !entry.problems.is_empty() {
            return Err(format!(
                "the package can't load: {}",
                entry.problems.join("; ")
            ));
        }
        swap(&new, &plugins.join(&item.id), staging)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&new);
    }
    result
}

/// `new` takes `target`'s place. the old copy comes back if that fails
fn swap(new: &Path, target: &Path, staging: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target.parent().unwrap_or(target)).map_err(|e| e.to_string())?;
    let old = if target.exists() {
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let old = unique(staging, &format!("{name}-old"));
        std::fs::rename(target, &old)
            .map_err(|e| format!("couldn't move the installed copy aside: {e}"))?;
        Some(old)
    } else {
        None
    };
    if let Err(e) = std::fs::rename(new, target) {
        if let Some(old) = &old {
            let _ = std::fs::rename(old, target);
        }
        return Err(format!("couldn't put the new copy in place: {e}"));
    }
    if let Some(old) = old {
        let _ = std::fs::remove_dir_all(old);
    }
    Ok(())
}

/// checked like a local theme, written next to it and renamed over it
pub(crate) fn put_theme(item: &Item, bytes: &[u8], themes: &Path) -> Result<(), String> {
    let t = crate::catalog::parse_theme(&item.id, bytes);
    if !t.problems.is_empty() {
        return Err(format!(
            "the theme can't be used: {}",
            t.problems.join("; ")
        ));
    }
    write_replacing(&themes.join(format!("{}.json", item.id)), bytes)
}

#[cfg(test)]
mod tests {
    use super::super::registry::Download;
    use super::*;
    use crate::testutil::TempDir;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn item(id: &str, url: &str, format: &str, sha: Option<&str>, size: Option<u64>) -> Item {
        Item {
            id: id.into(),
            name: id.into(),
            author: None,
            author_url: None,
            summary: None,
            version: Some("1.0.0".into()),
            min_cinder_version: None,
            merged_sha: Some(SHA.into()),
            dependencies: Vec::new(),
            official: false,
            download: Some(Download {
                url: url.into(),
                format: format.into(),
                sha256: sha.map(str::to_string),
                size,
            }),
        }
    }

    #[test]
    fn only_the_sites_own_addresses() {
        let ok = format!("/api/plugins/a/commits/{SHA}/download");
        let i = item("a", &ok, "zip", Some(&"0".repeat(64)), Some(1));
        assert_eq!(
            url(Kind::Plugin, &i).unwrap(),
            format!("https://cinderclient.xyz{ok}")
        );
        let full = format!("https://cinderclient.xyz{ok}");
        assert!(url(Kind::Plugin, &item("a", &full, "zip", Some("x"), Some(1))).is_ok());
        for bad in [
            format!("/api/plugins/b/commits/{SHA}/download"),
            format!("/api/themes/a/commits/{SHA}/download"),
            format!("/api/plugins/a/commits/{SHA}/download?x=1"),
            "/api/plugins/a/commits/zz/download".to_string(),
            format!("/api/plugins/a/commits/{SHA}/../../x/download"),
            format!("https://evil.example/api/plugins/a/commits/{SHA}/download"),
            format!("https://cinderclient.xyz.evil.example/api/plugins/a/commits/{SHA}/download"),
            format!("http://cinderclient.xyz/api/plugins/a/commits/{SHA}/download"),
        ] {
            let i = item("a", &bad, "zip", Some("x"), Some(1));
            assert!(url(Kind::Plugin, &i).is_err(), "{bad}");
        }
        assert!(
            url(Kind::Plugin, &item("a", &ok, "zip", None, Some(1))).is_err(),
            "the site's own downloads need a checksum"
        );
        assert!(url(Kind::Plugin, &item("a", &ok, "json", Some("x"), Some(1))).is_err());
        let raw = format!("{RAW_REPO}{SHA}/themes/t.json");
        assert!(url(Kind::Theme, &item("t", &raw, "json", None, None)).is_ok());
        assert!(url(Kind::Plugin, &item("t", &raw, "zip", None, None)).is_err());
        for bad in [
            format!("{RAW_REPO}main/themes/t.json"),
            format!("{RAW_REPO}{SHA}/../t.json"),
            format!("{RAW_REPO}{SHA}/t.txt"),
            "https://raw.githubusercontent.com/someone/else/main/t.json".into(),
        ] {
            assert!(
                url(Kind::Theme, &item("t", &bad, "json", None, None)).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn size_and_checksum_have_to_match() {
        let body = b"hello";
        let sha = sha256_hex(body);
        assert_eq!(
            sha,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        let i = |s: Option<&str>, n: Option<u64>| item("a", "/x", "zip", s, n);
        assert!(check(&i(Some(&sha), Some(5)), body).is_ok());
        assert!(check(&i(Some(&sha.to_uppercase()), Some(5)), body).is_ok());
        assert!(check(&i(Some(&sha), Some(6)), body)
            .unwrap_err()
            .contains("bytes"));
        assert!(check(&i(Some(&"0".repeat(64)), Some(5)), body).is_err());
        assert!(check(&i(Some("abc"), Some(5)), body).is_err());
        assert!(check(&i(None, None), body).is_ok(), "old theme links");
    }

    fn manifest(main: &str) -> String {
        format!(r#"{{"name":"A","version":"1.0.0","api":"0.1","main":"{main}"}}"#)
    }
    const WASM: &[u8] = &[0, b'a', b's', b'm', 0x0d, 0, 1, 0, 9, 9];

    #[test]
    fn a_good_package_replaces_the_old_copy() {
        let d = TempDir::new("dir-install");
        let (plugins, staging) = (d.path().join("plugins"), d.path().join("staging"));
        std::fs::create_dir_all(plugins.join("a")).unwrap();
        std::fs::write(plugins.join("a").join("old.txt"), b"old").unwrap();
        let i = item("a", "/x", "zip", None, None);
        let json = manifest("plugin.wasm");
        let z = super::super::zip::tests::make(
            &[
                ("plugin.json", json.as_bytes()),
                ("plugin.wasm", WASM),
                ("README.md", b"hi"),
            ],
            true,
        );
        put_plugin(&i, &z, &plugins, &staging).unwrap();
        let a = plugins.join("a");
        assert_eq!(std::fs::read(a.join("plugin.wasm")).unwrap(), WASM);
        assert!(!a.join("old.txt").exists(), "the old copy is gone");
        assert!(
            !a.join("README.md").exists(),
            "only the plugin's two files come out"
        );
        assert_eq!(
            std::fs::read_dir(&staging).unwrap().count(),
            0,
            "nothing left in staging"
        );
    }

    #[test]
    fn a_bad_package_leaves_the_old_copy_alone() {
        let d = TempDir::new("dir-install-bad");
        let (plugins, staging) = (d.path().join("plugins"), d.path().join("staging"));
        std::fs::create_dir_all(plugins.join("a")).unwrap();
        std::fs::write(plugins.join("a").join("plugin.wasm"), b"old").unwrap();
        let i = item("a", "/x", "zip", None, None);
        let good = manifest("plugin.wasm");
        let cases: Vec<(Vec<u8>, &str)> = vec![
            (
                super::super::zip::tests::make(&[("plugin.json", good.as_bytes())], false),
                "needs plugin.json and plugin.wasm",
            ),
            (
                super::super::zip::tests::make(
                    &[
                        ("plugin.json", good.as_bytes()),
                        ("plugin.wasm", b"\0asm\x01\0\0\0"),
                    ],
                    false,
                ),
                "component",
            ),
            (
                super::super::zip::tests::make(
                    &[
                        ("plugin.json", manifest("other.wasm").as_bytes()),
                        ("plugin.wasm", WASM),
                    ],
                    false,
                ),
                "\"main\"",
            ),
            (
                super::super::zip::tests::make(
                    &[
                        ("plugin.json", br#"{"name":"A","api":"9.9"}"#),
                        ("plugin.wasm", WASM),
                    ],
                    false,
                ),
                "can't load",
            ),
            (
                super::super::zip::tests::make(
                    &[("x/plugin.json", good.as_bytes()), ("x/plugin.wasm", WASM)],
                    false,
                ),
                "at its root",
            ),
            (b"junk".to_vec(), "ZIP"),
        ];
        for (z, why) in cases {
            let e = put_plugin(&i, &z, &plugins, &staging).unwrap_err();
            assert!(e.contains(why), "{e} / {why}");
            assert_eq!(
                std::fs::read(plugins.join("a").join("plugin.wasm")).unwrap(),
                b"old"
            );
        }
        let left = std::fs::read_dir(&staging).map(|r| r.count()).unwrap_or(0);
        assert_eq!(left, 0, "staging cleaned up");
    }

    #[test]
    fn themes_are_checked_and_replaced() {
        let d = TempDir::new("dir-theme");
        let i = item("t", "/x", "json", None, None);
        let good = crate::catalog::EXAMPLE_THEME.as_bytes();
        put_theme(&i, good, d.path()).unwrap();
        assert_eq!(std::fs::read(d.path().join("t.json")).unwrap(), good);
        assert!(put_theme(&i, b"{\"colors\":{\"x\":\"not a colour\"}}", d.path()).is_err());
        assert!(put_theme(&i, b"nope", d.path()).is_err());
        assert_eq!(
            std::fs::read(d.path().join("t.json")).unwrap(),
            good,
            "kept"
        );
    }

    #[test]
    fn the_record_round_trips() {
        let d = TempDir::new("dir-record");
        let f = d.path().join("directory").join("installed.json");
        assert_eq!(Installed::load(&f), Installed::default());
        let mut i = Installed::default();
        i.plugins.insert(
            "a".into(),
            Record {
                version: Some("1.0.0".into()),
                sha256: None,
                commit: Some(SHA.into()),
                removed: false,
            },
        );
        i.save(&f).unwrap();
        assert_eq!(Installed::load(&f), i);
    }
}
