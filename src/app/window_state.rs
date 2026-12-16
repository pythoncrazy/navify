use iced::Size;
use window::{Mode, set_mode};

use super::*;

const MIN_SIZE: Size = Size::new(800.0, 600.0);

#[derive(Default)]
pub(super) struct Window {
    pub(super) id: Option<window::Id>,
    maximized: bool,
    pub(super) full_size: Option<(f32, f32)>,
}

impl App {
    pub(super) fn open(&mut self, minimize: bool) -> Task<Message> {
        use window::raw_window_handle::RawWindowHandle;
        let png = ::image::load_from_memory(ICON).expect("the bundled icon is a PNG");
        let (width, height) = (png.width(), png.height());
        let icon = window::icon::from_rgba(png.into_rgba8().into_raw(), width, height);
        let st = &self.cfg.settings;
        let size = Size::new(st.window.0, st.window.1).max(MIN_SIZE);
        let (id, open) = window::open(window::Settings {
            size: size * (1.0 / self.scale()),
            min_size: Some(MIN_SIZE),
            exit_on_close_request: false,
            visible: !(minimize && (st.tray || st.min_tray)),
            icon: Some(icon.expect("the bundled icon has a valid size")),
            #[cfg(target_os = "linux")]
            platform_specific: window::settings::PlatformSpecific {
                application_id: "navify".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        self.window.id = Some(id);
        let scrolls = [self.at.get(), self.lib_scroll.0, self.queue_y];
        open.then(|id| {
            window::run(id, |w| match w.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
                _ => 0,
            })
        })
        .map(move |hwnd| task(move |a| a.opened(id, hwnd, minimize, scrolls)))
    }

    fn opened(
        &mut self,
        id: window::Id,
        hwnd: isize,
        minimize: bool,
        scrolls: [f32; 3],
    ) -> Task<Message> {
        if self.window.id != Some(id) {
            return Task::none();
        }
        if self.tray.is_none() {
            match crate::tray::spawn(CH.0.clone()) {
                Ok((tray, host)) => (self.tray, self.tray_host) = (Some(tray), host),
                Err(e) => eprintln!("The tray icon is not available. {e}"),
            }
        }
        let lists = [crate::view::SCROLL, "library", "queue"].into_iter();
        let lists = lists.zip(scrolls);
        let scroll = lists.map(|(list, y)| op::scroll_to(list, AbsoluteOffset { x: 0.0, y }));
        let scroll = Task::batch(scroll);
        let media = self.media.is_none().then(|| self.media_init(hwnd));
        let st = &self.cfg.settings;
        let to_tray = self.tray_host && (st.tray || st.min_tray);
        let minimize = minimize.then(|| {
            if to_tray {
                return self.hide();
            }
            self.hidden = true;
            set_mode(id, Mode::Windowed).chain(window::minimize(id, true))
        });
        let maximize = self.window.maximized.then(|| window::maximize(id, true));
        let tasks = [Some(scroll), minimize, media, maximize];
        Task::batch(tasks.into_iter().flatten())
    }

    pub(super) fn window_event(&mut self, id: window::Id, event: window::Event) -> Task<Message> {
        use window::Event as E;
        if self.window.id != Some(id) {
            return Task::none();
        }
        match event {
            E::Focused => self.hidden = false,
            E::Unfocused => {
                self.recording = None;
                (self.drag, self.qmove, self.seek_preview) = (None, None, None);
                DOWN.store(false, Relaxed);
                MODS.store(0, Relaxed);
                return later(0.3, Message::Noop)
                    .then(move |_| window::is_minimized(id))
                    .map(move |minimized| match minimized {
                        Some(true) => Message::Minimized(id),
                        _ => Message::Noop,
                    });
            }
            E::CloseRequested => return self.handle(Message::CloseWindow),
            E::Opened { size, .. } | E::Resized(size) => {
                return self.handle(Message::Resize(size.width, size.height));
            }
            _ => {}
        }
        Task::none()
    }

    pub(super) fn minimized(&mut self, id: window::Id) -> Task<Message> {
        if self.window.id != Some(id) {
            return Task::none();
        }
        self.hidden = true;
        match self.cfg.settings.min_tray && self.tray_host {
            true => self.hide(),
            false => Task::none(),
        }
    }

    pub(super) fn resized(&mut self, width: f32, height: f32) -> Task<Message> {
        if width <= 100.0 || height <= 100.0 {
            return Task::none();
        }
        let size = (width * self.scale(), height * self.scale());
        if self.full {
            self.window.full_size = Some(size);
        } else {
            self.cfg.settings.window = size;
        }
        for (_, view_height) in self.scrolls.values_mut() {
            *view_height = height - BARS;
        }
        self.disc_load()
    }

    fn hide(&mut self) -> Task<Message> {
        let Some(id) = self.window.id else {
            return Task::none();
        };
        (self.hidden, self.full, self.window.full_size) = (true, false, None);
        (self.recording, self.hover) = (None, None);
        let hide = if cfg!(windows) {
            set_mode(id, Mode::Hidden)
        } else {
            self.window.id = None;
            window::is_maximized(id).then(move |maximized| {
                Task::done(act(move |a| a.window.maximized = maximized)).chain(window::close(id))
            })
        };
        Task::batch([hide, self.save()])
    }

    pub(super) fn show_window(&mut self) -> Task<Message> {
        self.hidden = false;
        let Some(id) = self.window.id else {
            return self.open(false);
        };
        let show = cfg!(windows) && !self.full;
        Task::batch(show.then(|| set_mode(id, Mode::Windowed)))
            .chain(window::minimize(id, false))
            .chain(window::gain_focus(id))
    }

    pub(super) fn close_window(&mut self) -> Task<Message> {
        match self.cfg.settings.tray && self.tray_host {
            true => self.hide(),
            false => self.quit(),
        }
    }

    pub(super) fn quit(&mut self) -> Task<Message> {
        let save = self.save();
        let player = self.player.take();
        let audio = player.map(|p| Task::perform(p.shutdown(), |()| Message::Noop));
        self.media = None;
        let done = Task::batch(audio.into_iter().chain([save])).collect();
        let late = later(3.0, Message::Noop).then(|_| iced::exit());
        Task::batch([done.then(|_| iced::exit()), late])
    }

    fn save(&mut self) -> Task<Message> {
        let queue = self.save_queue();
        Task::batch([queue, self.persist(), self.save_pages()])
    }

    pub fn set_full(&mut self, on: bool) -> Task<Message> {
        self.full = on;
        self.window.full_size.take_if(|_| !on);
        let mode = if on { Mode::Fullscreen } else { Mode::Windowed };
        Task::batch(self.window.id.map(|id| set_mode(id, mode)))
    }
}
