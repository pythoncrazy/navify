use iced::Size;
use serde_json::value::to_raw_value;
use window::{Mode, set_mode};

use super::*;
use crate::config::Bound;

const MIN_SIZE: Size = Size::new(800.0, 600.0);
const RESIZE_SETTLE_SECS: f32 = 0.18;

#[derive(Default)]
pub(super) struct Window {
    pub(super) id: Option<window::Id>,
    pub(super) stays: bool,
    pub(super) focused: bool,
    pub(super) in_tray: bool,
    #[cfg(target_os = "linux")]
    pub(super) start_min: bool,
    pub(super) size: Option<(f32, f32)>,
    newest_size: Size,
    pub(super) scale: Option<f32>,
    pub(super) resizing: bool,
    resize_timer: Timer,
    full_seq: u64,
}

fn window_icon() -> Option<window::Icon> {
    #[cfg(target_os = "linux")]
    if ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .into_iter()
        .any(|v| std::env::var_os(v).is_some_and(|s| !s.is_empty()))
    {
        return None;
    }
    static WIN_ICON: OnceLock<window::Icon> = OnceLock::new();
    Some(
        WIN_ICON
            .get_or_init(|| {
                let png = ::image::load_from_memory(ICON).expect("the bundled icon is a PNG");
                let (w, h) = (png.width(), png.height());
                window::icon::from_rgba(png.into_rgba8().into_raw(), w, h)
                    .expect("the bundled icon has a valid size")
            })
            .clone(),
    )
}

impl App {
    fn hides_to_tray(&self) -> bool {
        self.cfg.settings.tray || self.cfg.settings.min_tray
    }

    pub(super) fn boot_window(&mut self) -> Effect {
        let min = self.cfg.settings.start_min;
        #[cfg(target_os = "linux")]
        {
            self.spawn_tray();
            let media = self.media_init(0);
            if min && self.hides_to_tray() && self.tray.is_some() {
                (self.window.start_min, self.hidden) = (true, true);
                return media;
            }
            batch![media, self.open(min)]
        }
        #[cfg(not(target_os = "linux"))]
        Some(self.open(min))
    }

    fn spawn_tray(&mut self) -> bool {
        let spawned = self.tray.is_none();
        if spawned {
            match crate::tray::spawn(CH.0.clone()) {
                Ok((tray, host)) => (self.tray, self.tray_host) = (Some(tray), host),
                Err(e) => eprintln!("The tray icon is not available. {e}"),
            }
        }
        spawned
    }

