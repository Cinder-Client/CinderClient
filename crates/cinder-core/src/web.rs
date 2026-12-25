//! web requests and links for plugins, through winhttp (windows' own tls and proxy
//! settings)
//!
//! only https, only to sites the plugin lists as "web:<host>" and i allowed. never
//! discord's own (nobody's account gets driven from here) and nothing on the local
//! network. redirects aren't followed, no cookies, no windows logins. addresses, headers
//! and bodies never get logged

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Networking::WinHttp::*;

/// a permission is this + the host
pub(crate) const PERMISSION: &str = "web:";
pub(crate) const RESPONSE: &str = "cinder.web-response";
const MAX_AT_ONCE: usize = 4;
const MAX_URL: usize = 4096;
const MAX_HEADERS: usize = 8 * 1024;
const MAX_SENT: usize = 256 * 1024;
const MAX_ANSWER: usize = 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(60);

const DISCORD: [&str; 8] = [
    "discord.com",
    "discordapp.com",
    "discordapp.net",
    "discord.gg",
    "discord.media",
    "discord.dev",
    "discordsays.com",
    "discordactivities.com",
];
const LOCAL: [&str; 10] = [
    "localhost",
    "local",
    "localdomain",
    "internal",
    "intranet",
    "lan",
    "home",
    "corp",
    "private",
    "arpa",
];
const METHODS: [&str; 6] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
/// winhttp's business, or a way around the rules
const NOT_YOURS: [&str; 10] = [
    "host",
    "cookie",
    "content-length",
    "connection",
    "transfer-encoding",
    "upgrade",
    "expect",
    "te",
    "trailer",
    "user-agent",
];

/// a public site by name: "api.example.com"
pub(crate) fn check_host(host: &str) -> Result<(), String> {
    let labels: Vec<&str> = host.split('.').collect();
    let last = labels.last().copied().unwrap_or("");
    let shaped = host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        // ip addresses end in a number
        && last.starts_with(|c: char| c.is_ascii_lowercase());
    if !shaped {
        return Err(
            "it has to be a site's full name in lowercase, like api.example.com (no IP addresses)"
                .into(),
        );
    }
    if LOCAL.contains(&last) {
        return Err("plugins can't reach the local network".into());
    }
    if DISCORD
        .iter()
        .any(|d| host == *d || host.strip_suffix(d).is_some_and(|h| h.ends_with('.')))
    {
        return Err("plugins can't connect to Discord itself".into());
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct Url {
    host: String,
    /// path + query, starts with /
    path: String,
}

fn parse(url: &str) -> Result<Url, String> {
    if url.len() > MAX_URL {
        return Err(format!("the address is longer than {MAX_URL} bytes"));
    }
    let rest = url
        .strip_prefix("https://")
        .ok_or("the address has to start with https://")?;
    let ok = |b: u8| b.is_ascii_graphic() && !matches!(b, b'"' | b'<' | b'>' | b'\\' | b'^' | b'`');
    if !rest.bytes().all(ok) {
        return Err("the address has characters in it that need %-encoding".into());
    }
    let rest = rest.split('#').next().unwrap_or("");
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    let host = host.to_ascii_lowercase();
    // a port or user@ ends up in here too and is refused
    check_host(&host)?;
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    Ok(Url { host, path })
}

fn allowed(u: &Url, may: &dyn Fn(&str) -> bool) -> Result<(), String> {
    let p = format!("{PERMISSION}{}", u.host);
    may(&p).then_some(()).ok_or_else(|| needs(&p))
}

pub(crate) fn needs(permission: &str) -> String {
    format!(
        "this needs the permission \"{permission}\": list it in plugin.json, then it has to be allowed on the plugin's page"
    )
}

pub(crate) struct Request {
    method: String,
    url: Url,
    headers: String,
    body: Vec<u8>,
    /// biggest answer taken
    max: usize,
    agent: &'static str,
}

/// `may` = whether a permission is granted
pub(crate) fn request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<String>,
    may: &dyn Fn(&str) -> bool,
) -> Result<Request, String> {
    let method = method.to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(format!(
            "the method has to be one of {}",
            METHODS.join(", ")
        ));
    }
    let url = parse(url)?;
    allowed(&url, may)?;
    let mut lines = String::new();
    for (name, value) in headers {
        let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
        if name.is_empty() || !name.bytes().all(token) {
            return Err("a header's name has characters in it that aren't allowed".into());
        }
        let lower = name.to_ascii_lowercase();
        if NOT_YOURS.contains(&lower.as_str())
            || lower.starts_with("proxy-")
            || lower.starts_with("sec-")
        {
            return Err(format!("plugins can't set the header {lower}"));
        }
        if !value.bytes().all(|b| matches!(b, b' '..=b'~')) {
            return Err(format!(
                "the value of the header {lower} has to be plain text"
            ));
        }
        lines.push_str(&format!("{name}: {value}\r\n"));
    }
    if lines.len() > MAX_HEADERS {
        return Err("the headers can be up to 8 KiB".into());
    }
    let body = body.unwrap_or_default().into_bytes();
    if body.len() > MAX_SENT {
        return Err("the body can be up to 256 KiB".into());
    }
    if !body.is_empty() && matches!(method.as_str(), "GET" | "HEAD") {
        return Err(format!("{method} can't have a body"));
    }
    Ok(Request {
        method,
        url,
        headers: lines,
        body,
        max: MAX_ANSWER,
        agent: "CinderPlugin/0.1",
    })
}

