//! windows toasts through winrt by hand, no windows crate. clicks open a link
//! (protocol activation) so they still work from action center after discord closes
//!
//! unpackaged apps need their app id under HKCU\Software\Classes\AppUserModelId with a
//! name and icon, same as discord does for its own

use crate::com::{self, Com, Obj};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use windows_sys::core::{GUID, HRESULT};

pub(crate) const APP_ID: &str = "Cinder.Client";
const APP_NAME: &str = "Cinder";

const IID_XML_DOCUMENT_IO: GUID = GUID::from_u128(0x6cd0e74e_ee65_4489_9ebf_ca43e87ba637);
const IID_XML_DOCUMENT: GUID = GUID::from_u128(0xf7f3a506_1e87_42d6_bcfb_b8c809fa5494);
const IID_TOAST_FACTORY: GUID = GUID::from_u128(0x04124b20_82c6_4229_b109_fd9ed4662b53);
const IID_TOAST_MANAGER: GUID = GUID::from_u128(0x50ac103f_d235_4598_bbef_98fe4d1a3ad4);
// vtable slots past IInspectable's six
const LOAD_XML: usize = 6;
const CREATE_TOAST: usize = 6;
const CREATE_NOTIFIER_WITH_ID: usize = 7;
const SHOW: usize = 6;

const ICON: &[u8] = include_bytes!("../../../cinder-launcher/assets/cinder.ico");

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Toast {
    pub title: String,
    pub body: String,
    /// small grey line at the bottom
    pub attribution: Option<String>,
    /// round picture on the left
    pub image: Option<PathBuf>,
    /// opened on click
    pub launch: String,
    /// (label, link)
    pub buttons: Vec<(String, String)>,
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn file_uri(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file:///");
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub(crate) fn xml(t: &Toast) -> String {
    let mut x = format!(
        r#"<toast activationType="protocol" launch="{}"><visual><binding template="ToastGeneric"><text hint-maxLines="1">{}</text><text>{}</text>"#,
        esc(&t.launch),
        esc(&t.title),
        esc(&t.body)
    );
    if let Some(a) = &t.attribution {
        x.push_str(&format!(
            r#"<text placement="attribution">{}</text>"#,
            esc(a)
        ));
    }
    if let Some(img) = &t.image {
        x.push_str(&format!(
            r#"<image placement="appLogoOverride" hint-crop="circle" src="{}"/>"#,
            esc(&file_uri(img))
        ));
    }
    x.push_str("</binding></visual>");
    if !t.buttons.is_empty() {
        x.push_str("<actions>");
        for (label, link) in &t.buttons {
            x.push_str(&format!(
                r#"<action content="{}" activationType="protocol" arguments="{}"/>"#,
                esc(label),
                esc(link)
            ));
        }
        x.push_str("</actions>");
    }
    x.push_str("</toast>");
    x
}

// combase, loaded at runtime

type RoInitializeFn = unsafe extern "system" fn(u32) -> HRESULT;
type RoActivateInstanceFn = unsafe extern "system" fn(*mut c_void, *mut Obj) -> HRESULT;
type RoGetActivationFactoryFn =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut Obj) -> HRESULT;
type WindowsCreateStringFn =
    unsafe extern "system" fn(*const u16, u32, *mut *mut c_void) -> HRESULT;
type WindowsDeleteStringFn = unsafe extern "system" fn(*mut c_void) -> HRESULT;

struct Combase {
    init: RoInitializeFn,
    activate: RoActivateInstanceFn,
    factory: RoGetActivationFactoryFn,
    create_string: WindowsCreateStringFn,
    delete_string: WindowsDeleteStringFn,
}

fn combase() -> Result<&'static Combase, String> {
    static C: OnceLock<Result<Combase, String>> = OnceLock::new();
    C.get_or_init(|| {
        let f = |name: &[u8]| com::proc_address("combase.dll", name);
        unsafe {
            Ok(Combase {
                init: std::mem::transmute::<usize, RoInitializeFn>(f(b"RoInitialize\0")?),
                activate: std::mem::transmute::<usize, RoActivateInstanceFn>(f(
                    b"RoActivateInstance\0",
                )?),
                factory: std::mem::transmute::<usize, RoGetActivationFactoryFn>(f(
                    b"RoGetActivationFactory\0",
                )?),
                create_string: std::mem::transmute::<usize, WindowsCreateStringFn>(f(
                    b"WindowsCreateString\0",
                )?),
                delete_string: std::mem::transmute::<usize, WindowsDeleteStringFn>(f(
                    b"WindowsDeleteString\0",
                )?),
            })
        }
    })
    .as_ref()
    .map_err(|e| e.clone())
}