    pub(super) fn open(&mut self, minimize: bool) -> Task<Message> {
        use window::raw_window_handle::RawWindowHandle;
        let s = &self.cfg.settings;
        let fit = |v, min: f32| config::Settings::WINDOW.fit(v, min).max(min);
        let size = Size::new(
            fit(s.window.0, MIN_SIZE.width),
            fit(s.window.1, MIN_SIZE.height),
        );
        let hide_start =
            minimize && (self.tray_host || !cfg!(target_os = "linux")) && self.hides_to_tray();
        let (id, open) = window::open(window::Settings {
            size: size * (1.0 / s.zoom),
            min_size: Some(MIN_SIZE),
            maximized: !minimize && s.maximized,
            exit_on_close_request: false,
            visible: !hide_start,
            icon: window_icon(),
            #[cfg(target_os = "linux")]
            platform_specific: window::settings::PlatformSpecific {
                application_id: "navify".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        (self.window.id, self.window.focused) = (Some(id), false);
        let handle = open.then(|id| {
            window::run(id, |w| match w.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => (h.hwnd.get(), true),
                Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) => (0, true),
                _ => (0, false),
            })
        });
        handle
            .map(move |h| task(move |a| a.opened(id, h, minimize)))
            .chain(self.keep_scrolls())
    }

    fn opened(&mut self, id: window::Id, (hwnd, stays): (isize, bool), minimize: bool) -> Effect {
        (self.window.id == Some(id)).then_some(())?;
        self.window.stays = stays;
        let spawned = self.spawn_tray();
        let media =
            (!cfg!(target_os = "linux") && self.media.is_none()).then(|| self.media_init(hwnd));
        let min = minimize.then(|| {
            #[cfg(target_os = "linux")]
            if spawned && self.tray.is_some() && self.hides_to_tray() {
                (self.window.start_min, self.hidden) = (true, true);
                return None;
            }
            let _ = spawned;
            self.minimize_start(id)
        });
        batch![min.flatten(), media.flatten()]
    }

    fn minimize_start(&mut self, id: window::Id) -> Effect {
        if self.tray_host && self.hides_to_tray() {
            return self.hide();
        }
        (self.hidden, self.window.focused) = (true, false);
        Some(set_mode(id, Mode::Windowed).chain(window::minimize(id, true)))
    }

    pub(super) fn window_event(&mut self, id: window::Id, event: window::Event) -> Effect {
        use window::Event as E;
        match event {
            E::Focused => (self.hidden, self.window.focused) = (false, true),
            E::Unfocused => {
                self.window.focused = false;
                (self.recording, self.drag, self.queue_drag) = (None, None, None);
                (self.track_drag, self.seek_preview) = (None, None);
                DOWN.store(false, Relaxed);
                let stays = self.window.stays || !cfg!(target_os = "linux");
                if self.cfg.settings.min_tray && self.tray_host && stays {
                    let check = later(0.3, Message::Noop).then(move |_| window::is_minimized(id));
                    let hide = task(move |a| {
                        (a.window.id == Some(id)).then_some(())?;
                        a.hidden = true;
                        (a.cfg.settings.min_tray && a.tray_host).then(|| a.hide())?
                    });
                    return Some(
                        check.map(move |on| either(on == Some(true), hide.clone(), Message::Noop)),
                    );
                }
            }
            E::CloseRequested => return self.close_window(),
            E::Opened { size, .. } => {
                let scale = window::scale_factor(id).map(move |s| {
                    act(move |a| {
                        if a.window.id == Some(id) {
                            a.set_scale(s);
                        }
                    })
                });
                return batch![scale, self.apply_resize(id, size, false)];
            }
            E::Rescaled(scale) => self.set_scale(scale),
            E::Resized(size) => {
                let same = self.window.newest_size == size && !self.window.resizing && !self.full;
                return (!same).then(|| self.apply_resize(id, size, true))?;
            }
            _ => {}
        }
        None
    }

    fn set_scale(&mut self, scale: f32) {
        if scale.is_finite() {
            let scale = config::Settings::SCALE.fit(scale, 1.0);
            (self.window.scale, self.cfg.settings.scale) = (Some(scale), Some(scale));
        }
    }

    fn set_size(&mut self, w: f32, h: f32, max: Option<bool>) -> bool {
        let ok = w.is_finite() && h.is_finite() && w > 100.0 && h > 100.0;
        if !ok || max.is_none() && self.hidden {
            return false;
        }
        let s = &mut self.cfg.settings;
        let fit = |v| config::Settings::WINDOW.fit(v, *config::Settings::WINDOW.end());
        let size = (fit(w * s.zoom), fit(h * s.zoom));
        s.maximized = either(self.full, s.maximized, max.unwrap_or(s.maximized));
        match max == Some(false) && !self.full {
            true => (self.window.size, s.window) = (None, size),
            false => self.window.size = Some(size),
        }
        let view_h = (size.1 / s.zoom - BARS).max(0.0);
        self.scrolls.values_mut().for_each(|(_, v)| *v = view_h);
        true
    }

    pub(super) fn apply_resize(&mut self, id: window::Id, size: Size, debounce: bool) -> Effect {
        self.window.newest_size = size;
        self.set_size(size.width, size.height, None);
        let (full, full_seq) = (self.full, self.window.full_seq);
        let current = move |a: &App| a.window.id == Some(id) && a.window.newest_size == size;
        let query = move || {
            let max = window::is_maximized(id).then(move |max| {
                window::size(id).map(move |size| {
                    task(move |a| {
                        current(a).then_some(())?;
                        (a.window.resizing, a.window.newest_size) = (false, size);
                        let fits = a.set_size(size.width, size.height, Some(max));
                        fits.then(|| a.load_near())
                    })
                })
            });
            if !full {
                return max;
            }
            let left = move |m| {
                task(move |a| {
                    (current(a) && a.window.full_seq == full_seq && m != Mode::Fullscreen)
                        .then(|| a.set_full(false))?
                })
            };
            window::mode(id).map(left).chain(max)
        };
        (self.window.resizing, self.window.resize_timer) = (debounce, None);
        if !debounce {
            return Some(query());
        }
        let settle = later(RESIZE_SETTLE_SECS, Message::Noop).then(move |_| query());
        Some(stoppable(settle, &mut self.window.resize_timer))
    }

    pub(super) fn hide(&mut self) -> Effect {
        let (id, full, stays) = (self.window.id?, self.full, self.window.stays);
        let w = &mut self.window;
        (self.hidden, self.full, w.in_tray, w.focused) = (true, false, true, false);
        (w.resizing, w.resize_timer, self.recording, self.hover) = (false, None, None, None);
        w.size.take_if(|_| full);
        w.id.take_if(|_| !stays);
        self.covers.trim(COVER_IDLE_CAP);
        crate::api::trim();
        let hide = either(stays, set_mode(id, Mode::Hidden), window::close(id));
        let keep = move |max| {
            task(move |a| {
                (!full && max != a.cfg.settings.maximized).then(|| {
                    a.cfg.settings.maximized = max;
                    a.persist()
                })
            })
        };
        let hide = window::is_maximized(id).map(keep).chain(hide);
        batch![
            hide,
            self.keep_scrolls(),
            self.save(),
            full.then(|| self.about())
        ]
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn tray_host_changed(&mut self, on: bool) -> Effect {
        self.tray_host = on;
        if take(&mut self.window.start_min) {
            if let Some(id) = self.window.id {
                return self.minimize_start(id);
            }
            if on && self.hides_to_tray() {
                (self.hidden, self.window.in_tray) = (true, true);
                return None;
            }
            return Some(self.open(true));
        }
        (!on && self.window.in_tray).then(|| self.show_window())
    }

    pub(crate) fn show_window(&mut self) -> Task<Message> {
        let was_hidden = replace(&mut self.hidden, false);
        self.window.in_tray = false;
        #[cfg(target_os = "linux")]
        let was_start_min = take(&mut self.window.start_min);
        #[cfg(not(target_os = "linux"))]
        let was_start_min = false;
        let Some(id) = self.window.id else {
            return self.open(false);
        };
        if (was_hidden || !self.window.focused) && !self.window.stays && !self.full {
            return window::close(id).chain(self.open(false));
        }
        let max = (self.cfg.settings.maximized && !self.full).then(|| window::maximize(id, true));
        let show = (!self.full && (self.window.stays || was_start_min))
            .then(|| set_mode(id, Mode::Windowed));
        Task::batch(show)
            .chain(window::minimize(id, false))
            .chain(Task::batch(max))
            .chain(window::gain_focus(id))
    }

    pub(super) fn close_window(&mut self) -> Effect {
        let tray = self.cfg.settings.tray && self.tray_host;
        if tray { self.hide() } else { self.quit() }
    }

    pub(crate) fn quit(&mut self) -> Effect {
        let (save, player) = (self.save(), self.player.take());
        let audio = player.map(|p| Task::perform(p.shutdown(), |()| Message::Noop));
        self.media = None;
        let done = Task::batch(audio.into_iter().chain(save)).collect();
        let late = later(3.0, Message::Noop).then(|_| iced::exit());
        batch![done.then(|_| iced::exit()), late]
    }

    pub(super) fn save(&mut self) -> Effect {
        let boot: Cache = ["home", "lib"]
            .into_iter()
            .filter_map(|k| self.pages.cache.get(k).map(|v| (k.into(), v.clone())))
            .collect();
        let (queue, cache) = (self.save_queue(), self.pages.cache.clone());
        let fonts = cfg!(target_os = "linux").then(crate::theme::system_fonts_in_use);
        let boot = self.save_snapshot("boot", || {
            let mut pages = saved_pages(boot);
            pages.extend(fonts.map(|f| ("fonts".into(), to_raw_value(&f).expect("font paths"))));
            pages
        });
        let pages = self.save_snapshot("data", || saved_pages(cache));
        let sync = self.cfg.settings.queue_sync && !self.queue.is_empty();
        let order = sync.then(|| {
            let saved = SavedQueue {
                hash: queue_hash(&self.queue),
                order: self.queue.shuffle.clone().unwrap_or_default(),
                page: self.source.page.clone(),
                name: self.source.name.clone(),
            };
            self.save_snapshot("order", || saved)
        });
        batch![queue, self.persist(), boot, pages, order.flatten()]
    }

    pub fn set_full(&mut self, on: bool) -> Effect {
        (self.full != on).then_some(())?;
        self.full = on;
        if on {
            self.window.full_seq += 1;
            self.selection.clear();
            (self.hover, self.track_drag) = (None, None);
        }
        self.window.size.take_if(|_| !on);
        let mode = either(on, Mode::Fullscreen, Mode::Windowed);
        let lists = (!on).then(|| Task::batch([self.keep_scrolls(), self.about()]));
        batch![self.window.id.map(|id| set_mode(id, mode)), lists]
    }
}
