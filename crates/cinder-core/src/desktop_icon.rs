//! cinder's desktop icon: the installer's shortcuts (desktop, start menu) point at
//! %LocalAppData%\Cinder\cinder.ico, so picking one rewrites that file and tells
//! explorer. the installer's own copy is kept in icons\installed.ico for "original"

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::{imageops, DynamicImage, ExtendedColorType, ImageReader, RgbaImage};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) struct Choice {
    pub id: &'static str,
    pub name: &'static str,
    ico: &'static [u8],
}

pub(crate) const ORIGINAL: &str = "original";
pub(crate) const CUSTOM: &str = "custom";

pub(crate) const CHOICES: [Choice; 7] = [
    Choice {
        id: ORIGINAL,
        name: "Cinder",
        ico: include_bytes!("../../cinder-launcher/assets/cinder.ico"),
    },
    Choice {
        id: "ember",
        name: "Ember",
        ico: include_bytes!("../assets/icons/ember.ico"),
    },
    Choice {
        id: "autumn",
        name: "Autumn",
        ico: include_bytes!("../assets/icons/autumn.ico"),
    },
    Choice {
        id: "frost",
        name: "Frost",
        ico: include_bytes!("../assets/icons/frost.ico"),
    },
    Choice {
        id: "forest",
        name: "Forest",
        ico: include_bytes!("../assets/icons/forest.ico"),
    },
    Choice {
        id: "blood-moon",
        name: "Blood Moon",
        ico: include_bytes!("../assets/icons/blood-moon.ico"),
    },
    Choice {
        id: "festive",
        name: "Festive",
        ico: include_bytes!("../assets/icons/festive.ico"),
    },
];

/// an upload bigger than this isn't a picture anyone needs for an icon
const MAX_UPLOAD: u64 = 25 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const SIZES: [u32; 7] = [256, 128, 64, 48, 32, 24, 16];

fn target(root: &Path) -> PathBuf {
    root.join("cinder.ico")
}

fn icons(root: &Path) -> PathBuf {
    root.join("icons")
}

fn custom_file(root: &Path) -> PathBuf {
    icons(root).join("custom.ico")
}

/// the bytes for a choice: the installer's own for "original" if it was kept
fn bytes_for(root: &Path, id: &str) -> Result<Vec<u8>, String> {
    match id {
        CUSTOM => {
            std::fs::read(custom_file(root)).map_err(|_| "there's no uploaded icon yet".to_string())
        }
        ORIGINAL => Ok(std::fs::read(icons(root).join("installed.ico"))
            .unwrap_or_else(|_| CHOICES[0].ico.to_vec())),
        _ => CHOICES
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.ico.to_vec())
            .ok_or_else(|| format!("there's no icon called {id}")),
    }
}

/// a choice's picture, for the picker (the uploaded one comes from disk)
pub(crate) fn preview(id: &str) -> Option<RgbaImage> {
    let bytes = match id {
        CUSTOM => std::fs::read(custom_file(&crate::paths::root()?)).ok()?,
        _ => CHOICES.iter().find(|c| c.id == id)?.ico.to_vec(),
    };
    let img = image::load_from_memory(&bytes).ok()?;
    Some(
        img.resize(96, 96, imageops::FilterType::Triangle)
            .to_rgba8(),
    )
}

/// puts `id` in place and tells explorer
pub(crate) fn apply(id: &str) -> Result<(), String> {
    let root = crate::paths::root().ok_or("LOCALAPPDATA isn't set")?;
    apply_in(&root, id)?;
    refresh_shell();
    log::info!("desktop icon: now {id}");
    Ok(())
}

fn apply_in(root: &Path, id: &str) -> Result<(), String> {
    let bytes = bytes_for(root, id)?;
    let to = target(root);
    // the installer's copy, once, before it's replaced
    let kept = icons(root).join("installed.ico");
    std::fs::create_dir_all(icons(root))
        .map_err(|e| format!("can't make the icons folder: {e}"))?;
    if to.is_file() && !kept.exists() {
        std::fs::copy(&to, &kept).map_err(|e| format!("can't keep the old icon: {e}"))?;
    }
    write_replacing(&to, &bytes)
}

