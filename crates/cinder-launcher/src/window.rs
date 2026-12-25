//! the launcher's window: logo, what it's doing, download progress, errors.
//! the only picture is the exe's own icon (its resource), nothing else gets shipped

use crate::report::{self, End, Status};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Rect, Sense, Stroke,
    StrokeKind,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const SIZE: [f32; 2] = [420.0, 340.0];
/// how long "discord is starting" stays up
const DONE_LINGER: Duration = Duration::from_millis(1600);

const BG: Color32 = Color32::from_rgb(0x17, 0x16, 0x1b);
// the logo's red and coral
const RED: Color32 = Color32::from_rgb(0xe2, 0x45, 0x3a);
const CORAL: Color32 = Color32::from_rgb(0xff, 0x7a, 0x5c);
const TEXT: Color32 = Color32::from_rgb(0xf3, 0xee, 0xec);
const MUTED: Color32 = Color32::from_rgb(0xa3, 0x9f, 0xab);
const TRACK: Color32 = Color32::from_rgb(0x2b, 0x29, 0x31);
const ERROR: Color32 = Color32::from_rgb(0xff, 0x7a, 0x66);

/// what a click asked for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Close,
    TryAgain,
}

pub struct View {
    logo: Option<egui::TextureHandle>,
    start: Instant,
    done_at: Option<Instant>,
}

impl View {
    pub fn new(ctx: &egui::Context, icon: Option<egui::ColorImage>) -> View {
        install_fonts(ctx);
        View {
            logo: icon.map(|i| ctx.load_texture("logo", i, egui::TextureOptions::LINEAR)),
            start: Instant::now(),
            done_at: None,
        }
    }

    pub fn draw(&mut self, ctx: &egui::Context, s: &Status) -> Action {
        let t = self.start.elapsed().as_secs_f32();
        let mut action = Action::None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                let w = full.width();
                let p = ui.painter().clone();
                // the whole window drags it around, buttons added later win the click
                let bg = ui.interact(full, ui.id().with("drag"), Sense::click_and_drag());
                if bg.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                glow(&p, pos2(w / 2.0, -30.0), vec2(280.0, 190.0), t);
                p.rect_stroke(
                    full.shrink(0.5),
                    CornerRadius::same(8),
                    Stroke::new(1.0_f32, Color32::from_white_alpha(14)),
                    StrokeKind::Inside,
                );

                // close
                let x = Rect::from_min_size(pos2(w - 38.0, 10.0), vec2(28.0, 28.0));
                let xr = ui.interact(x, ui.id().with("close"), Sense::click());
                if xr.hovered() {
                    p.rect_filled(x, 6, Color32::from_white_alpha(18));
                }
                let c = x.center();
                let k = 5.0;
                let xs = Stroke::new(1.6_f32, if xr.hovered() { TEXT } else { MUTED });
                p.line_segment([c - vec2(k, k), c + vec2(k, k)], xs);
                p.line_segment([c + vec2(-k, k), c + vec2(k, -k)], xs);
                if xr.clicked() {
                    action = Action::Close;
                }

                // logo, breathing while it works
                let working = s.end.is_none();
                let scale = if working {
                    1.0 + 0.025 * (t * 2.4).sin()
                } else {
                    1.0
                };
                let size = 84.0 * scale;
                let logo = Rect::from_center_size(pos2(w / 2.0, 80.0), vec2(size, size));
                match &self.logo {
                    Some(tex) => {
                        p.image(
                            tex.id(),
                            logo,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    None => {
                        p.rect_filled(logo.shrink(10.0), 18, RED);
                    }
                }

                p.text(
                    pos2(w / 2.0, 142.0),
                    Align2::CENTER_CENTER,
                    "Cinder",
                    FontId::new(24.0, semibold()),
                    TEXT,
                );

                match &s.end {
                    Some(End::Failed(msg)) => {
                        p.text(
                            pos2(w / 2.0, 180.0),
                            Align2::CENTER_CENTER,
                            "Couldn't start Cinder",
                            FontId::new(15.5, semibold()),
                            ERROR,
                        );
                        let galley = p.layout(
                            first_lines(msg, 4),
                            FontId::proportional(12.5),
                            MUTED,
                            w - 72.0,
                        );
                        let at = pos2((w - galley.size().x) / 2.0, 200.0);
                        p.galley(at, galley, MUTED);
                        let y = full.bottom() - 58.0;
                        let again =
                            Rect::from_min_size(pos2(w / 2.0 - 126.0, y), vec2(120.0, 36.0));
                        let close = Rect::from_min_size(pos2(w / 2.0 + 6.0, y), vec2(120.0, 36.0));
                        if button(ui, &p, again, "Try again", true) {
                            action = Action::TryAgain;
                        }
                        if button(ui, &p, close, "Close", false) {
                            action = Action::Close;
                        }
                    }
                    end => {
                        let done = *end == Some(End::Ok);
                        let title = if done {
                            "Discord is starting"
                        } else if s.title.is_empty() {
                            "Starting"
                        } else {
                            &s.title
                        };
                        p.text(
                            pos2(w / 2.0, 180.0),
                            Align2::CENTER_CENTER,
                            title,
                            FontId::new(15.5, semibold()),
                            TEXT,
                        );
                        if !s.detail.is_empty() && !done {
                            p.text(
                                pos2(w / 2.0, 202.0),
                                Align2::CENTER_CENTER,
                                &s.detail,
                                FontId::proportional(12.5),
                                MUTED,
                            );
                        }
                        let bar = Rect::from_center_size(pos2(w / 2.0, 226.0), vec2(300.0, 6.0));
                        progress_bar(&p, bar, if done { Some(1.0) } else { s.progress }, t);
                        if !done {
                            let mut y = 250.0;
                            for n in s.notes.iter().take(4) {
                                p.text(
                                    pos2(w / 2.0 - 150.0, y),
                                    Align2::LEFT_CENTER,
                                    format!("\u{2022}  {}", elide(n, 52)),
                                    FontId::proportional(12.0),
                                    MUTED,
                                );
                                y += 18.0;
                            }
                        }
                        if done {
                            let at = *self.done_at.get_or_insert_with(Instant::now);
                            if at.elapsed() >= DONE_LINGER {
                                action = Action::Close;
                            }
                        }
                    }
                }

                p.text(
                    pos2(14.0, full.bottom() - 12.0),
                    Align2::LEFT_CENTER,
                    format!("v{}", env!("CARGO_PKG_VERSION")),
                    FontId::proportional(10.5),
                    Color32::from_white_alpha(60),
                );
            });
        // breathing logo, moving bar, the clock for closing
        ctx.request_repaint_after(Duration::from_millis(33));
        action
    }
}

fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

fn first_lines(s: &str, n: usize) -> String {
    s.lines().take(n).collect::<Vec<_>>().join("\n")
}

fn elide(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max - 1).collect();
        format!("{}\u{2026}", cut.trim_end())
    }
}

/// soft red glow from the top, slowly breathing
fn glow(p: &egui::Painter, center: egui::Pos2, radius: egui::Vec2, t: f32) {
    let alpha = 46.0 + 10.0 * (t * 0.9).sin();
    let mut mesh = egui::Mesh::default();
    let inner = Color32::from_rgba_unmultiplied(0xff, 0x6a, 0x4d, alpha as u8);
    mesh.colored_vertex(center, inner);
    const N: u32 = 64;
    for i in 0..=N {
        let a = i as f32 / N as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(
            center + vec2(a.cos() * radius.x, a.sin() * radius.y),
            Color32::TRANSPARENT,
        );
        if i > 0 {
            mesh.add_triangle(0, i, i + 1);
        }
    }
    p.add(egui::Shape::mesh(mesh));
}

/// red to coral, or a sliding piece while there's no number yet
fn progress_bar(p: &egui::Painter, r: Rect, value: Option<f32>, t: f32) {
    p.rect_filled(r, 3, TRACK);
    let (from, to) = match value {
        Some(v) => (0.0, v.clamp(0.0, 1.0)),
        None => {
            let x = (t * 0.7).fract() * 1.4 - 0.4;
            (x.max(0.0), (x + 0.4).min(1.0))
        }
    };
    if to <= from {
        return;
    }
    // the round caps stick out by the radius, so the straight part stays inside
    let inner = r.shrink2(vec2(3.0, 0.0));
    let fill = Rect::from_min_max(
        pos2(inner.left() + inner.width() * from, r.top()),
        pos2(inner.left() + inner.width() * to, r.bottom()),
    );
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(fill.left_top(), RED);
    mesh.colored_vertex(fill.right_top(), CORAL);
    mesh.colored_vertex(fill.right_bottom(), CORAL);
    mesh.colored_vertex(fill.left_bottom(), RED);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    p.add(egui::Shape::mesh(mesh));
    // round the ends
    p.circle_filled(pos2(fill.left(), fill.center().y), 3.0, RED);
    p.circle_filled(pos2(fill.right(), fill.center().y), 3.0, CORAL);
}

fn button(ui: &egui::Ui, p: &egui::Painter, r: Rect, label: &str, primary: bool) -> bool {
    let resp = ui.interact(r, ui.id().with(label), Sense::click());
    let hover = resp.hovered();
    if primary {
        let c = if hover {
            Color32::from_rgb(0xef, 0x58, 0x4b)
        } else {
            RED
        };
        p.rect_filled(r, 8, c);
    } else {
        p.rect_filled(r, 8, Color32::from_white_alpha(if hover { 22 } else { 10 }));
        p.rect_stroke(
            r,
            8,
            Stroke::new(1.0_f32, Color32::from_white_alpha(30)),
            StrokeKind::Inside,
        );
    }
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::new(14.0, semibold()),
        if primary { Color32::WHITE } else { TEXT },
    );
    resp.clicked()
}