struct HString<'a>(*mut c_void, &'a Combase);

impl<'a> HString<'a> {
    fn new(c: &'a Combase, s: &str) -> Result<Self, String> {
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut h = std::ptr::null_mut();
        let hr = unsafe { (c.create_string)(w.as_ptr(), w.len() as u32, &mut h) };
        check(hr, "WindowsCreateString")?;
        Ok(HString(h, c))
    }
}

impl Drop for HString<'_> {
    fn drop(&mut self) {
        unsafe { (self.1.delete_string)(self.0) };
    }
}

fn check(hr: HRESULT, what: &str) -> Result<(), String> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(format!("{what} failed ({:#010x})", hr as u32))
    }
}

fn out(o: Obj, what: &str) -> Result<Com, String> {
    if o.is_null() {
        Err(format!("{what} returned nothing"))
    } else {
        Ok(Com(o))
    }
}

/// once per thread that shows toasts. already initialised either way is fine
pub(crate) fn init_thread() -> Result<(), String> {
    let c = combase()?;
    // RO_INIT_MULTITHREADED
    let hr = unsafe { (c.init)(1) };
    // RPC_E_CHANGED_MODE: thread already set up single threaded, still usable
    if hr >= 0 || hr as u32 == 0x8001_0106 {
        Ok(())
    } else {
        check(hr, "RoInitialize")
    }
}

/// a toast object from the xml, not shown. split out so tests can build one quietly
fn build(c: &Combase, xml: &str) -> Result<Com, String> {
    unsafe {
        let mut doc: Obj = std::ptr::null_mut();
        let class = HString::new(c, "Windows.Data.Xml.Dom.XmlDocument")?;
        check((c.activate)(class.0, &mut doc), "creating an XmlDocument")?;
        let doc = out(doc, "XmlDocument")?;
        let io = com::query(doc.0, &IID_XML_DOCUMENT_IO).ok_or("no IXmlDocumentIO")?;
        let load: unsafe extern "system" fn(Obj, *mut c_void) -> HRESULT =
            com::method(io.0, LOAD_XML);
        let text = HString::new(c, xml)?;
        check(load(io.0, text.0), "LoadXml")?;
        let xdoc = com::query(doc.0, &IID_XML_DOCUMENT).ok_or("no IXmlDocument")?;

        let mut f: Obj = std::ptr::null_mut();
        let class = HString::new(c, "Windows.UI.Notifications.ToastNotification")?;
        check(
            (c.factory)(class.0, &IID_TOAST_FACTORY, &mut f),
            "the toast factory",
        )?;
        let f = out(f, "toast factory")?;
        let create: unsafe extern "system" fn(Obj, Obj, *mut Obj) -> HRESULT =
            com::method(f.0, CREATE_TOAST);
        let mut toast: Obj = std::ptr::null_mut();
        check(create(f.0, xdoc.0, &mut toast), "CreateToastNotification")?;
        out(toast, "CreateToastNotification")
    }
}

fn notifier(c: &Combase) -> Result<Com, String> {
    unsafe {
        let mut m: Obj = std::ptr::null_mut();
        let class = HString::new(c, "Windows.UI.Notifications.ToastNotificationManager")?;
        check(
            (c.factory)(class.0, &IID_TOAST_MANAGER, &mut m),
            "the toast manager",
        )?;
        let m = out(m, "toast manager")?;
        let with_id: unsafe extern "system" fn(Obj, *mut c_void, *mut Obj) -> HRESULT =
            com::method(m.0, CREATE_NOTIFIER_WITH_ID);
        let id = HString::new(c, APP_ID)?;
        let mut n: Obj = std::ptr::null_mut();
        check(with_id(m.0, id.0, &mut n), "CreateToastNotifierWithId")?;
        out(n, "CreateToastNotifierWithId")
    }
}

/// call init_thread on this thread first
pub(crate) fn show(t: &Toast) -> Result<(), String> {
    register()?;
    let c = combase()?;
    let toast = build(c, &xml(t))?;
    let n = notifier(c)?;
    unsafe {
        let show: unsafe extern "system" fn(Obj, Obj) -> HRESULT = com::method(n.0, SHOW);
        check(show(n.0, toast.0), "showing the notification")
    }
}

