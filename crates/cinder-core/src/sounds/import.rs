//! imported mp3/wav files in %LocalAppData%\Cinder\sounds. checked before they go in
//! so discord never gets handed something its decoder chokes on

use std::path::{Path, PathBuf};

pub(crate) const MAX_FILE: usize = 15 << 20;

pub(crate) fn dir() -> Option<PathBuf> {
    crate::paths::root().map(|r| r.join("sounds"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Imported {
    /// file name, also the id in settings ("file:<name>")
    pub name: String,
    pub bytes: u64,
}

pub(crate) fn list() -> Vec<Imported> {
    let Some(d) = dir() else { return Vec::new() };
    list_in(&d)
}

pub(crate) fn list_in(d: &Path) -> Vec<Imported> {
    let mut v: Vec<Imported> = std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let ext = Path::new(&name).extension()?.to_str()?.to_ascii_lowercase();
            if ext != "mp3" && ext != "wav" {
                return None;
            }
            let bytes = e.metadata().ok()?.len();
            Some(Imported { name, bytes })
        })
        .collect();
    v.sort_by_key(|i| i.name.to_lowercase());
    v
}

/// the stored file, only plain names inside the folder
pub(crate) fn path_of(d: &Path, name: &str) -> Option<PathBuf> {
    let ok = !name.is_empty()
        && !name.contains(['/', '\\', ':'])
        && !name.starts_with('.')
        && Path::new(name).file_name().is_some_and(|f| f == name);
    ok.then(|| d.join(name))
}

/// mp3 by its first frame header (after an id3 tag if there is one)
pub(crate) fn check_mp3(b: &[u8]) -> Result<(), String> {
    let mut at = 0;
    if b.starts_with(b"ID3") && b.len() >= 10 {
        let size = b[6..10]
            .iter()
            .fold(0usize, |s, &x| (s << 7) | (x & 0x7f) as usize);
        at = 10 + size + if b[5] & 0x10 != 0 { 10 } else { 0 };
    }
    // some encoders leave a little padding before the first frame
    let end = (at + 4096).min(b.len().saturating_sub(4));
    for i in at..end {
        if b[i] == 0xff && frame_header(&b[i..i + 4]) {
            return Ok(());
        }
    }
    Err("that doesn't look like an mp3 file".into())
}

fn frame_header(h: &[u8]) -> bool {
    let version = (h[1] >> 3) & 3;
    let layer = (h[1] >> 1) & 3;
    let bitrate = h[2] >> 4;
    let rate = (h[2] >> 2) & 3;
    h[1] & 0xe0 == 0xe0 && version != 1 && layer != 0 && bitrate != 0 && bitrate != 15 && rate != 3
}

/// any pcm/float wav, rewritten as plain 16 bit pcm
pub(crate) fn normalise_wav(b: &[u8]) -> Result<Vec<u8>, String> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("that doesn't look like a wav file".into());
    }
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut data: Option<&[u8]> = None;
    let mut at = 12;
    while at + 8 <= b.len() {
        let id = &b[at..at + 4];
        let len = u32::from_le_bytes(b[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &b[at + 8..(at + 8).saturating_add(len).min(b.len())];
        match id {
            b"fmt " if body.len() >= 16 => {
                let u16_at = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
                let mut tag = u16_at(0);
                // extensible: real format is the first two bytes of the sub format guid
                if tag == 0xfffe && body.len() >= 26 {
                    tag = u16_at(24);
                }
                fmt = Some((
                    tag,
                    u16_at(2),
                    u32::from_le_bytes(body[4..8].try_into().unwrap()),
                    u16_at(14),
                ));
            }
            b"data" => data = Some(body),
            _ => {}
        }
        at += 8 + len + (len & 1);
    }
    let (tag, channels, rate, bits) = fmt.ok_or("the wav file has no format block")?;
    let data = data.ok_or("the wav file has no sound data")?;
    if !(1..=2).contains(&channels) {
        return Err(format!(
            "{channels} channel wav files aren't supported, only mono or stereo"
        ));
    }
    if !(8000..=192_000).contains(&rate) {
        return Err(format!("{rate} Hz wav files aren't supported"));
    }
    let sample: fn(&[u8]) -> i16 = match (tag, bits) {
        (1, 8) => |s| ((s[0] as i16) - 128) << 8,
        (1, 16) => |s| i16::from_le_bytes([s[0], s[1]]),
        (1, 24) => |s| i16::from_le_bytes([s[1], s[2]]),
        (1, 32) => |s| i16::from_le_bytes([s[2], s[3]]),
        (3, 32) => |s| {
            let f = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            (f.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
        },
        (3, 64) => |s| {
            let f = f64::from_le_bytes(s[..8].try_into().unwrap());
            (f.clamp(-1.0, 1.0) * i16::MAX as f64) as i16
        },
        _ => {
            return Err(format!(
                "this wav encoding isn't supported (format {tag}, {bits} bit)"
            ))
        }
    };
    let step = bits as usize / 8;
    let samples: Vec<i16> = data.chunks_exact(step).map(sample).collect();
    let frames = samples.len() / channels as usize;
    if frames < (rate / 50) as usize {
        return Err("the wav file is too short".into());
    }
    if frames > rate as usize * 60 {
        return Err("the wav file is longer than a minute".into());
    }
    Ok(super::synth::wav(
        &samples[..frames * channels as usize],
        channels,
        rate,
    ))
}

/// checks and stores a file, returns the stored name
pub(crate) fn import(src: &Path) -> Result<String, String> {
    let d = dir().ok_or("LOCALAPPDATA isn't set")?;
    import_into(&d, src)
}

pub(crate) fn import_into(d: &Path, src: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(src).map_err(|e| format!("can't read the file: {e}"))?;
    if meta.len() as usize > MAX_FILE {
        return Err(format!(
            "that file is too big, the limit is {} MB",
            MAX_FILE >> 20
        ));
    }
    let bytes = std::fs::read(src).map_err(|e| format!("can't read the file: {e}"))?;
    let (body, ext) = if bytes.starts_with(b"RIFF") {
        (normalise_wav(&bytes)?, "wav")
    } else {
        check_mp3(&bytes)?;
        (bytes, "mp3")
    };
    let stem = slug(&src.file_stem().unwrap_or_default().to_string_lossy());
    std::fs::create_dir_all(d).map_err(|e| format!("can't make the sounds folder: {e}"))?;
    let name = (1..1000)
        .map(|n| match n {
            1 => format!("{stem}.{ext}"),
            n => format!("{stem}-{n}.{ext}"),
        })
        .find(|n| !d.join(n).exists())
        .ok_or("too many files with that name")?;
    std::fs::write(d.join(&name), body).map_err(|e| format!("can't save the file: {e}"))?;
    Ok(name)
}

/// file safe stem, "sound" if nothing usable is left
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "sound".into()
    } else {
        out.to_string()
    }
}