/// segoe ui from windows' own fonts folder when it's there, egui's built in ones if not
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::env::var_os("WINDIR")
        .map(|w| std::path::PathBuf::from(w).join("Fonts"))
        .unwrap_or_else(|| r"C:\Windows\Fonts".into());
    let mut load = |name: &str, file: &str| {
        let bytes = std::fs::read(dir.join(file)).ok()?;
        fonts.font_data.insert(
            name.to_string(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        Some(name.to_string())
    };
    let regular = load("segoe", "segoeui.ttf");
    let semi = load("segoe-sb", "seguisb.ttf");
    let mut defaults = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if let Some(r) = &regular {
        defaults.insert(0, r.clone());
    }
    let mut bold = defaults.clone();
    if let Some(s) = semi {
        bold.insert(0, s);
    }
    fonts.families.insert(FontFamily::Proportional, defaults);
    fonts.families.insert(semibold(), bold);
    ctx.set_fonts(fonts);
}

/// the exe's icon (resource 1), or an .ico file, as an image
pub fn icon_image(size: i32, file: Option<&std::path::Path>) -> Option<egui::ColorImage> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DestroyIcon, GetIconInfo, LoadImageW, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR,
        LR_LOADFROMFILE,
    };
    let wide: Option<Vec<u16>> = file.map(|f| {
        use std::os::windows::ffi::OsStrExt;
        f.as_os_str().encode_wide().chain(Some(0)).collect()
    });
    unsafe {
        let icon = match &wide {
            Some(w) => LoadImageW(
                std::ptr::null_mut(),
                w.as_ptr(),
                IMAGE_ICON,
                size,
                size,
                LR_LOADFROMFILE,
            ),
            // MAKEINTRESOURCE(1)
            None => LoadImageW(
                GetModuleHandleW(std::ptr::null()),
                std::ptr::without_provenance::<u16>(1),
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            ),
        };
        if icon.is_null() {
            return None;
        }
        let mut info: ICONINFO = std::mem::zeroed();
        let got = GetIconInfo(icon, &mut info) != 0;
        let mut px = vec![0u8; (size * size * 4) as usize];
        let mut ok = false;
        if got && !info.hbmColor.is_null() {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                // top down
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            ok = GetDIBits(
                dc,
                info.hbmColor,
                0,
                size as u32,
                px.as_mut_ptr().cast(),
                &mut bmi,
                DIB_RGB_COLORS,
            ) == size;
            DeleteDC(dc);
        }
        if got {
            DeleteObject(info.hbmColor);
            DeleteObject(info.hbmMask);
        }
        DestroyIcon(icon);
        if !ok {
            return None;
        }
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        Some(egui::ColorImage::from_rgba_unmultiplied(
            [size as usize, size as usize],
            &px,
        ))
    }
}

struct App {
    view: View,
    /// the end was on screen, nothing more to tell after the window goes
    saw_end: Arc<std::sync::atomic::AtomicBool>,
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let s = report::get();
        if s.end.is_some() {
            self.saw_end
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        match self.view.draw(ctx, &s) {
            Action::None => {}
            Action::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Action::TryAgain => {
                let _ = std::process::Command::new(
                    std::env::current_exe().unwrap_or_else(|_| "cinder-launcher.exe".into()),
                )
                .args(crate::update::passed_on_args())
                .spawn();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(BG).to_array()
    }
}

pub enum Shown {
    /// the window stayed until the end showed
    SawEnd,
    /// closed early, or never opened
    Not,
}

/// blocks until the window closes. the work runs on its own thread meanwhile
pub fn show() -> Shown {
    let saw_end = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = saw_end.clone();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Cinder")
        .with_inner_size(SIZE)
        .with_resizable(false)
        .with_decorations(false);
    // the desktop icon picked in cinder, else the exe's own
    let picked = crate::update::bin_dir()
        .and_then(|b| b.parent().map(|r| r.join("cinder.ico")))
        .filter(|p| p.is_file());
    let logo = move |size| icon_image(size, picked.as_deref()).or_else(|| icon_image(size, None));
    if let Some(i) = logo(64) {
        viewport = viewport.with_icon(egui::IconData {
            rgba: i.as_raw().to_vec(),
            width: 64,
            height: 64,
        });
    }
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        run_and_return: true,
        ..Default::default()
    };
    let result = eframe::run_native(
        "Cinder",
        options,
        Box::new(move |cc| {
            round_corners(cc);
            Ok(Box::new(App {
                view: View::new(&cc.egui_ctx, logo(128)),
                saw_end: flag,
            }))
        }),
    );
    if let Err(e) = result {
        report::log(&format!(
            "window: couldn't open ({e}), carrying on without it"
        ));
        return Shown::Not;
    }
    if saw_end.load(std::sync::atomic::Ordering::Relaxed) {
        Shown::SawEnd
    } else {
        Shown::Not
    }
}

/// windows 11 rounds it like other windows, older ones keep square corners
fn round_corners(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    let Ok(h) = cc.window_handle() else { return };
    if let RawWindowHandle::Win32(h) = h.as_raw() {
        let pref = DWMWCP_ROUND;
        unsafe {
            DwmSetWindowAttribute(
                h.hwnd.get() as _,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&pref as *const i32).cast(),
                4,
            )
        };
    }
}

