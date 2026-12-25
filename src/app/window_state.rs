use iced::Size;
use window::{Mode, set_mode};

use super::*;

const MIN_SIZE: Size = Size::new(800.0, 600.0);
const RESIZE_SETTLE_SECS: f32 = 0.18;

#[derive(Default)]
pub(super) struct Window {
    pub(super) id: Option<window::Id>,
    pub(super) stays: bool,
    pub(super) in_tray: bool,
    #[cfg(target_os = "linux")]
    pub(super) start_min: bool,
    pub(super) size: Option<(f32, f32)>,
    newest_size: Size,
    pub(super) scale: Option<f32>,
    pub(super) resizing: bool,
    resize_timer: Timer,
}

impl App {
    pub(super) fn open(&mut self, minimize: bool) -> Task<Message> {
        use window::raw_window_handle::RawWindowHandle;
        let png = ::image::load_from_memory(ICON).expect("the bundled icon is a PNG");
        let (width, height) = (png.width(), png.height());
        let icon = window::icon::from_rgba(png.into_rgba8().into_raw(), width, height);
        let settings = &self.cfg.settings;
        let size = Size::new(settings.window.0, settings.window.1).max(MIN_SIZE);
        let (id, open) = window::open(window::Settings {
            size: size * (1.0 / settings.zoom),
            min_size: Some(MIN_SIZE),
            exit_on_close_request: false,
            visible: !(minimize && (settings.tray || settings.min_tray)),
            icon: Some(icon.expect("the bundled icon has a valid size")),
            #[cfg(target_os = "linux")]
            platform_specific: window::settings::PlatformSpecific {
                application_id: "navify".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        self.window.id = Some(id);
        let scrolls = self.keep_scrolls();
        let handle = open.then(|id| {
            window::run(id, |w| match w.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => (h.hwnd.get(), true),
                Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) => (0, true),
                _ => (0, false),
            })
        });
        let opened = handle.map(move |handle| task(move |a| a.opened(id, handle, minimize)));
        opened.chain(scrolls)
    }

    fn opened(&mut self, id: window::Id, (hwnd, stays): (isize, bool), minimize: bool) -> Effect {
        self.window.stays = stays;
        if self.window.id != Some(id) {
            return None;
        }
        let spawned = self.tray.is_none();
        if spawned {
            match crate::tray::spawn(CH.0.clone()) {
                Ok((tray, host)) => (self.tray, self.tray_host) = (Some(tray), host),
                Err(e) => eprintln!("The tray icon is not available. {e}"),
            }
        }
        let media = self
            .media
            .is_none()
            .then(|| self.media_init(hwnd))
            .flatten();
        let settings = &self.cfg.settings;
        let want_tray = settings.tray || settings.min_tray;
        let max = (!minimize && settings.maximized).then(|| window::maximize(id, true));
        let minimize = minimize.then(|| {
            #[cfg(target_os = "linux")]
            if spawned && self.tray.is_some() && want_tray {
                (self.window.start_min, self.hidden) = (true, true);
                return None;
            }
            #[cfg(not(target_os = "linux"))]
            let _ = (spawned, want_tray);
            self.minimize_start(id)
        });
        batch![minimize.flatten(), media, max]
    }

    fn minimize_start(&mut self, id: window::Id) -> Effect {
        let settings = &self.cfg.settings;
        if self.tray_host && (settings.tray || settings.min_tray) {
            return self.hide();
        }
        self.hidden = true;
        Some(set_mode(id, Mode::Windowed).chain(window::minimize(id, true)))
    }

    pub(super) fn minimized(&mut self, id: window::Id) -> Effect {
        if self.window.id != Some(id) {
            return None;
        }
        self.hidden = true;
        let to_tray = self.cfg.settings.min_tray && self.tray_host;
        to_tray.then(|| self.hide()).flatten()
    }

    pub(super) fn window_event(&mut self, id: window::Id, event: window::Event) -> Effect {
        use window::Event as E;
        match event {
            E::Focused => self.hidden = false,
            E::Unfocused => {
                self.recording = None;
                (self.drag, self.queue_drag, self.seek_preview) = (None, None, None);
                DOWN.store(false, Relaxed);
                let check = later(0.3, Message::Noop).then(move |_| window::is_minimized(id));
                let hide = task(move |a| a.minimized(id));
                let m = move |on| either(on == Some(true), hide.clone(), Message::Noop);
                return Some(check.map(m));
            }
            E::CloseRequested => return self.close_window(),
            E::Opened { size, .. } => {
                let set = move |scale| act(move |a| a.window.scale = Some(scale));
                let scale = window::scale_factor(id).map(set);
                let resize = self.apply_resize(id, size, false);
                return batch![scale, resize];
            }
            E::Rescaled(scale) => self.window.scale = Some(scale),
            E::Resized(size) => {
                if self.window.newest_size == size && !self.window.resizing && !self.full {
                    return None;
                }
                return self.apply_resize(id, size, true);
            }
            _ => {}
        }
        None
    }

    fn apply_resize(&mut self, id: window::Id, size: Size, debounce: bool) -> Effect {
        self.window.newest_size = size;
        if size.width > 100.0 && size.height > 100.0 && !self.hidden {
            let zoom = self.cfg.settings.zoom;
            self.window.size = Some((size.width * zoom, size.height * zoom));
            for (_, view_height) in self.scrolls.values_mut() {
                *view_height = size.height - BARS;
            }
        }
        let check_full = self.full;
        let query = move || {
            let resize = move |maximized| {
                task(move |a| {
                    let newest = a.window.newest_size == size;
                    if !newest {
                        return None;
                    }
                    a.window.resizing = false;
                    a.resized(size.width, size.height, maximized)
                })
            };
            let max = window::is_maximized(id).map(resize);
            if !check_full {
                return max;
            }
            let left = |mode| {
                task(move |a| {
                    let windowed = mode != Mode::Fullscreen;
                    windowed.then(|| a.set_full(false)).flatten()
                })
            };
            window::mode(id).map(left).chain(max)
        };
        if !debounce {
            self.window.resizing = false;
            self.window.resize_timer = None;
            return Some(query());
        }
        self.window.resizing = true;
        let settle = later(RESIZE_SETTLE_SECS, Message::Noop).then(move |_| query());
        Some(stoppable(settle, &mut self.window.resize_timer))
    }

    pub(super) fn resized(&mut self, width: f32, height: f32, maximized: bool) -> Effect {
        if width <= 100.0 || height <= 100.0 {
            return None;
        }
        let zoom = self.cfg.settings.zoom;
        let size = (width * zoom, height * zoom);
        self.cfg.settings.maximized = either(self.full, self.cfg.settings.maximized, maximized);
        if self.full || maximized {
            self.window.size = Some(size);
        } else {
            (self.window.size, self.cfg.settings.window) = (None, size);
        }
        for (_, view_height) in self.scrolls.values_mut() {
            *view_height = height - BARS;
        }
        Some(self.load_near())
    }

    pub(super) fn hide(&mut self) -> Effect {
        let (id, full) = (self.window.id?, self.full);
        (self.hidden, self.full) = (true, false);
        (self.window.resizing, self.window.resize_timer) = (false, None);
        self.window.size.take_if(|_| full);
        (self.recording, self.hover, self.window.in_tray) = (None, None, true);
        let hide = match self.window.stays {
            true => set_mode(id, Mode::Hidden),
            false => window::close(id),
        };
        self.window.id.take_if(|_| !self.window.stays);
        let keep = move |maximized| {
            task(move |a| {
                a.cfg.settings.maximized = either(full, a.cfg.settings.maximized, maximized);
                a.persist()
            })
        };
        let hide = window::is_maximized(id).map(keep).chain(hide);
        let about = full.then(|| self.about());
        batch![Some(hide), self.keep_scrolls(), self.save(), about]
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn tray_host_changed(&mut self, on: bool) -> Effect {
        self.tray_host = on;
        if std::mem::take(&mut self.window.start_min)
            && let Some(id) = self.window.id
        {
            return self.minimize_start(id);
        }
        (!on && self.window.in_tray).then(|| self.show_window())
    }

    pub(super) fn show_window(&mut self) -> Task<Message> {
        (self.hidden, self.window.in_tray) = (false, false);
        #[cfg(target_os = "linux")]
        {
            self.window.start_min = false;
        }
        let Some(id) = self.window.id else {
            return self.open(false);
        };
        let max = self.cfg.settings.maximized;
        let max = max.then(|| window::maximize(id, true));
        Task::batch((self.window.stays && !self.full).then(|| set_mode(id, Mode::Windowed)))
            .chain(window::minimize(id, false))
            .chain(Task::batch(max))
            .chain(window::gain_focus(id))
    }

    pub(super) fn close_window(&mut self) -> Effect {
        match self.cfg.settings.tray && self.tray_host {
            true => self.hide(),
            false => self.quit(),
        }
    }

    pub(super) fn quit(&mut self) -> Effect {
        let save = self.save();
        let player = self.player.take();
        let audio = player.map(|p| Task::perform(p.shutdown(), |()| Message::Noop));
        self.media = None;
        let done = Task::batch(audio.into_iter().chain(save)).collect();
        let late = later(3.0, Message::Noop).then(|_| iced::exit());
        batch![done.then(|_| iced::exit()), late]
    }

    pub(super) fn save(&mut self) -> Effect {
        let queue = self.save_queue();
        let cache = self.pages.cache.clone();
        let pages = self.save_snapshot("data", 1, String::new(), || saved_pages(cache));
        let sync = self.cfg.settings.queue_sync && !self.queue.is_empty();
        let order = sync.then(|| {
            let queue_source = SavedQueue {
                hash: queue_hash(&self.queue),
                order: self.queue.shuffle.clone().unwrap_or_default(),
                page: self.source.page.clone(),
                name: self.source.name.clone(),
            };
            self.save_snapshot("order", 1, String::new(), || queue_source)
        });
        batch![queue, self.persist(), pages, order.flatten()]
    }

    pub fn set_full(&mut self, on: bool) -> Effect {
        if self.full == on {
            return None;
        }
        self.full = on;
        if on {
            self.selection.clear();
        }
        self.window.size.take_if(|_| !on);
        let mode = if on { Mode::Fullscreen } else { Mode::Windowed };
        let lists = (!on).then(|| Task::batch([self.keep_scrolls(), self.about()]));
        batch![self.window.id.map(|id| set_mode(id, mode)), lists]
    }
}
