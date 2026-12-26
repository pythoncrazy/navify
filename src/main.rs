#![cfg_attr(windows, windows_subsystem = "windows")]

use iced::Font;

use navify::{app::App, theme::FONTS};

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
    use std::io::{self, ErrorKind};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::{env, fs};

    const DESKTOP: &str = "applications/navify.desktop";
    const PNG: &str = "icons/hicolor/256x256/apps/navify.png";
    const SVG: &str = "icons/hicolor/scalable/apps/navify.svg";

    fn set(name: &str) -> bool {
        env::var_os(name).is_some_and(|value| !value.is_empty())
    }

    pub fn display() {
        let force_x11 = env::var("WINIT_UNIX_BACKEND").is_ok_and(|v| v.eq_ignore_ascii_case("x11"));
        if force_x11 {
            unsafe {
                env::remove_var("WAYLAND_DISPLAY");
                env::remove_var("WAYLAND_SOCKET");
            }
        }
        let ok = || wayland_client::Connection::connect_to_env().is_ok();
        let wayland = !force_x11
            && (set("WAYLAND_SOCKET") || set("WAYLAND_DISPLAY") && (!set("DISPLAY") || ok()));
        if wayland && !(set("XCURSOR_THEME") && set("XCURSOR_SIZE")) {
            let vars = dbus::blocking::Connection::new_session().map(|b| navify::power::cursor(&b));
            for (name, value) in vars.into_iter().flatten().filter(|(n, _)| !set(n)) {
                unsafe { env::set_var(name, value) };
            }
        }
        if !wayland && set("DISPLAY") {
            unsafe { env::remove_var("WAYLAND_DISPLAY") };
        }
        if !set("ICED_BACKEND") && !set("WGPU_BACKEND") {
            unsafe { env::set_var("ICED_BACKEND", "tiny-skia") };
        }
    }

    fn refresh(data: &Path) {
        let (apps, icons) = (data.join("applications"), data.join("icons/hicolor"));
        let icon = [OsStr::new("-f"), OsStr::new("-t"), icons.as_os_str()];
        for (bin, args) in [
            ("update-desktop-database", &[apps.as_os_str()][..]),
            ("gtk-update-icon-cache", &icon),
        ] {
            let mut cmd = Command::new(bin);
            cmd.args(args).stdout(Stdio::null()).stderr(Stdio::null());
            let _ = cmd.status();
        }
    }

    pub(super) fn desktop_entry(exe: &Path) -> String {
        let mut exe = exe.display().to_string();
        for c in ['\\', '"', '`', '$'] {
            exe = exe.replace(c, &format!("\\{c}"));
        }
        let exe = exe.replace('\\', r"\\").replace('%', "%%");
        include_str!("../assets/navify.desktop").replace("Exec=navify", &format!("Exec=\"{exe}\""))
    }

    pub(super) fn install_in(data: &Path, exe: &Path) -> io::Result<()> {
        let desktop = desktop_entry(exe);
        for (rel, bytes) in [
            (PNG, navify::app::ICON),
            (SVG, &include_bytes!("../assets/navify.svg")[..]),
            (DESKTOP, desktop.as_bytes()),
        ] {
            let path = data.join(rel);
            fs::create_dir_all(path.parent().expect("the path has a parent"))?;
            fs::write(&path, bytes)?;
            println!("{}", path.display());
        }
        refresh(data);
        Ok(())
    }

    pub(super) fn uninstall_in(data: &Path) -> io::Result<()> {
        for rel in [PNG, SVG, DESKTOP] {
            let path = data.join(rel);
            match fs::remove_file(&path) {
                Ok(()) => println!("{}", path.display()),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        refresh(data);
        Ok(())
    }

    pub fn run(install: bool) -> ! {
        let data = navify::config::dir("data");
        let res = if install {
            let app = env::var_os("APPIMAGE").filter(|p| !p.is_empty());
            app.map_or_else(env::current_exe, |p| Ok(p.into()))
                .and_then(|e| install_in(&data, &e))
        } else {
            uninstall_in(&data)
        };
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
    let info = match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => Some(format!("{USAGE}{LINUX_USAGE}")),
        Some("-V" | "--version") => Some(format!("navify {}", env!("CARGO_PKG_VERSION"))),
        #[cfg(target_os = "linux")]
        Some(arg @ ("--install" | "--uninstall")) => linux::run(arg == "--install"),
        Some(arg) if arg.starts_with("--") => {
            eprintln!("Unknown option: {arg}\n\n{USAGE}{LINUX_USAGE}");
            std::process::exit(2);
        }
        _ => None,
    };
    if let Some(info) = info {
        println!("{info}");
        return Ok(());
    }
    unsafe { std::env::set_var("TOKIO_WORKER_THREADS", "2") };
    #[cfg(target_os = "linux")]
    linux::display();
    std::thread::spawn(navify::api::Session::client);
    std::thread::spawn(iced::advanced::graphics::text::font_system);
    let app = iced::daemon(App::boot, App::update, App::view)
        .subscription(App::subscription)
        .scale_factor(|a: &App, _| a.cfg.settings.zoom)
        .style(|_, _| iced::theme::Style {
            background_color: navify::theme::PANEL,
            text_color: iced::Color::WHITE,
        })
        .default_font(Font::with_name("Figtree"))
        .title(|a: &App, _| a.title());
    #[cfg(target_os = "linux")]
    let app = app.theme(|a: &App, _| {
        a.dark_title.map(|dark| {
            if dark {
                iced::Theme::Dark
            } else {
                iced::Theme::Light
            }
        })
    });
    #[cfg(not(target_os = "linux"))]
    let app = app.theme(iced::Theme::Dark);
    FONTS.into_iter().fold(app, iced::Daemon::font).run()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::path::Path;

    use super::linux;

    #[test]
    fn desktop_entry_escapes_special_characters() {
        let entry = linux::desktop_entry(Path::new(r#"/opt/a "b" `c` $d \e 50%/navify"#));
        assert!(entry.contains(r#"Exec="/opt/a \\"b\\" \\`c\\` \\$d \\\\e 50%%/navify""#));
    }

    #[test]
    fn install_and_uninstall_desktop_files() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/tmp")
            .join(format!("navify-main-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let exe = Path::new("/opt/Navify/navify.AppImage");
        linux::install_in(&root, exe).expect("install");
        let files = [
            "icons/hicolor/256x256/apps/navify.png",
            "icons/hicolor/scalable/apps/navify.svg",
            "applications/navify.desktop",
        ];
        for rel in files {
            assert!(root.join(rel).is_file(), "missing {rel}");
        }
        let desktop = std::fs::read_to_string(root.join(files[2])).expect("read desktop");
        assert!(desktop.contains(r#"Exec="/opt/Navify/navify.AppImage""#));
        linux::uninstall_in(&root).expect("uninstall");
        for rel in files {
            assert!(!root.join(rel).exists(), "leftover {rel}");
        }
        linux::uninstall_in(&root).expect("repeat uninstall ignores missing files");
        let _ = std::fs::remove_dir_all(&root);
    }
}
