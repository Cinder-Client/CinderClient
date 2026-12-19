//! the installer api on cinderclient.xyz: update check + verified downloads

use super::http::{self, Url};
use super::version::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const BASE: &str = "https://cinderclient.xyz/api/installer";
/// the server's upload limit
pub const MAX_FILE: usize = 200 << 20;
const MAX_JSON: usize = 4 << 20;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub component: String,
    pub version: String,
    pub size: u64,
    pub sha256: String,
    pub download_path: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub changelog: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub latest: Option<Release>,
    #[serde(default)]
    pub changes: Vec<Change>,
}

impl Status {
    /// latest, if it's really newer than what's installed (not just the server saying so)
    pub fn newer_than(&self, installed: Option<Version>) -> Option<(&Release, Version)> {
        let r = self.latest.as_ref()?;
        let v = Version::parse(&r.version)?;
        installed.is_none_or(|i| v > i).then_some((r, v))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Updates {
    pub injector: Status,
    pub dll: Status,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorInfo,
}

#[derive(Deserialize)]
struct ErrorInfo {
    code: String,
    message: String,
}

fn api_error(r: &http::Response) -> String {
    match serde_json::from_slice::<ErrorBody>(&r.body) {
        Ok(b) => format!("{} ({})", b.error.message, b.error.code),
        Err(_) => format!("the server answered {}", r.status),
    }
}

pub fn updates_url(base: &str, injector: Option<Version>, dll: Option<Version>) -> String {
    let mut q = Vec::new();
    if let Some(v) = injector {
        q.push(format!("injector={v}"));
    }
    if let Some(v) = dll {
        q.push(format!("dll={v}"));
    }
    if q.is_empty() {
        format!("{base}/updates")
    } else {
        format!("{base}/updates?{}", q.join("&"))
    }
}

pub fn parse_updates(body: &[u8]) -> Result<Updates, String> {
    serde_json::from_slice(body).map_err(|e| format!("the update info didn't make sense: {e}"))
}

pub fn check(
    base: &str,
    injector: Option<Version>,
    dll: Option<Version>,
) -> Result<Updates, String> {
    let r = http::get(&updates_url(base, injector, dll), MAX_JSON)?;
    if r.status != 200 {
        return Err(api_error(&r));
    }
    parse_updates(&r.body)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Exe,
    Dll,
}

/// a 64 bit windows exe or dll, from its pe header
pub fn pe_kind(b: &[u8]) -> Option<Kind> {
    if b.len() < 0x40 || &b[..2] != b"MZ" {
        return None;
    }
    let pe = u32::from_le_bytes(b[0x3c..0x40].try_into().ok()?) as usize;
    let h = b.get(pe..pe + 24)?;
    if &h[..4] != b"PE\0\0" || u16::from_le_bytes([h[4], h[5]]) != 0x8664 {
        return None;
    }
    let flags = u16::from_le_bytes([h[22], h[23]]);
    if flags & 0x0002 == 0 {
        return None;
    }
    Some(if flags & 0x2000 != 0 {
        Kind::Dll
    } else {
        Kind::Exe
    })
}

pub fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// everything a downloaded file has to pass before it goes anywhere near the disk
pub fn verify(rel: &Release, want: Kind, r: &http::Response) -> Result<(), String> {
    if r.status != 200 {
        return Err(api_error(r));
    }
    if r.body.len() as u64 != rel.size {
        return Err(format!(
            "the download is {} bytes, the server said {}",
            r.body.len(),
            rel.size
        ));
    }
    let got = sha256_hex(&r.body);
    if !got.eq_ignore_ascii_case(&rel.sha256) {
        return Err("the download's SHA-256 doesn't match, it was damaged or tampered with".into());
    }
    if let Some(h) = &r.sha256 {
        if !got.eq_ignore_ascii_case(h) {
            return Err("the download's SHA-256 doesn't match its header".into());
        }
    }
    if let Some(v) = &r.version {
        if Version::parse(v) != Version::parse(&rel.version) {
            return Err(format!("asked for {} but got {v}", rel.version));
        }
    }
    match pe_kind(&r.body) {
        Some(k) if k == want => Ok(()),
        _ => Err(format!(
            "the download isn't a 64-bit Windows {}",
            if want == Kind::Exe { "program" } else { "DLL" }
        )),
    }
}

/// downloads one release and checks it. nothing is written to disk here
pub fn download(
    base: &str,
    rel: &Release,
    want: Kind,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Vec<u8>, String> {
    let component = if want == Kind::Exe { "injector" } else { "dll" };
    if rel.component != component {
        return Err(format!(
            "expected a {component} release, got {}",
            rel.component
        ));
    }
    if Version::parse(&rel.version).is_none() || !is_sha256(&rel.sha256) {
        return Err("the release info is incomplete".into());
    }
    if rel.size == 0 || rel.size > MAX_FILE as u64 {
        return Err(format!(
            "the release is {} bytes, that can't be right",
            rel.size
        ));
    }
    // only paths on the same site
    if !rel.download_path.starts_with('/') || rel.download_path.starts_with("//") {
        return Err("the download address isn't on the update server".into());
    }
    let url = format!("{}{}", Url::parse(base)?.origin(), rel.download_path);
    let total = rel.size;
    let r = http::get_with(&url, MAX_FILE, &mut |n| progress(n as u64, total))?;
    verify(rel, want, &r)?;
    Ok(r.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the example answer from the api docs
    const EXAMPLE: &str = r#"{
      "injector": {
        "current": "1.0.0",
        "latest": {
          "component": "injector", "version": "1.0.0", "changelog": "- First release",
          "fileName": "cinder-injector.exe", "size": 812032,
          "sha256": "4e1b8c2d9f0a7e3c6b5d8a1f4e7c0b3d6a9f2e5c8b1d4a7f0e3c6b9d2a5f8e1c",
          "publishedAt": "2026-12-01T10:00:00.000Z",
          "downloadPath": "/api/installer/injector/versions/1.0.0/download"
        },
        "updateAvailable": false,
        "changes": []
      },
      "dll": {
        "current": "1.4.0",
        "latest": {
          "component": "dll", "version": "1.4.2", "changelog": "- Fixed a crash on startup",
          "fileName": "cinder.dll", "size": 2483712,
          "sha256": "9f2c0d7e4b1a5c8f3e6d2b9a7c4f1e0d8b5a2c9f6e3d0b7a4c1f8e5d2b9a6c3f",
          "publishedAt": "2026-12-19T18:42:07.512Z",
          "downloadPath": "/api/installer/dll/versions/1.4.2/download"
        },
        "updateAvailable": true,
        "changes": [
          { "version": "1.4.2", "changelog": "- Fixed a crash on startup", "publishedAt": "2026-12-19T18:42:07.512Z" },
          { "version": "1.4.1", "changelog": "- Faster plugin loading", "publishedAt": "2026-12-12T09:15:00.000Z" }
        ]
      }
    }"#;

    #[test]
    fn reads_the_documented_answer() {
        let u = parse_updates(EXAMPLE.as_bytes()).unwrap();
        let v = |s| Version::parse(s);
        assert!(u.injector.newer_than(v("1.0.0")).is_none());
        let (r, ver) = u.dll.newer_than(v("1.4.0")).unwrap();
        assert_eq!((r.component.as_str(), ver), ("dll", Version(1, 4, 2)));
        assert_eq!(u.dll.changes.len(), 2);
        assert!(u.dll.newer_than(v("1.5.0")).is_none(), "installed is newer");
        assert!(u.dll.newer_than(None).is_some(), "not installed");
        // nothing uploaded yet
        let empty = parse_updates(
            br#"{"injector":{"current":null,"latest":null,"updateAvailable":false,"changes":[]},
                 "dll":{"current":null,"latest":null,"updateAvailable":false,"changes":[]}}"#,
        )
        .unwrap();
        assert!(empty.dll.newer_than(None).is_none());
    }

    #[test]
    fn update_urls() {
        assert_eq!(
            updates_url(BASE, Some(Version(0, 1, 0)), Some(Version(1, 4, 0))),
            "https://cinderclient.xyz/api/installer/updates?injector=0.1.0&dll=1.4.0"
        );
        assert_eq!(
            updates_url(BASE, Some(Version(0, 1, 0)), None),
            format!("{BASE}/updates?injector=0.1.0")
        );
    }

    fn fake_pe(dll: bool, machine: u16) -> Vec<u8> {
        let mut b = vec![0u8; 0x200];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        let flags: u16 = 0x0022 | if dll { 0x2000 } else { 0 };
        b[0x96..0x98].copy_from_slice(&flags.to_le_bytes());
        b
    }

    #[test]
    fn pe_headers() {
        assert_eq!(pe_kind(&fake_pe(false, 0x8664)), Some(Kind::Exe));
        assert_eq!(pe_kind(&fake_pe(true, 0x8664)), Some(Kind::Dll));
        assert_eq!(pe_kind(&fake_pe(false, 0x14c)), None, "32 bit");
        assert_eq!(pe_kind(b"MZ not really"), None);
        assert_eq!(pe_kind(b"<html>"), None);
        let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(pe_kind(&me), Some(Kind::Exe), "the test binary itself");
    }

    #[test]
    fn downloads_are_checked() {
        let body = fake_pe(true, 0x8664);
        let rel = Release {
            component: "dll".into(),
            version: "1.4.2".into(),
            size: body.len() as u64,
            sha256: sha256_hex(&body),
            download_path: "/x".into(),
        };
        let resp = |body: Vec<u8>, version: Option<&str>| http::Response {
            status: 200,
            body,
            version: version.map(String::from),
            sha256: None,
        };
        assert!(verify(&rel, Kind::Dll, &resp(body.clone(), Some("1.4.2"))).is_ok());
        assert!(
            verify(&rel, Kind::Exe, &resp(body.clone(), None)).is_err(),
            "wrong kind"
        );
        assert!(
            verify(&rel, Kind::Dll, &resp(body.clone(), Some("1.4.1"))).is_err(),
            "wrong version"
        );
        let mut bad = body.clone();
        bad[0x100] ^= 1;
        assert!(verify(&rel, Kind::Dll, &resp(bad, None))
            .unwrap_err()
            .contains("SHA-256"));
        let mut short = body.clone();
        short.pop();
        assert!(verify(&rel, Kind::Dll, &resp(short, None)).is_err());
        let not_found = http::Response {
            status: 404,
            body: br#"{"error":{"code":"NOT_FOUND","message":"Version not found."}}"#.to_vec(),
            version: None,
            sha256: None,
        };
        assert_eq!(
            verify(&rel, Kind::Dll, &not_found).unwrap_err(),
            "Version not found. (NOT_FOUND)"
        );
        let mut far = rel.clone();
        far.download_path = "//evil.example/x".into();
        assert!(download(BASE, &far, Kind::Dll, &mut |_, _| {})
            .unwrap_err()
            .contains("isn't on the update server"));
        assert!(download(BASE, &rel, Kind::Exe, &mut |_, _| {})
            .unwrap_err()
            .contains("expected a injector"));
    }

    #[test]
    fn sha256_known_value() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// talks to the real server
    #[test]
    #[ignore = "needs internet"]
    fn live_update_check() {
        let u = check(BASE, Some(Version(0, 0, 1)), None).unwrap();
        println!(
            "injector latest: {:?}",
            u.injector.latest.as_ref().map(|r| &r.version)
        );
        println!(
            "dll latest: {:?}",
            u.dll.latest.as_ref().map(|r| &r.version)
        );
    }
}
