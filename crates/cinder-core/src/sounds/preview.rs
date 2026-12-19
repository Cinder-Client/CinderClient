//! plays a sound in the settings page. wav from memory with PlaySound, mp3 through mci
//! from a temp file, all on one thread so mci's alias stays with the thread that made it

use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

pub(crate) enum Clip {
    Wav(Vec<u8>),
    Mp3(Vec<u8>),
}

static TX: OnceLock<Mutex<Sender<Clip>>> = OnceLock::new();

pub(crate) fn play(c: Clip) {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<Clip>();
        let _ = std::thread::Builder::new()
            .name("cinder-sound-preview".into())
            .spawn(move || {
                // PlaySound reads this buffer while it plays
                let mut playing: Vec<u8> = Vec::new();
                for c in rx {
                    stop_all();
                    match c {
                        Clip::Wav(b) => {
                            playing = b;
                            unsafe { play_wav(&playing) };
                        }
                        Clip::Mp3(b) => {
                            if let Err(e) = play_mp3(&b) {
                                log::warn!("sounds: preview failed: {e}");
                            }
                        }
                    }
                }
                drop(playing);
            });
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(c);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn mci(cmd: &str) -> u32 {
    use windows_sys::Win32::Media::Multimedia::mciSendStringW;
    let w = wide(cmd);
    unsafe { mciSendStringW(w.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut()) }
}

fn stop_all() {
    use windows_sys::Win32::Media::Audio::PlaySoundW;
    unsafe { PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0) };
    mci("close cinderpreview");
}

/// # Safety
/// `b` stays alive and unchanged until the next stop_all
unsafe fn play_wav(b: &[u8]) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    PlaySoundW(
        b.as_ptr() as *const u16,
        std::ptr::null_mut(),
        SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
    );
}

fn play_mp3(b: &[u8]) -> Result<(), String> {
    let dir = crate::paths::root()
        .ok_or("LOCALAPPDATA isn't set")?
        .join("cache");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join("sound-preview.mp3");
    std::fs::write(&file, b).map_err(|e| e.to_string())?;
    let open = format!(
        "open \"{}\" type mpegvideo alias cinderpreview",
        file.display()
    );
    match mci(&open) {
        0 => {}
        e => return Err(format!("mci open error {e}")),
    }
    match mci("play cinderpreview") {
        0 => Ok(()),
        e => Err(format!("mci play error {e}")),
    }
}
