//! plain https GETs through winhttp (windows' own tls, system proxy settings)

use std::ffi::c_void;
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
    WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_CUSTOM, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    /// path + query, starts with /
    pub path: String,
}

impl Url {
    /// https only, plain http just for a server on this pc (testing)
    pub fn parse(s: &str) -> Result<Url, String> {
        let (secure, rest) = if let Some(r) = s.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = s.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(format!("not an http(s) address: {s}"));
        };
        let (hostport, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().map_err(|_| format!("bad port in {s}"))?),
            None => (hostport, if secure { 443 } else { 80 }),
        };
        let host_ok = !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
        if !host_ok {
            return Err(format!("bad host in {s}"));
        }
        if !secure && host != "localhost" && host != "127.0.0.1" {
            return Err(format!("refusing a non-https address: {s}"));
        }
        Ok(Url {
            secure,
            host: host.to_ascii_lowercase(),
            port,
            path: path.to_string(),
        })
    }

    /// scheme://host[:port], for joining the api's download paths
    pub fn origin(&self) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        let default = if self.secure { 443 } else { 80 };
        if self.port == default {
            format!("{scheme}://{}", self.host)
        } else {
            format!("{scheme}://{}:{}", self.host, self.port)
        }
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: u32,
    pub body: Vec<u8>,
    /// X-Cinder-Version
    pub version: Option<String>,
    /// X-Content-SHA256
    pub sha256: Option<String>,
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

fn last_error() -> u32 {
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

fn failed(what: &str) -> String {
    match last_error() {
        12002 => "the server took too long to answer".into(),
        12007 => "the server's address couldn't be found (no internet?)".into(),
        12029 | 12030 => "couldn't connect to the server".into(),
        12175 | 12045 | 12038 | 12037 | 12044 => {
            "the server's certificate couldn't be checked".into()
        }
        e => format!("{what} failed (error {e})"),
    }
}

/// GET with a size cap. redirects get followed, never from https down to http
pub fn get(url: &str, max: usize) -> Result<Response, String> {
    get_with(url, max, &mut |_| {})
}

/// same, telling `progress` how many bytes are in so far
pub fn get_with(
    url: &str,
    max: usize,
    progress: &mut dyn FnMut(usize),
) -> Result<Response, String> {
    let u = Url::parse(url)?;
    let agent = wide(concat!("Cinder-Injector/", env!("CARGO_PKG_VERSION")));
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
        let tls = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        // tls 1.3 isn't there on older windows 10, 1.2 alone then
        if WinHttpSetOption(
            session.0,
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            &tls as *const u32 as *const c_void,
            4,
        ) == 0
        {
            let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
            WinHttpSetOption(
                session.0,
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                &tls12 as *const u32 as *const c_void,
                4,
            );
        }
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 30_000, 60_000);
        let host = wide(&u.host);
        let conn = Handle(WinHttpConnect(session.0, host.as_ptr(), u.port, 0));
        if conn.0.is_null() {
            return Err(failed("connecting"));
        }
        let verb = wide("GET");
        let path = wide(&u.path);
        let req = Handle(WinHttpOpenRequest(
            conn.0,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            if u.secure { WINHTTP_FLAG_SECURE } else { 0 },
        ));
        if req.0.is_null() {
            return Err(failed("making the request"));
        }
        if WinHttpSendRequest(req.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) == 0 {
            return Err(failed("sending the request"));
        }
        if WinHttpReceiveResponse(req.0, std::ptr::null_mut()) == 0 {
            return Err(failed("reading the answer"));
        }
        let mut status = 0u32;
        let mut len = 4u32;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(failed("reading the status"));
        }
        let version = header(req.0, "X-Cinder-Version");
        let sha256 = header(req.0, "X-Content-SHA256");
        let mut body = Vec::new();
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(req.0, &mut avail) == 0 {
                return Err(failed("downloading"));
            }
            if avail == 0 {
                break;
            }
            if body.len() + avail as usize > max {
                return Err(format!("the answer is bigger than {} MB", max >> 20));
            }
            let start = body.len();
            body.resize(start + avail as usize, 0);
            let mut read = 0u32;
            if WinHttpReadData(
                req.0,
                body[start..].as_mut_ptr() as *mut c_void,
                avail,
                &mut read,
            ) == 0
            {
                return Err(failed("downloading"));
            }
            body.truncate(start + read as usize);
            progress(body.len());
        }
        Ok(Response {
            status,
            body,
            version,
            sha256,
        })
    }
}

/// # Safety
/// `req` is an open request with its response received
unsafe fn header(req: *mut c_void, name: &str) -> Option<String> {
    let name = wide(name);
    let mut buf = vec![0u16; 256];
    let mut len = (buf.len() * 2) as u32;
    let ok = WinHttpQueryHeaders(
        req,
        WINHTTP_QUERY_CUSTOM,
        name.as_ptr(),
        buf.as_mut_ptr() as *mut c_void,
        &mut len,
        std::ptr::null_mut(),
    );
    (ok != 0).then(|| {
        String::from_utf16_lossy(&buf[..len as usize / 2])
            .trim()
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let u = Url::parse("https://cinderclient.xyz/api/installer/updates?dll=1.0.0").unwrap();
        assert!(u.secure);
        assert_eq!(u.host, "cinderclient.xyz");
        assert_eq!(u.port, 443);
        assert_eq!(u.path, "/api/installer/updates?dll=1.0.0");
        assert_eq!(u.origin(), "https://cinderclient.xyz");
        let local = Url::parse("http://localhost:8080").unwrap();
        assert_eq!((local.port, local.path.as_str()), (8080, "/"));
        assert_eq!(local.origin(), "http://localhost:8080");
        assert!(
            Url::parse("http://cinderclient.xyz/").is_err(),
            "no plain http"
        );
        assert!(Url::parse("ftp://x/").is_err());
        assert!(Url::parse("https://evil.com@x/").is_err());
        assert!(Url::parse("https:///x").is_err());
    }
}