/// the 128px png inside the launcher icon
fn icon_png() -> Option<&'static [u8]> {
    let n = u16::from_le_bytes(ICON.get(4..6)?.try_into().ok()?) as usize;
    (0..n).find_map(|i| {
        let e = ICON.get(6 + 16 * i..22 + 16 * i)?;
        let size = u32::from_le_bytes(e[8..12].try_into().ok()?) as usize;
        let at = u32::from_le_bytes(e[12..16].try_into().ok()?) as usize;
        (e[0] == 128).then(|| ICON.get(at..at + size))?
    })
}

/// app id with name + icon, once per process
fn register() -> Result<(), String> {
    static DONE: OnceLock<Result<(), String>> = OnceLock::new();
    DONE.get_or_init(|| {
        let icon = crate::paths::root().map(|r| r.join("notification-icon.png"));
        let icon = icon.filter(|p| match icon_png() {
            Some(png) => std::fs::read(p).is_ok_and(|b| b == png) || std::fs::write(p, png).is_ok(),
            None => false,
        });
        let mut values = vec![("DisplayName", APP_NAME.to_string())];
        if let Some(p) = icon {
            values.push(("IconUri", p.to_string_lossy().into_owned()));
        }
        set_registry(
            &format!("Software\\Classes\\AppUserModelId\\{APP_ID}"),
            &values,
        )
    })
    .clone()
}

fn set_registry(key: &str, values: &[(&str, String)]) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_SZ,
    };
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() };
    let mut h: HKEY = std::ptr::null_mut();
    let k = wide(key);
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut h,
            std::ptr::null_mut(),
        )
    };
    if err != 0 {
        return Err(format!(
            "can't register Cinder for notifications (error {err})"
        ));
    }
    let mut result = Ok(());
    for (name, value) in values {
        let n = wide(name);
        let v = wide(value);
        let err = unsafe {
            RegSetValueExW(
                h,
                n.as_ptr(),
                0,
                REG_SZ,
                v.as_ptr() as *const u8,
                (v.len() * 2) as u32,
            )
        };
        if err != 0 {
            result = Err(format!(
                "can't register Cinder for notifications (error {err})"
            ));
        }
    }
    unsafe { RegCloseKey(h) };
    result
}

/// downloads a png to `to`, true if it got a real png
pub(crate) fn download_png(url: &str, to: &Path) -> bool {
    use windows_sys::Win32::System::Com::Urlmon::URLDownloadToFileW;
    let u: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
    let p: Vec<u16> = to.to_string_lossy().encode_utf16().chain(Some(0)).collect();
    let hr = unsafe {
        URLDownloadToFileW(
            std::ptr::null_mut(),
            u.as_ptr(),
            p.as_ptr(),
            0,
            std::ptr::null_mut(),
        )
    };
    let ok = hr >= 0 && std::fs::read(to).is_ok_and(|b| b.starts_with(b"\x89PNG\r\n\x1a\n"));
    if !ok {
        let _ = std::fs::remove_file(to);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Toast {
        Toast {
            title: "Ana & co".into(),
            body: "ana has removed you from their friend list".into(),
            attribution: Some("While you were offline".into()),
            image: Some(PathBuf::from(r"C:\Users\x y\a.png")),
            launch: "discord://-/users/2001".into(),
            buttons: vec![("View profile".into(), "discord://-/users/2001".into())],
        }
    }

    #[test]
    fn xml_is_escaped_and_complete() {
        let x = xml(&sample());
        assert!(
            x.starts_with(r#"<toast activationType="protocol" launch="discord://-/users/2001">"#)
        );
        assert!(x.contains("<text hint-maxLines=\"1\">Ana &amp; co</text>"));
        assert!(x.contains(r#"src="file:///C:/Users/x%20y/a.png""#));
        assert!(x.contains(r#"<text placement="attribution">While you were offline</text>"#));
        assert!(x.contains(r#"<action content="View profile" activationType="protocol" arguments="discord://-/users/2001"/>"#));
        assert!(x.ends_with("</actions></toast>"));
        assert_eq!(esc("<\"x'>\u{1}"), "&lt;&quot;x&apos;&gt;");
    }

    #[test]
    fn the_icon_has_a_128px_png() {
        assert!(icon_png().is_some_and(|p| p.starts_with(b"\x89PNG")));
    }

    /// builds the winrt objects without showing anything, checks the ids and slots
    #[test]
    fn winrt_toast_objects_build() {
        init_thread().unwrap();
        let c = combase().unwrap();
        build(c, &xml(&sample())).unwrap();
        notifier(c).unwrap();
        assert!(build(c, "<toast>").is_err(), "bad xml is refused");
    }
}
