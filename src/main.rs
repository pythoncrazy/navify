#![cfg_attr(windows, windows_subsystem = "windows")]

use iced::{Font, Theme};

use navify::app::{App, Message};

#[cfg(target_os = "linux")]
mod linux {
    use std::env;

    use x11rb::connection::RequestConnection;

    pub fn display() {
        let set = |name| env::var_os(name).is_some_and(|value| !value.is_empty());
        if set("WAYLAND_SOCKET") || !set("DISPLAY") {
            return;
        }
        if set("WAYLAND_DISPLAY") {
            if wayland_client::Connection::connect_to_env().is_ok() {
                return;
            }
            unsafe { env::remove_var("WAYLAND_DISPLAY") };
        }
        let no_dri3 = || {
            x11rb::connect(None)
                .is_ok_and(|(conn, _)| matches!(conn.extension_information("DRI3"), Ok(None)))
        };
        if !set("ICED_BACKEND") && !set("WGPU_BACKEND") && no_dri3() {
            unsafe { env::set_var("ICED_BACKEND", "tiny-skia") };
        }
    }

    pub fn install() -> std::io::Result<()> {
        let data = navify::config::dir("data");
        let exe = env::var_os("APPIMAGE").map_or_else(env::current_exe, |path| Ok(path.into()))?;
        let exe = exe
            .display()
            .to_string()
            .replace('\\', r"\\")
            .replace('"', r#"\""#)
            .replace('`', r"\`")
            .replace('$', r"\$")
            .replace('\\', r"\\")
            .replace('%', "%%");
        let desktop = include_str!("../assets/navify.desktop")
            .replace("Exec=navify", &format!("Exec=\"{exe}\""));
        let svg = include_bytes!("../assets/navify.svg");
        for (path, bytes) in [
            ("icons/hicolor/256x256/apps/navify.png", navify::app::ICON),
            ("icons/hicolor/scalable/apps/navify.svg", &svg[..]),
            ("applications/navify.desktop", desktop.as_bytes()),
        ] {
            let path = data.join(path);
            std::fs::create_dir_all(path.parent().expect("the path has a parent"))?;
            std::fs::write(&path, bytes)?;
            println!("{}", path.display());
        }
        Ok(())
    }
}

fn view(app: &App, _: iced::window::Id) -> iced::Element<'_, Message> {
    app.view()
}

const FONTS: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/Figtree-Regular.ttf"),
    include_bytes!("../assets/fonts/Figtree-Medium.ttf"),
    include_bytes!("../assets/fonts/Figtree-Bold.ttf"),
    include_bytes!("../assets/fonts/Figtree-Black.ttf"),
    include_bytes!("../assets/fonts/lucide.ttf"),
    include_bytes!("../assets/fonts/phosphor-fill.ttf"),
];

fn main() -> iced::Result {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }
    let arg = std::env::args().nth(1);
    if matches!(arg.as_deref(), Some("-V" | "--version")) {
        println!("navify {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if arg.as_deref() == Some("--install") {
        let result = linux::install();
        let failed = result.inspect_err(|e| eprintln!("Cannot install the desktop entry: {e}"));
        std::process::exit(failed.is_err() as i32);
    }
    unsafe { std::env::set_var("TOKIO_WORKER_THREADS", "2") };
    #[cfg(target_os = "linux")]
    linux::display();
    std::thread::spawn(navify::api::Session::client);
    std::thread::spawn(iced::advanced::graphics::text::font_system);
    let app = iced::daemon(App::boot, App::update, view)
        .subscription(App::subscription)
        .scale_factor(|a: &App, _| a.scale())
        .theme(|_: &App, _| Theme::Dark)
        .style(|_, _| iced::theme::Style {
            background_color: navify::theme::PANEL,
            text_color: iced::Color::WHITE,
        })
        .default_font(Font::with_name("Figtree"))
        .title(|a: &App, _| a.title());
    FONTS
        .into_iter()
        .fold(app, |app, font| app.font(font))
        .run()
}
