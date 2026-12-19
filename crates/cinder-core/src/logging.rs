//! file logging to %LocalAppData%\Cinder\logs
//! tokens, message text and auth headers never go in here. `redact` is the chokepoint

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

struct FileLogger {
    file: Mutex<Option<File>>,
}

static LOGGER: FileLogger = FileLogger {
    file: Mutex::new(None),
};

/// fine to call twice, only the first one does anything
pub fn init() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(init_once);
}

fn init_once() {
    let Some(dir) = log_dir() else {
        return;
    };
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("cinder-core.log");
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        if let Ok(mut slot) = LOGGER.file.lock() {
            *slot = Some(f);
        }
    }
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(LevelFilter::Debug);
}

pub fn log_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("Cinder").join("logs"))
}

impl Log for FileLogger {
    /// my crates log at debug, everything else (egui, winit...) only at warn
    fn enabled(&self, md: &Metadata) -> bool {
        let ours = md.target().starts_with("cinder");
        md.level() <= if ours { Level::Debug } else { Level::Warn }
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!(
            "{} [{:5}] {}: {}\r\n",
            now(),
            record.level(),
            record.target(),
            record.args()
        );
        if let Ok(mut slot) = self.file.lock() {
            if let Some(f) = slot.as_mut() {
                let _ = f.write_all(line.as_bytes());
                let _ = f.flush();
            }
        }
    }

    fn flush(&self) {
        if let Ok(mut slot) = self.file.lock() {
            if let Some(f) = slot.as_mut() {
                let _ = f.flush();
            }
        }
    }
}

fn now() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

#[allow(dead_code)] // used as we add network-derived logging (proxy/plugins)
/// blanks out anything that looks like a token or secret before logging
pub fn redact(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for token in input.split_inclusive([' ', '"', '\'', '=', ':', ',']) {
        let (word, sep) = split_trailing_sep(token);
        if looks_secret(word) {
            out.push_str("<redacted>");
        } else {
            out.push_str(word);
        }
        out.push_str(sep);
    }
    out
}

fn split_trailing_sep(tok: &str) -> (&str, &str) {
    match tok.char_indices().next_back() {
        Some((i, ' ' | '"' | '\'' | '=' | ':' | ',')) => tok.split_at(i),
        _ => (tok, ""),
    }
}

fn looks_secret(w: &str) -> bool {
    // discord token shape: three base64url parts, two dots
    let dotted = w.matches('.').count() == 2 && w.len() >= 32 && w.bytes().all(is_tokenish);
    let blob = w.len() >= 40 && w.bytes().all(is_tokenish) && w.bytes().any(|b| b.is_ascii_digit());
    let bearer = {
        let l = w.to_ascii_lowercase();
        l.starts_with("bearer") || l.starts_with("mfa.")
    };
    dotted || blob || bearer
}

#[allow(dead_code)]
fn is_tokenish(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.'
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn redacts_discord_token_shape() {
        let token = "MTk4NjIyNDgzNDcxOTI1MjQ4.Cq4k6g.Xp3n_fakefakefakefakefakefake1";
        let line = format!("authorization: {token}");
        let out = redact(&line);
        assert!(!out.contains(token), "token leaked: {out}");
        assert!(out.contains("<redacted>"));
    }

    #[test]
    fn keeps_ordinary_words() {
        let line = "gateway: connection opcode=10 heartbeat_interval=41250";
        assert_eq!(redact(line), line);
    }

    #[test]
    fn redacts_long_opaque_blob() {
        let secret = "abcdef0123456789abcdef0123456789abcdef0123456789";
        let out = redact(&format!("session={secret}"));
        assert!(!out.contains(secret));
    }
}