fn write_replacing(to: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = to.with_extension("ico.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("can't write the icon: {e}"))?;
    // explorer can have it open for a moment
    let mut last = None;
    for _ in 0..10 {
        match std::fs::rename(&tmp, to) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(&tmp);
    Err(format!(
        "can't replace the icon: {}",
        last.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// explorer keeps icons cached, this makes it look again
fn refresh_shell() {
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
}

/// at start: an installer update can put its own icon back, so put the picked one back
pub(crate) fn keep(settings: &crate::settings::Settings) {
    let Some(id) = settings.desktop_icon.as_deref() else {
        return;
    };
    let Some(root) = crate::paths::root() else {
        return;
    };
    let Ok(want) = bytes_for(&root, id) else {
        return;
    };
    if std::fs::read(target(&root)).is_ok_and(|have| have == want) {
        return;
    }
    match apply_in(&root, id) {
        Ok(()) => {
            refresh_shell();
            log::info!("desktop icon: put {id} back");
        }
        Err(e) => log::warn!("desktop icon: couldn't put {id} back: {e}"),
    }
}

/// any picture -> a .ico with the usual sizes. see-through ones are trimmed and padded
/// to a square, others are cut to their middle square
pub(crate) fn make_ico(path: &Path) -> Result<Vec<u8>, String> {
    let len = std::fs::metadata(path)
        .map_err(|e| format!("can't open it: {e}"))?
        .len();
    if len > MAX_UPLOAD {
        return Err("the picture can be up to 25 MB".into());
    }
    let mut reader = ImageReader::open(path)
        .map_err(|e| format!("can't open it: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("can't read it: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|_| "that isn't a PNG, JPEG, BMP or ICO picture Cinder can read".to_string())?;
    encode(&square(img))
}

fn square(img: DynamicImage) -> RgbaImage {
    let img = img.to_rgba8();
    let (w, h) = img.dimensions();
    let see_through = img.pixels().any(|p| p[3] < 250);
    if !see_through {
        let side = w.min(h);
        return imageops::crop_imm(&img, (w - side) / 2, (h - side) / 2, side, side).to_image();
    }
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p[3] > 24 {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    if x1 < x0 {
        // all see-through
        return RgbaImage::new(SIZES[0], SIZES[0]);
    }
    let (cw, ch) = (x1 - x0 + 1, y1 - y0 + 1);
    let side = cw.max(ch);
    let mut out = RgbaImage::new(side, side);
    let part = imageops::crop_imm(&img, x0, y0, cw, ch).to_image();
    imageops::overlay(
        &mut out,
        &part,
        ((side - cw) / 2) as i64,
        ((side - ch) / 2) as i64,
    );
    out
}

fn encode(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut frames = Vec::new();
    for s in SIZES {
        let small = imageops::resize(img, s, s, imageops::FilterType::Lanczos3);
        let f = IcoFrame::as_png(small.as_raw(), s, s, ExtendedColorType::Rgba8)
            .map_err(|e| format!("can't make the icon: {e}"))?;
        frames.push(f);
    }
    let mut out = Vec::new();
    IcoEncoder::new(&mut out)
        .encode_images(&frames)
        .map_err(|e| format!("can't make the icon: {e}"))?;
    Ok(out)
}

/// the upload: a file picker, then the icon gets made and applied, all off the ui thread
pub(crate) fn start_upload() {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering;
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("cinder-icon-upload".into())
        .spawn(|| {
            let mut r = None;
            let _ = crate::breaker::guard("desktop_icon.upload", || {
                r = pick_file().map(|p| upload(&p));
            });
            *UPLOADED.lock().unwrap_or_else(|p| p.into_inner()) = r;
            BUSY.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        BUSY.store(false, Ordering::SeqCst);
    }
}

static UPLOADED: Mutex<Option<Result<(), String>>> = Mutex::new(None);

pub(crate) fn take_upload() -> Option<Result<(), String>> {
    UPLOADED.lock().unwrap_or_else(|p| p.into_inner()).take()
}

fn upload(path: &Path) -> Result<(), String> {
    let root = crate::paths::root().ok_or("LOCALAPPDATA isn't set")?;
    let ico = make_ico(path)?;
    std::fs::create_dir_all(icons(&root))
        .map_err(|e| format!("can't make the icons folder: {e}"))?;
    write_replacing(&custom_file(&root), &ico)?;
    apply(CUSTOM)
}

fn pick_file() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };
    let filter: Vec<u16> =
        "Pictures (*.png, *.jpg, *.jpeg, *.bmp, *.ico)\0*.png;*.jpg;*.jpeg;*.bmp;*.ico\0\0"
            .encode_utf16()
            .collect();
    let title: Vec<u16> = "Pick a picture for Cinder's icon\0"
        .encode_utf16()
        .collect();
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

    #[test]
    fn every_choice_is_a_real_icon() {
        for c in &CHOICES {
            let img = image::load_from_memory(c.ico).unwrap_or_else(|e| panic!("{}: {e}", c.id));
            assert!(img.width() >= 128, "{} is {} px", c.id, img.width());
            assert!(preview(c.id).is_some());
        }
    }

    #[test]
    fn picking_keeps_the_installers_icon_and_original_brings_it_back() {
        let d = TempDir::new("desktop-icon");
        let root = d.path();
        std::fs::write(target(root), b"installer's icon").unwrap();
        apply_in(root, "frost").unwrap();
        assert_eq!(std::fs::read(target(root)).unwrap(), CHOICES[3].ico);
        apply_in(root, "ember").unwrap();
        assert_eq!(
            std::fs::read(icons(root).join("installed.ico")).unwrap(),
            b"installer's icon",
            "kept once, not overwritten by a later pick"
        );
        apply_in(root, ORIGINAL).unwrap();
        assert_eq!(std::fs::read(target(root)).unwrap(), b"installer's icon");
        assert!(apply_in(root, CUSTOM).is_err(), "nothing uploaded yet");
        assert!(apply_in(root, "nope").is_err());
    }

    #[test]
    fn an_upload_becomes_a_square_icon() {
        let d = TempDir::new("desktop-icon-upload");
        // a wide see-through picture with a small dot off to one side
        let mut img = RgbaImage::new(300, 100);
        for x in 200..240 {
            for y in 30..70 {
                img.put_pixel(x, y, image::Rgba([255, 80, 0, 255]));
            }
        }
        let p = d.path().join("dot.png");
        img.save(&p).unwrap();
        let ico = make_ico(&p).unwrap();
        let back = image::load_from_memory(&ico).unwrap().to_rgba8();
        assert_eq!(back.dimensions(), (256, 256));
        assert_eq!(back.get_pixel(128, 128)[3], 255, "the dot fills it");

        // an opaque photo gets its middle
        let photo = RgbaImage::from_pixel(400, 200, image::Rgba([10, 20, 30, 255]));
        let p = d.path().join("photo.jpg");
        DynamicImage::ImageRgba8(photo).to_rgb8().save(&p).unwrap();
        let back = image::load_from_memory(&make_ico(&p).unwrap()).unwrap();
        assert_eq!((back.width(), back.height()), (256, 256));

        let p = d.path().join("not.png");
        std::fs::write(&p, b"not a picture").unwrap();
        assert!(make_ico(&p).is_err());
    }
}