/// the window didn't see the end (closed early, couldn't open): a plain message box
pub fn message_box(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (t, c) = (wide(text), wide("Cinder"));
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            t.as_ptr(),
            c.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_get_cut() {
        assert_eq!(elide("short", 10), "short");
        assert_eq!(elide("a very long changelog line", 10), "a very lo\u{2026}");
        assert_eq!(first_lines("a\nb\nc", 2), "a\nb");
    }

    /// screenshots of each state into CINDER_LAUNCHER_PREVIEW (a folder)
    #[test]
    #[ignore = "opens a window; set CINDER_LAUNCHER_PREVIEW"]
    fn launcher_window_preview() {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        let Some(out) = std::env::var_os("CINDER_LAUNCHER_PREVIEW") else {
            return;
        };
        let out = std::path::PathBuf::from(out);
        let _ = std::fs::create_dir_all(&out);
        let states: Vec<(&str, Status)> = vec![
            (
                "checking",
                Status {
                    title: "Checking for updates".into(),
                    ..Default::default()
                },
            ),
            (
                "downloading",
                Status {
                    title: "Updating Cinder".into(),
                    detail: "12.4 of 23.5 MB".into(),
                    progress: Some(0.53),
                    notes: vec![
                        "Fixed themes not working".into(),
                        "Typing in the theme builder works again".into(),
                        "A much longer line that has to be cut off before it runs out of the window".into(),
                    ],
                    end: None,
                },
            ),
            (
                "done",
                Status {
                    end: Some(End::Ok),
                    ..Default::default()
                },
            ),
            (
                "failed",
                Status {
                    end: Some(End::Failed(
                        "Cinder's DLL isn't installed yet and couldn't be downloaded: couldn't \
                         check for updates: the server's address couldn't be found (no internet?)"
                            .into(),
                    )),
                    ..Default::default()
                },
            ),
        ];
        struct Preview {
            view: View,
            states: Vec<(&'static str, Status)>,
            step: usize,
            frames: u32,
            out: std::path::PathBuf,
        }
        impl eframe::App for Preview {
            fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
                let shot = ctx.input(|i| {
                    i.events.iter().find_map(|e| match e {
                        egui::Event::Screenshot { image, .. } => Some(image.clone()),
                        _ => None,
                    })
                });
                if let Some(img) = shot {
                    save_bmp(
                        &self.out.join(format!("{}.bmp", self.states[self.step].0)),
                        &img,
                    );
                    self.step += 1;
                    self.frames = 0;
                    self.view.done_at = None;
                }
                if self.step >= self.states.len() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                let s = self.states[self.step].1.clone();
                self.view.draw(ctx, &s);
                self.frames += 1;
                if self.frames == 20 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                }
                ctx.request_repaint();
            }
            fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
                egui::Rgba::from(BG).to_array()
            }
        }
        let ico = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/cinder.ico");
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size(SIZE)
                .with_decorations(false),
            run_and_return: true,
            event_loop_builder: Some(Box::new(|b| {
                b.with_any_thread(true);
            })),
            ..Default::default()
        };
        eframe::run_native(
            "Cinder preview",
            options,
            Box::new(move |cc| {
                Ok(Box::new(Preview {
                    view: View::new(&cc.egui_ctx, icon_image(128, Some(&ico))),
                    states,
                    step: 0,
                    frames: 0,
                    out,
                }))
            }),
        )
        .expect("the preview window runs");
    }

    fn save_bmp(path: &std::path::Path, img: &egui::ColorImage) {
        let [w, h] = img.size;
        let mut b = Vec::with_capacity(54 + w * h * 4);
        let file = 54 + w * h * 4;
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&(file as u32).to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(-(h as i32)).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        for p in &img.pixels {
            b.extend_from_slice(&[p.b(), p.g(), p.r(), 255]);
        }
        std::fs::write(path, b).unwrap();
    }
}