/// what one of cinder's own requests got back
pub(crate) struct Got {
    pub status: u32,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

/// a GET of cinder's own (the plugin directory), never a plugin's. `hosts` = where it
/// may go, `etag` = what's cached, a 304 then comes back with no body
pub(crate) fn fetch(
    url: &str,
    hosts: &[&str],
    etag: Option<&str>,
    max: usize,
) -> Result<Got, String> {
    let url = parse(url)?;
    if !hosts.contains(&url.host.as_str()) {
        return Err(format!("{} isn't a site Cinder downloads from", url.host));
    }
    let mut headers = String::from("Accept: application/json, application/zip\r\n");
    if let Some(e) = etag.filter(|e| e.bytes().all(|b| matches!(b, b' '..=b'~'))) {
        headers.push_str(&format!("If-None-Match: {e}\r\n"));
    }
    let r = Request {
        method: "GET".into(),
        url,
        headers,
        body: Vec::new(),
        max,
        agent: "Cinder",
    };
    run(&r).map(|a| Got {
        status: a.status,
        etag: a.etag,
        body: a.body,
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: u32,
    content_type: Option<String>,
    /// where a redirect points, for the plugin to follow or not
    location: Option<String>,
    etag: Option<String>,
    body: Vec<u8>,
}

fn event(id: u32, r: Result<Answer, String>) -> String {
    match r {
        Ok(a) => serde_json::json!({
            "id": id,
            "status": a.status,
            "type": a.content_type,
            "location": a.location,
            "body": String::from_utf8_lossy(&a.body),
        }),
        Err(e) => serde_json::json!({ "id": id, "error": e }),
    }
    .to_string()
}

/// one plugin's running requests
#[derive(Clone, Default)]
pub(crate) struct Busy(Arc<AtomicUsize>);

struct Slot(Busy);

impl Busy {
    fn take(&self) -> Result<Slot, String> {
        let before = self.0.fetch_add(1, Ordering::SeqCst);
        // gives its place back when dropped
        let slot = Slot(self.clone());
        if before >= MAX_AT_ONCE {
            return Err(format!(
                "a plugin can have up to {MAX_AT_ONCE} requests going at once"
            ));
        }
        Ok(slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0 .0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// on its own thread, `done` gets the event's data
pub(crate) fn send(
    r: Request,
    id: u32,
    busy: &Busy,
    done: impl FnOnce(String) + Send + 'static,
) -> Result<(), String> {
    let slot = busy.take()?;
    std::thread::Builder::new()
        .name("cinder-plugin-web".into())
        .spawn(move || {
            let mut data = event(id, Err("something went wrong in Cinder".into()));
            let _ = crate::breaker::guard("web.request", || data = event(id, run(&r)));
            // the plugin may send the next one from its event
            drop(slot);
            done(data);
        })
        .map(|_| ())
        .map_err(|e| format!("can't start the request: {e}"))
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn failed(what: &str) -> String {
    match unsafe { windows_sys::Win32::Foundation::GetLastError() } {
        12002 => "the site took too long to answer".into(),
        12007 => "the site couldn't be found (no internet?)".into(),
        12029 | 12030 => "couldn't connect to the site".into(),
        12175 | 12045 | 12038 | 12037 | 12044 => {
            "the site's certificate couldn't be checked".into()
        }
        e => format!("{what} failed (error {e})"),
    }
}

fn option(h: &Handle, which: u32, value: u32) -> bool {
    unsafe { WinHttpSetOption(h.0, which, &value as *const u32 as *const c_void, 4) != 0 }
}

fn run(r: &Request) -> Result<Answer, String> {
    let by = Instant::now() + TIME_LIMIT;
    let agent = wide(r.agent);
    unsafe {
        let session = Handle(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(failed("starting winhttp"));
        }
        let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
        // 1.3 isn't there on older windows 10
        if !option(
            &session,
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            tls12 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
        ) && !option(&session, WINHTTP_OPTION_SECURE_PROTOCOLS, tls12)
        {
            return Err(failed("setting up tls"));
        }
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 20_000, 30_000);
        let host = wide(&r.url.host);
        let conn = Handle(WinHttpConnect(session.0, host.as_ptr(), 443, 0));
        if conn.0.is_null() {
            return Err(failed("connecting"));
        }
        let (verb, path) = (wide(&r.method), wide(&r.url.path));
        let req = Handle(WinHttpOpenRequest(
            conn.0,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE,
        ));
        if req.0.is_null() {
            return Err(failed("making the request"));
        }
        let off =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        if !option(&req, WINHTTP_OPTION_DISABLE_FEATURE, off) {
            return Err(failed("making the request"));
        }
        let headers = wide(&r.headers);
        let (hp, hl) = if r.headers.is_empty() {
            (std::ptr::null(), 0)
        } else {
            (headers.as_ptr(), headers.len() as u32 - 1)
        };
        let len = r.body.len() as u32;
        let body = if r.body.is_empty() {
            std::ptr::null()
        } else {
            r.body.as_ptr() as *const c_void
        };
        if WinHttpSendRequest(req.0, hp, hl, body, len, len, 0) == 0 {
            return Err(failed("sending the request"));
        }
        if WinHttpReceiveResponse(req.0, std::ptr::null_mut()) == 0 {
            return Err(failed("reading the answer"));
        }
        let mut status = 0u32;
        let mut size = 4u32;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut size,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(failed("reading the status"));
        }
        let mut body = Vec::new();
        loop {
            let mut n = 0u32;
            if WinHttpQueryDataAvailable(req.0, &mut n) == 0 {
                return Err(failed("downloading"));
            }
            if n == 0 {
                break;
            }
            if body.len() + n as usize > r.max {
                return Err(format!("the answer is bigger than {}", size_text(r.max)));
            }
            if Instant::now() >= by {
                return Err("the site took too long to answer".into());
            }
            let start = body.len();
            body.resize(start + n as usize, 0);
            let mut read = 0u32;
            let to = body[start..].as_mut_ptr() as *mut c_void;
            if WinHttpReadData(req.0, to, n, &mut read) == 0 {
                return Err(failed("downloading"));
            }
            body.truncate(start + read as usize);
        }
        Ok(Answer {
            status,
            content_type: header(&req, WINHTTP_QUERY_CONTENT_TYPE),
            location: header(&req, WINHTTP_QUERY_LOCATION),
            etag: header(&req, WINHTTP_QUERY_ETAG),
            body,
        })
    }
}

fn size_text(n: usize) -> String {
    if n.is_multiple_of(1024 * 1024) {
        format!("{} MiB", n / (1024 * 1024))
    } else {
        format!("{} KiB", n / 1024)
    }
}

/// Fixed first-party endpoint used by the built-in badge feature. It has no
/// plugin permissions, credentials, redirects, or request body.
pub(crate) fn get_badge_manifest() -> Result<Vec<u8>, String> {
    let answer = fetch(
        "https://cinderclient.xyz/api/client/badges",
        &["cinderclient.xyz"],
        None,
        MAX_ANSWER,
    )?;
    if answer.status != 200 {
        return Err(format!("badge manifest returned HTTP {}", answer.status));
    }
    Ok(answer.body)
}

/// `req` has its response already
fn header(req: &Handle, which: u32) -> Option<String> {
    let mut buf = vec![0u16; MAX_URL];
    let mut len = (buf.len() * 2) as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            req.0,
            which,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize / 2]))
}

/// in the browser. the address can carry data, so it needs the same permission
pub(crate) fn open_link(url: &str, may: &dyn Fn(&str) -> bool) -> Result<(), String> {
    let u = parse(url)?;
    allowed(&u, may)?;
    let url = url.to_string();
    std::thread::Builder::new()
        .name("cinder-plugin-link".into())
        .spawn(move || shell_open(&url))
        .map(|_| ())
        .map_err(|e| format!("can't open the link: {e}"))
}

fn shell_open(url: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    // no browser windows from tests
    if cfg!(test) {
        return;
    }
    let (verb, url) = (wide("open"), wide(url));
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            url.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if r as isize <= 32 {
        log::warn!("plugins: a link didn't open (error {})", r as isize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_sites_by_name() {
        for ok in [
            "example.com",
            "api.example.co.uk",
            "discordstatus.com",
            "notdiscord.com",
        ] {
            assert_eq!(check_host(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "localhost",
            "router",
            "127.0.0.1",
            "10.0.0.1",
            "2130706433",
            "0x7f.1",
            "nas.local",
            "x.localhost",
            "printer.lan",
            "discord.com",
            "canary.discord.com",
            "cdn.discordapp.com",
            "discord.gg",
            "Example.com",
            "*.example.com",
            "a..com",
            "example.com.",
            "-a.com",
            "a.com:443",
            "user@a.com",
        ] {
            assert!(check_host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn addresses() {
        let u = parse("https://API.example.com/v1/a?b=c#frag").unwrap();
        assert_eq!(
            (u.host.as_str(), u.path.as_str()),
            ("api.example.com", "/v1/a?b=c")
        );
        assert_eq!(parse("https://a.com").unwrap().path, "/");
        assert_eq!(parse("https://a.com?x=1").unwrap().path, "/?x=1");
        for bad in [
            "http://a.com/",
            "file:///c:/x",
            "https://a.com:8443/",
            "https://a.com@127.0.0.1/",
            "https://127.0.0.1/",
            "https://a.com/a b",
            "https://a.com\\@evil.com/",
            "https://a.com/\r\nx",
            "https://discord.com/api/v9/users/@me",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    fn may(p: &str) -> bool {
        p == "web:a.com"
    }

    /// why it's refused, none = it's fine
    fn refused(method: &str, url: &str, h: &[(&str, &str)], body: Option<&str>) -> Option<String> {
        let h: Vec<(String, String)> = h
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        request(method, url, &h, body.map(Into::into), &may).err()
    }

    #[test]
    fn requests_are_checked_before_they_go_out() {
        let a = "https://a.com/";
        assert_eq!(refused("get", a, &[("X-Key", "abc")], None), None);
        assert_eq!(refused("POST", a, &[], Some("{}")), None);
        let e = refused("GET", "https://www.a.com/", &[], None).unwrap();
        assert!(e.contains("\"web:www.a.com\""), "each site on its own: {e}");
        assert!(refused("CONNECT", a, &[], None).is_some());
        assert!(refused("GET", a, &[], Some("x")).is_some());
        for h in [
            ("Host", "b.com"),
            ("cookie", "a"),
            ("Proxy-X", "a"),
            ("X", "a\r\nHost: b"),
            ("a b", "c"),
            ("", ""),
        ] {
            assert!(refused("GET", a, &[h], None).is_some(), "{h:?}");
        }
        let big = "x".repeat(MAX_SENT + 1);
        assert!(refused("POST", a, &[], Some(&big)).is_some());
        assert!(open_link("https://a.com/x", &may).is_ok());
        assert!(open_link("https://b.com/x", &may).is_err());
    }

    #[test]
    fn four_at_once() {
        let b = Busy::default();
        let mut held: Vec<Slot> = (0..4).map(|_| b.take().ok().unwrap()).collect();
        assert!(b.take().is_err());
        held.pop();
        assert!(b.take().is_ok());
    }

    #[test]
    fn answers_as_events() {
        let a = Answer {
            status: 200,
            content_type: Some("text/plain".into()),
            location: None,
            etag: None,
            body: b"a\"b".to_vec(),
        };
        let v: serde_json::Value = serde_json::from_str(&event(7, Ok(a))).unwrap();
        assert_eq!(
            (v["id"].as_u64(), v["status"].as_u64()),
            (Some(7), Some(200))
        );
        assert_eq!(v["body"], "a\"b");
        assert!(v["location"].is_null() && v.get("error").is_none());
        let v: serde_json::Value = serde_json::from_str(&event(7, Err("no".into()))).unwrap();
        assert_eq!(v["error"], "no");
    }

    fn live(url: &str) -> Result<Answer, String> {
        run(&request("GET", url, &[], None, &|_| true)?)
    }

    /// real sites
    #[test]
    #[ignore = "uses the internet"]
    fn live_web_requests() {
        let a = live("https://discordstatus.com/api/v2/status.json").unwrap();
        assert_eq!(a.status, 200);
        assert!(serde_json::from_slice::<serde_json::Value>(&a.body).is_ok());
        assert!(a.content_type.unwrap().contains("json"));
        // redirects come back as they are
        let a = live("https://www.github.com/").unwrap();
        assert_eq!(a.status, 301);
        assert!(a.location.unwrap().starts_with("https://github.com"));
        // a certificate for another name
        let e = live("https://wrong.host.badssl.com/").unwrap_err();
        assert!(e.contains("certificate"), "{e}");
    }
}
