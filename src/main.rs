#![cfg_attr(windows, windows_subsystem = "windows")]

use iced::Font;

mod api;
mod app;
mod config;
mod media;
mod pages;
mod power;
mod theme;
mod tray;
mod view;

use crate::{app::App, theme::FONTS};

const USAGE: &str = "\
Usage: navify [OPTION]

Options:
  -h, --help       Show this help text
  -V, --version    Show the version";

#[cfg(target_os = "linux")]
const LINUX_USAGE: &str = "\n      --install    Add the desktop entry and icons
      --uninstall  Remove the desktop entry and icons";
#[cfg(not(target_os = "linux"))]
const LINUX_USAGE: &str = "";

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::OsStr;
    use std::io::ErrorKind;
    use std::os::unix::fs::DirBuilderExt;
    use std::process::{Command, Stdio};
    use std::{env, fs};

    const DESKTOP: &str = "applications/navify.desktop";
    const PNG: &str = "icons/hicolor/256x256/apps/navify.png";
    const SVG: &str = "icons/hicolor/scalable/apps/navify.svg";

    fn set(name: &str) -> bool {
        env::var_os(name).is_some_and(|value| !value.is_empty())
    }

    fn has_cursor_shape(conn: &wayland_client::Connection) -> bool {
        use wayland_client::{
            Connection, Dispatch, QueueHandle,
            globals::{GlobalListContents, registry_queue_init},
            protocol::wl_registry::{Event, WlRegistry},
        };
        struct Probe;
        impl Dispatch<WlRegistry, GlobalListContents> for Probe {
            fn event(
                _: &mut Self,
                _: &WlRegistry,
                _: Event,
                _: &GlobalListContents,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
        registry_queue_init::<Probe>(conn).is_ok_and(|(g, _)| {
            g.contents().with_list(|l| {
                l.iter()
                    .any(|g| g.interface == "wp_cursor_shape_manager_v1")
            })
        })
    }

    pub fn display() {
        let force_x11 = env::var("WINIT_UNIX_BACKEND").is_ok_and(|v| v.eq_ignore_ascii_case("x11"));
        if force_x11 {
            unsafe {
                env::remove_var("WAYLAND_DISPLAY");
                env::remove_var("WAYLAND_SOCKET");
            }
        }
        let need_cursor = !(set("XCURSOR_THEME") && set("XCURSOR_SIZE"));
        let probe = !force_x11
            && !set("WAYLAND_SOCKET")
            && set("WAYLAND_DISPLAY")
            && (set("DISPLAY") || need_cursor);
        let conn = probe
            .then(wayland_client::Connection::connect_to_env)
            .and_then(Result::ok);
        let wayland = !force_x11
            && (set("WAYLAND_SOCKET")
                || set("WAYLAND_DISPLAY") && (!set("DISPLAY") || conn.is_some()));
        if wayland {
            let desktop = crate::power::desktop();
            if need_cursor && !conn.as_ref().is_some_and(has_cursor_shape) {
                for (name, value) in desktop.cursor.into_iter().filter(|(n, _)| !set(n)) {
                    unsafe { env::set_var(name, value) };
                }
            }
            sctk_adwaita::set_desktop_config(sctk_adwaita::DesktopConfig {
                prefer_dark: desktop.dark,
                button_layout: desktop.buttons,
                titlebar_font: desktop.title_font,
                gtk_theme: desktop.gtk_theme,
                fallback_font_regular: Some(crate::FONTS[0]),
                fallback_font_bold: Some(crate::FONTS[2]),
                draw_title: Some(draw_title),
            });
        }
        if !wayland && set("DISPLAY") {
            unsafe { env::remove_var("WAYLAND_DISPLAY") };
            let cache = crate::config::dir("cache").join("navify/compose");
            let mut private = fs::DirBuilder::new();
            private.recursive(true).mode(0o700);
            if !set("XCOMPOSECACHE") && private.create(&cache).is_ok() {
                unsafe { env::set_var("XCOMPOSECACHE", cache) };
            }
        }
        if !set("ICED_BACKEND") && !set("WGPU_BACKEND") {
            unsafe { env::set_var("ICED_BACKEND", "tiny-skia") };
        }
    }

    fn draw_title(text: &str, size: f32, color: [u8; 4]) -> Option<(u32, u32, Vec<u8>)> {
        use iced::advanced::graphics::text::{cosmic_text as ct, font_system, to_attributes};
        let [r, g, b, a] = color;
        let mut fonts = font_system().write().expect("font system");
        let fonts = fonts.raw();
        let mut buf = ct::Buffer::new(fonts, ct::Metrics::relative(size, 1.4));
        let style = to_attributes(crate::theme::figtree(iced::font::Weight::Bold));
        let text = text.replace(char::is_control, "");
        buf.set_text(fonts, &text, &style, ct::Shaping::Advanced, None);
        let run = buf.layout_runs().next()?;
        let (w, h) = (run.line_w.ceil() as u32 + 2, run.line_height.ceil() as u32);
        let mut out = vec![0u8; (w * h * 4) as usize];
        let ink = ct::Color::rgba(r, g, b, a);
        buf.draw(fonts, &mut ct::SwashCache::new(), ink, |x, y, _, _, c| {
            if (0..w as i32).contains(&x) && (0..h as i32).contains(&y) {
                let at = (y as u32 * w + x as u32) as usize * 4;
                let [r, g, b, a] = c.as_rgba();
                for (d, s) in out[at..at + 4].iter_mut().zip([r, g, b, 255]) {
                    let sum = u32::from(s) * u32::from(a) + u32::from(*d) * u32::from(255 - a);
                    *d = (sum / 255) as u8;
                }
            }
        });
        Some((w, h, out))
    }

    pub fn init_fonts() {
        let dir = env::temp_dir().join(format!("navify-fc-{}", std::process::id()));
        let conf = dir.join("fonts.conf");
        let prev = env::var_os("FONTCONFIG_FILE");
        let set = fs::create_dir(&dir)
            .and_then(|()| fs::write(&conf, "<fontconfig><dir>/dev/null</dir></fontconfig>"))
            .is_ok();
        if set {
            unsafe { env::set_var("FONTCONFIG_FILE", &conf) };
        }
        {
            let mut fonts = iced::advanced::graphics::text::font_system()
                .write()
                .expect("font system");
            crate::FONTS
                .into_iter()
                .for_each(|f| fonts.load_font(f.into()));
        }
        if set {
            unsafe {
                match prev {
                    Some(v) => env::set_var("FONTCONFIG_FILE", v),
                    None => env::remove_var("FONTCONFIG_FILE"),
                }
            }
            let _ = fs::remove_dir_all(&dir);
        }
    }

    pub fn run(install: bool) -> ! {
        let data = crate::config::dir("data");
        let res = match install {
            true => env::var_os("APPIMAGE")
                .filter(|p| !p.is_empty())
                .map_or_else(env::current_exe, |p| Ok(p.into()))
                .and_then(|e| {
                    let exe = ['\\', '"', '`', '$']
                        .into_iter()
                        .fold(e.display().to_string(), |s, c| {
                            s.replace(c, &format!("\\{c}"))
                        })
                        .replace('\\', r"\\")
                        .replace('%', "%%");
                    let d = include_str!("../assets/navify.desktop")
                        .replace("Exec=navify", &format!("Exec=\"{exe}\""));
                    for (rel, bytes) in [
                        (PNG, crate::app::ICON),
                        (SVG, &include_bytes!("../assets/navify.svg")[..]),
                        (DESKTOP, d.as_bytes()),
                    ] {
                        let p = data.join(rel);
                        fs::create_dir_all(p.parent().expect("the path has a parent"))?;
                        fs::write(&p, bytes)?;
                        println!("{}", p.display());
                    }
                    Ok(())
                }),
            false => [PNG, SVG, DESKTOP].into_iter().try_for_each(|rel| {
                let p = data.join(rel);
                match fs::remove_file(&p) {
                    Ok(()) => println!("{}", p.display()),
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                Ok(())
            }),
        };
        if res.is_ok() {
            let (apps, icons) = (data.join("applications"), data.join("icons/hicolor"));
            let icon = [OsStr::new("-f"), OsStr::new("-t"), icons.as_os_str()];
            for (bin, args) in [
                ("update-desktop-database", &[apps.as_os_str()][..]),
                ("gtk-update-icon-cache", &icon),
            ] {
                let _ = Command::new(bin)
                    .args(args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let verb = if install { "install" } else { "remove" };
        let res = res.inspect_err(|e| eprintln!("Cannot {verb} the desktop entry: {e}"));
        std::process::exit(res.is_err() as i32);
    }
}

fn main() -> iced::Result {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }
    match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => {
            println!("{USAGE}{LINUX_USAGE}");
            return Ok(());
        }
        Some("-V" | "--version") => {
            println!("navify {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        Some(arg @ ("--install" | "--uninstall")) => linux::run(arg == "--install"),
        Some(arg) if arg.starts_with("--") => {
            eprintln!("Unknown option: {arg}\n\n{USAGE}{LINUX_USAGE}");
            std::process::exit(2);
        }
        _ => {}
    }
    unsafe { std::env::set_var("TOKIO_WORKER_THREADS", "2") };
    #[cfg(target_os = "linux")]
    {
        linux::display();
        linux::init_fonts();
    }
    std::thread::spawn(crate::api::Session::client);
    let saved = std::cell::Cell::new(Some(std::thread::spawn(App::load)));
    #[cfg(not(target_os = "linux"))]
    std::thread::spawn(iced::advanced::graphics::text::font_system);
    let boot = move || {
        let saved = saved.take().expect("one start");
        App::boot(saved.join().expect("the saved state"))
    };
    let app = iced::daemon(boot, App::update, App::view)
        .subscription(App::subscription)
        .scale_factor(|a: &App, _| a.cfg.settings.zoom)
        .style(|_, _| iced::theme::Style {
            background_color: crate::theme::PANEL,
            text_color: iced::Color::WHITE,
        })
        .default_font(Font::with_name("Figtree"))
        .title(|a: &App, _| a.title());
    #[cfg(target_os = "linux")]
    let app = app.theme(|a: &App, _| {
        Some(crate::theme::either(
            a.dark_title.unwrap_or(true),
            iced::Theme::Dark,
            iced::Theme::Light,
        ))
    });
    #[cfg(not(target_os = "linux"))]
    let app = app.theme(iced::Theme::Dark);
    FONTS.into_iter().fold(app, iced::Daemon::font).run()
}
