#![cfg_attr(windows, windows_subsystem = "windows")]

use iced::{Font, Theme};

use navify::{app::App, theme::FONTS};

#[cfg(target_os = "linux")]
const USAGE: &str = "\
Usage: navify [OPTION]

Options:
  -h, --help       Show this help text
  -V, --version    Show the version
      --install    Add the desktop entry and icons
      --uninstall  Remove the desktop entry and icons";

#[cfg(not(target_os = "linux"))]
const USAGE: &str = "\
Usage: navify [OPTION]

Options:
  -h, --help       Show this help text
  -V, --version    Show the version";

#[cfg(target_os = "linux")]
mod linux {
    use std::env;
    use std::ffi::OsStr;
    use std::io::{self, ErrorKind};
    use std::path::Path;
    use std::process::{Command, Stdio};

    use x11rb::connection::RequestConnection;

    const DESKTOP: &str = "applications/navify.desktop";
    const PNG: &str = "icons/hicolor/256x256/apps/navify.png";
    const SVG: &str = "icons/hicolor/scalable/apps/navify.svg";

    fn set(name: &str) -> bool {
        env::var_os(name).is_some_and(|value| !value.is_empty())
    }

    pub fn display() {
        let connects = || wayland_client::Connection::connect_to_env().is_ok();
        let wayland =
            set("WAYLAND_SOCKET") || (set("WAYLAND_DISPLAY") && (!set("DISPLAY") || connects()));
        if wayland && !(set("XCURSOR_THEME") && set("XCURSOR_SIZE")) {
            let bus = dbus::blocking::Connection::new_session();
            let read = bus.map(|bus| navify::power::cursor(&bus));
            for (name, value) in read.into_iter().flatten().filter(|(name, _)| !set(name)) {
                unsafe { env::set_var(name, value) };
            }
        }
        if wayland || !set("DISPLAY") {
            return;
        }
        unsafe { env::remove_var("WAYLAND_DISPLAY") };
        if !set("ICED_BACKEND")
            && !set("WGPU_BACKEND")
            && let Ok((conn, _)) = x11rb::connect(None)
            && let Ok(None) = conn.extension_information("DRI3")
        {
            unsafe { env::set_var("ICED_BACKEND", "tiny-skia") };
        }
    }

    fn refresh(data: &Path) {
        let run = |bin: &str, args: &[&OsStr]| {
            let _ = Command::new(bin)
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        };
        run(
            "update-desktop-database",
            &[data.join("applications").as_os_str()],
        );
        run(
            "gtk-update-icon-cache",
            &[
                OsStr::new("-f"),
                OsStr::new("-t"),
                data.join("icons/hicolor").as_os_str(),
            ],
        );
    }

    pub(super) fn desktop_entry(exe: &Path) -> String {
        let mut exe = exe.display().to_string();
        for special in ['\\', '"', '`', '$'] {
            exe = exe.replace(special, &format!("\\{special}"));
        }
        let exe = exe.replace('\\', r"\\").replace('%', "%%");
        include_str!("../assets/navify.desktop").replace("Exec=navify", &format!("Exec=\"{exe}\""))
    }

    pub(super) fn install_in(data: &Path, exe: &Path) -> io::Result<()> {
        let desktop = desktop_entry(exe);
        let svg = include_bytes!("../assets/navify.svg");
        for (rel, bytes) in [
            (PNG, navify::app::ICON),
            (SVG, &svg[..]),
            (DESKTOP, desktop.as_bytes()),
        ] {
            let path = data.join(rel);
            std::fs::create_dir_all(path.parent().expect("the path has a parent"))?;
            std::fs::write(&path, bytes)?;
            println!("{}", path.display());
        }
        refresh(data);
        Ok(())
    }

    pub(super) fn uninstall_in(data: &Path) -> io::Result<()> {
        for rel in [PNG, SVG, DESKTOP] {
            let path = data.join(rel);
            match std::fs::remove_file(&path) {
                Ok(()) => println!("{}", path.display()),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        refresh(data);
        Ok(())
    }

    pub fn run(action: fn() -> io::Result<()>, verb: &str) -> ! {
        let failed = action().inspect_err(|e| eprintln!("Cannot {verb} the desktop entry: {e}"));
        std::process::exit(failed.is_err() as i32);
    }

    pub fn install() -> io::Result<()> {
        let exe = env::var_os("APPIMAGE")
            .filter(|path| !path.is_empty())
            .map_or_else(env::current_exe, |path| Ok(path.into()))?;
        install_in(&navify::config::dir("data"), &exe)
    }

    pub fn uninstall() -> io::Result<()> {
        uninstall_in(&navify::config::dir("data"))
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
            println!("{USAGE}");
            return Ok(());
        }
        Some("-V" | "--version") => {
            println!("navify {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        Some("--install") => linux::run(linux::install, "install"),
        #[cfg(target_os = "linux")]
        Some("--uninstall") => linux::run(linux::uninstall, "remove"),
        Some(arg) if arg.starts_with("--") => {
            eprintln!("Unknown option: {arg}\n\n{USAGE}");
            std::process::exit(2);
        }
        _ => {}
    }
    unsafe { std::env::set_var("TOKIO_WORKER_THREADS", "2") };
    #[cfg(target_os = "linux")]
    linux::display();
    std::thread::spawn(navify::api::Session::client);
    std::thread::spawn(iced::advanced::graphics::text::font_system);
    let app = iced::daemon(App::boot, App::update, App::view)
        .subscription(App::subscription)
        .scale_factor(|a: &App, _| a.cfg.settings.zoom)
        .theme(|_: &App, _| Theme::Dark)
        .style(|_, _| iced::theme::Style {
            background_color: navify::theme::PANEL,
            text_color: iced::Color::WHITE,
        })
        .default_font(Font::with_name("Figtree"))
        .title(|a: &App, _| a.title());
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