pub(crate) fn delete(name: &str) -> Result<(), String> {
    let d = dir().ok_or("LOCALAPPDATA isn't set")?;
    let p = path_of(&d, name).ok_or("bad file name")?;
    std::fs::remove_file(p).map_err(|e| format!("can't delete it: {e}"))
}

/// windows open dialog for mp3/wav, blocks, so it runs on its own thread
pub(crate) fn pick_file() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };
    let filter: Vec<u16> = "Sounds (*.mp3, *.wav)\0*.mp3;*.wav\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Import a sound\0".encode_utf16().collect();
    let mut file = vec![0u16; 1024];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let n = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(PathBuf::from(std::ffi::OsString::from_wide(&file[..n])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn wav_with(tag: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut v = b"RIFF\0\0\0\0WAVE".to_vec();
        v.extend_from_slice(b"LIST\x04\0\0\0abcd");
        v.extend_from_slice(b"fmt \x10\0\0\0");
        v.extend_from_slice(&tag.to_le_bytes());
        v.extend_from_slice(&channels.to_le_bytes());
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * channels as u32 * bits as u32 / 8).to_le_bytes());
        v.extend_from_slice(&(channels * bits / 8).to_le_bytes());
        v.extend_from_slice(&bits.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(data.len() as u32).to_le_bytes());
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn wavs_get_normalised() {
        let float: Vec<u8> = (0..8000)
            .flat_map(|i| ((i as f32 / 8000.0) - 0.5).to_le_bytes())
            .collect();
        let out = normalise_wav(&wav_with(3, 1, 8000, 32, &float)).unwrap();
        assert_eq!(&out[20..22], &1u16.to_le_bytes(), "pcm");
        assert_eq!(&out[34..36], &16u16.to_le_bytes(), "16 bit");
        assert_eq!(out.len(), 44 + 8000 * 2);

        let pcm8 = vec![128u8; 4000];
        let out = normalise_wav(&wav_with(1, 2, 8000, 8, &pcm8)).unwrap();
        assert!(out[44..].iter().all(|&b| b == 0), "128 is silence");

        assert!(
            normalise_wav(&wav_with(1, 6, 8000, 16, &[0; 960])).is_err(),
            "6 channels"
        );
        assert!(
            normalise_wav(&wav_with(2, 1, 8000, 4, &[0; 4000])).is_err(),
            "adpcm"
        );
        assert!(
            normalise_wav(&wav_with(1, 1, 8000, 16, &[0; 10])).is_err(),
            "too short"
        );
        assert!(normalise_wav(b"RIFF\0\0\0\0WAVE").is_err());
    }

    #[test]
    fn mp3_headers() {
        let frame = [0xff, 0xfb, 0x90, 0x64, 0, 0, 0, 0];
        assert!(check_mp3(&frame).is_ok());
        let mut tagged = b"ID3\x04\0\0\0\0\0\x05".to_vec();
        tagged.extend_from_slice(&[0; 5]);
        tagged.extend_from_slice(&frame);
        assert!(check_mp3(&tagged).is_ok());
        assert!(
            check_mp3(&[0xff, 0xfb, 0xf0, 0x64, 0, 0]).is_err(),
            "bad bitrate"
        );
        assert!(check_mp3(b"hello there, not audio").is_err());
    }

    #[test]
    fn imports_get_free_names_and_stay_in_the_folder() {
        let t = TempDir::new("sounds");
        let src = t.path().join("My Ring!.wav");
        std::fs::write(&src, wav_with(1, 1, 8000, 16, &[0; 4000])).unwrap();
        let d = t.path().join("sounds");
        let a = import_into(&d, &src).unwrap();
        let b = import_into(&d, &src).unwrap();
        assert_ne!(a, b);
        assert!(a.ends_with(".wav") && b.ends_with("-2.wav"), "{a} {b}");
        assert_eq!(list_in(&d).len(), 2);
        std::fs::write(t.path().join("junk.txt"), b"x").unwrap();
        assert!(import_into(&d, &t.path().join("junk.txt")).is_err());
        assert!(path_of(&d, "..\\x.mp3").is_none());
        assert!(path_of(&d, "a/b.mp3").is_none());
        assert!(path_of(&d, "ok.mp3").is_some());
        assert_eq!(slug("My Ring!"), "my-ring");
        assert_eq!(slug("☕"), "sound");
    }
}
