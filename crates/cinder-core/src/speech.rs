//! saying things out loud with windows' own voice (sapi's SpVoice), on a thread of its own
//!
//! what gets said never goes into the log

use crate::com::{self, Com, Obj};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
#[cfg(not(test))]
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
#[cfg(not(test))]
use std::sync::OnceLock;
use windows_sys::core::GUID;

pub(crate) const MAX_TEXT: usize = 200;
/// waiting to be said, past this it's refused
#[cfg(not(test))]
const QUEUE: usize = 16;

const CLSID_SP_VOICE: GUID = GUID::from_u128(0x96749377_3391_11d2_9ee3_00c04f797396);
const IID_ISP_VOICE: GUID = GUID::from_u128(0x6c44df74_72b9_4992_a1ec_ef996e0422d4);
// ISpVoice slots, from sapi.h (IUnknown 3, ISpNotifySource 7, ISpEventSource 3, then its own)
const SPEAK: usize = 20;
const SET_RATE: usize = 28;
const SET_VOLUME: usize = 30;
#[cfg(test)]
const WAIT_UNTIL_DONE: usize = 32;
const SPF_ASYNC: u32 = 1;
/// names with < in them aren't read as sapi's markup
const SPF_IS_NOT_XML: u32 = 0x10;

struct Say {
    text: String,
    rate: i32,
    volume: u16,
}

#[cfg(not(test))]
static TX: OnceLock<SyncSender<Say>> = OnceLock::new();
static BROKEN: AtomicBool = AtomicBool::new(false);

/// queues `text`, said after anything before it. `rate` -10..=10, `volume` 0..=100
pub(crate) fn say(text: &str, rate: i32, volume: u32) -> Result<(), String> {
    let text = crate::notify::tidy(text, MAX_TEXT);
    if text.is_empty() {
        return Err("there's nothing to say".into());
    }
    let s = Say {
        text,
        rate: rate.clamp(-10, 10),
        volume: volume.min(100) as u16,
    };
    #[cfg(test)]
    {
        tests::SAID.with(|k| k.borrow_mut().push((s.text, s.rate, s.volume)));
        Ok(())
    }
    #[cfg(not(test))]
    {
        if BROKEN.load(Ordering::SeqCst) {
            return Err("Windows' voice isn't working on this PC".into());
        }
        let tx = TX.get_or_init(|| {
            let (tx, rx) = sync_channel(QUEUE);
            let spawned = std::thread::Builder::new()
                .name("cinder-speech".into())
                .spawn(move || {
                    if crate::breaker::guard("speech.thread", || run(rx)).is_err() {
                        BROKEN.store(true, Ordering::SeqCst);
                    }
                });
            if spawned.is_err() {
                BROKEN.store(true, Ordering::SeqCst);
            }
            tx
        });
        match tx.try_send(s) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                Err("too much to say at once, try again in a moment".into())
            }
            Err(TrySendError::Disconnected(_)) => {
                Err("Windows' voice isn't working on this PC".into())
            }
        }
    }
}

/// a voice of my own, released on drop
struct Voice(Com);

impl Voice {
    fn new() -> Result<Voice, String> {
        use windows_sys::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
        let mut out: Obj = std::ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_SP_VOICE,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_ISP_VOICE,
                &mut out,
            )
        };
        if hr < 0 || out.is_null() {
            return Err(format!("no Windows voice (0x{:08x})", hr as u32));
        }
        Ok(Voice(Com(out)))
    }

    fn speak(&self, s: &Say) -> Result<(), String> {
        let v = self.0 .0;
        let wide: Vec<u16> = s.text.encode_utf16().chain(Some(0)).collect();
        // Safety: v is a live ISpVoice, the slots are sapi.h's
        let hr = unsafe {
            com::method::<unsafe extern "system" fn(Obj, i32) -> i32>(v, SET_RATE)(v, s.rate);
            com::method::<unsafe extern "system" fn(Obj, u16) -> i32>(v, SET_VOLUME)(v, s.volume);
            com::method::<unsafe extern "system" fn(Obj, *const u16, u32, *mut u32) -> i32>(
                v, SPEAK,
            )(
                v,
                wide.as_ptr(),
                SPF_ASYNC | SPF_IS_NOT_XML,
                std::ptr::null_mut(),
            )
        };
        if hr < 0 {
            return Err(format!("the voice failed (0x{:08x})", hr as u32));
        }
        Ok(())
    }

    #[cfg(test)]
    fn wait(&self, ms: u32) -> bool {
        let v = self.0 .0;
        // Safety: as in speak
        unsafe {
            com::method::<unsafe extern "system" fn(Obj, u32) -> i32>(v, WAIT_UNTIL_DONE)(v, ms)
                == 0
        }
    }
}

fn com_init() {
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
}

#[cfg_attr(test, allow(dead_code))]
fn run(rx: Receiver<Say>) {
    com_init();
    let voice = match Voice::new() {
        Ok(v) => v,
        Err(e) => {
            log::warn!("speech: {e}");
            BROKEN.store(true, Ordering::SeqCst);
            return;
        }
    };
    log::info!("speech: on");
    for s in rx {
        if let Err(e) = voice.speak(&s) {
            log::warn!("speech: {e}");
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local!(pub(crate) static SAID: RefCell<Vec<(String, i32, u16)>> = const { RefCell::new(Vec::new()) });

    pub(crate) fn said() -> Vec<(String, i32, u16)> {
        SAID.with(|k| k.borrow().clone())
    }

    #[test]
    fn says_tidy_text_within_limits() {
        say("  Ann\njoined ", 40, 500).unwrap();
        assert_eq!(said().last().unwrap(), &("Ann joined".to_string(), 10, 100));
        assert!(say("   ", 0, 50).is_err());
        say(&"a".repeat(500), -40, 0).unwrap();
        let (t, r, _) = said().last().unwrap().clone();
        assert!(t.chars().count() <= MAX_TEXT);
        assert_eq!(r, -10);
    }

    /// the real voice at volume 0, so nothing's heard
    #[test]
    #[ignore = "uses Windows' speech engine"]
    fn the_windows_voice_speaks() {
        com_init();
        let v = Voice::new().unwrap();
        v.speak(&Say {
            text: "Cinder <b>test</b>".into(),
            rate: 4,
            volume: 0,
        })
        .unwrap();
        assert!(v.wait(10_000), "done in time");
    }
}
