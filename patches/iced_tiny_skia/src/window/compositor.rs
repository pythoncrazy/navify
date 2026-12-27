use crate::core::{Color, Rectangle, Size};
use crate::engine::{finite_rect, round_out};
use crate::graphics::compositor::{self, Information, SurfaceError};
use crate::graphics::error::{self, Error};
use crate::graphics::{self, Shell, Viewport, damage};
use crate::{Layer, Renderer, Settings};

use raw_window_handle::RawWindowHandle;
use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

const RESIZE_WINDOW: Duration = Duration::from_millis(250);
const FAST_WINDOW: Duration = Duration::from_millis(140);

pub struct Compositor {
    context: softbuffer::Context<Box<dyn compositor::Display>>,
    settings: Settings,
}

#[derive(Default)]
pub struct Surface {
    window: Option<softbuffer::Surface<Box<dyn compositor::Display>, Box<dyn compositor::Window>>>,
    frames: VecDeque<(Color, f32, Arc<[Layer]>)>,
    max_age: u8,
    x11: bool,
    wayland: bool,
    size: (u32, u32),
    last_resize: Option<Instant>,
    fast_until: Option<Instant>,
    draft: bool,
}

impl Surface {
    fn reset(&mut self) {
        self.size = (0, 0);
        self.frames.clear();
    }

    fn fail(&mut self, error: SurfaceError) -> Result<(), SurfaceError> {
        self.reset();
        Err(error)
    }
}

impl crate::graphics::Compositor for Compositor {
    type Renderer = Renderer;
    type Surface = Surface;

    async fn with_backend(
        settings: graphics::Settings,
        display: impl compositor::Display,
        _compatible_window: impl compositor::Window,
        _shell: Shell,
        backend: Option<&str>,
    ) -> Result<Self, Error> {
        if let Some(b) = backend.filter(|b| !matches!(*b, "tiny-skia" | "tiny_skia")) {
            return Err(Error::GraphicsAdapterNotFound {
                backend: "tiny-skia",
                reason: error::Reason::DidNotMatch {
                    preferred_backend: b.to_owned(),
                },
            });
        }
        let context = softbuffer::Context::new(Box::new(display) as _)
            .map_err(|e| Error::BackendError(e.to_string()))?;
        Ok(Self { context, settings })
    }

    fn create_renderer(&self) -> Self::Renderer {
        Renderer::new(self.settings.default_font, self.settings.default_text_size)
    }

    fn create_surface<W: compositor::Window + Clone>(
        &mut self,
        w: W,
        width: u32,
        height: u32,
    ) -> Surface {
        let raw = w.window_handle().ok().map(|h| h.as_raw());
        let mut s = Surface {
            x11: matches!(
                raw,
                Some(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))
            ),
            wayland: matches!(raw, Some(RawWindowHandle::Wayland(_))),
            window: softbuffer::Surface::new(&self.context, Box::new(w) as _).ok(),
            ..Default::default()
        };
        if width > 0 && height > 0 {
            self.configure_surface(&mut s, width, height);
        }
        s
    }

    fn configure_surface(&mut self, s: &mut Surface, width: u32, height: u32) {
        let (Some(w), Some(h)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else {
            return s.reset();
        };
        if s.size == (width, height) {
            return;
        }
        let now = Instant::now();
        s.fast_until = s
            .last_resize
            .is_some_and(|at| now.saturating_duration_since(at) < RESIZE_WINDOW)
            .then(|| now + FAST_WINDOW);
        s.last_resize = Some(now);
        s.reset();
        if let Some(window) = &mut s.window
            && window.resize(w, h).is_ok()
        {
            s.size = (width, height);
        }
    }

    fn information(&self) -> Information {
        Information {
            adapter: String::from("CPU"),
            backend: String::from("tiny-skia"),
        }
    }

    fn present(
        &mut self,
        renderer: &mut Renderer,
        s: &mut Surface,
        viewport: &Viewport,
        bg: Color,
        on_pre_present: impl FnOnce(),
    ) -> Result<(), SurfaceError> {
        let phys = viewport.physical_size();
        let size = (phys.width, phys.height);
        if size.0 == 0 || size.1 == 0 {
            return Ok(());
        }
        let fast = s.fast_until.is_some_and(|until| Instant::now() < until);
        if !fast {
            s.fast_until = None;
            if std::mem::take(&mut s.draft) {
                s.frames.clear();
            }
        }
        if s.window.is_none() {
            return s.fail(SurfaceError::Lost);
        }
        if s.size != size {
            s.frames.clear();
            return Err(SurfaceError::Outdated);
        }
        let scale = viewport.scale_factor();
        let bounds = Rectangle::with_size(viewport.logical_size());
        let whole = Rectangle::with_size(Size::new(size.0 as f32, size.1 as f32));
        let cur = renderer.layers();
        let frame_dmg = |frames: &VecDeque<(Color, f32, Arc<[Layer]>)>, n: usize| {
            let old = frames
                .get(n)
                .filter(|(c, sc, _)| *c == bg && *sc == scale)
                .map(|(.., ls)| ls);
            let dmg = old.map_or_else(|| vec![(bounds, cur.len())], |o| Layer::changes(o, cur));
            let dmg = dmg
                .into_iter()
                .filter_map(|(a, above)| Layer::hidden(round_out(a * scale), &cur[above..], scale));
            (old.cloned(), damage::group(dmg.collect(), whole))
        };
        let shown_dmg = (!s.x11).then(|| frame_dmg(&s.frames, 0));
        if s.wayland && shown_dmg.as_ref().is_some_and(|(_, d)| d.is_empty()) {
            return Ok(());
        }
        let window = s.window.as_mut().expect("window checked");
        let Ok(mut buffer) = window.buffer_mut() else {
            return s.fail(SurfaceError::Lost);
        };
        if (buffer.width().get(), buffer.height().get()) != size {
            drop(buffer);
            return s.fail(SurfaceError::Outdated);
        }

        let age = buffer.age();
        s.max_age = s.max_age.max(age);
        s.frames.truncate(s.max_age as usize);
        let rects = shown_dmg
            .as_ref()
            .and_then(|(_, dmg)| damage_rects(dmg, phys));
        let (last, draw_dmg) = match (age, shown_dmg) {
            (1, Some(shown)) => shown,
            _ => frame_dmg(
                &s.frames,
                age.checked_sub(1).map_or(usize::MAX, usize::from),
            ),
        };
        let layers = last
            .filter(|_| draw_dmg.is_empty())
            .unwrap_or_else(|| Arc::from(cur));
        if !draw_dmg.is_empty() {
            let bytes = bytemuck::cast_slice_mut(&mut buffer);
            let Some(mut frame) = tiny_skia::PixmapMut::from_bytes(bytes, size.0, size.1) else {
                drop(buffer);
                return s.fail(SurfaceError::Outdated);
            };
            s.draft |= renderer.draw(&mut frame, viewport, &draw_dmg, bg, fast);
        }
        s.frames.push_front((bg, scale, layers));

        if !s.wayland {
            on_pre_present();
        }
        let shown = match rects.as_deref() {
            Some(r) => buffer.present_with_damage(r),
            None => buffer.present(),
        };
        shown.or_else(|_| s.fail(SurfaceError::Lost))
    }

    fn screenshot(&mut self, r: &mut Renderer, vp: &Viewport, bg: Color) -> Vec<u8> {
        r.screenshot(vp, bg)
    }
}

fn damage_rects(shown: &[Rectangle], size: Size<u32>) -> Option<Vec<softbuffer::Rect>> {
    let mw = f64::from(i32::try_from(size.width).ok()?);
    let mh = f64::from(i32::try_from(size.height).ok()?);
    let span = |a: f32, len: f32, hi: f64| {
        let a = f64::from(a);
        let p = a.floor().clamp(0.0, hi) as u32;
        let q = (a + f64::from(len)).ceil().clamp(0.0, hi) as u32;
        NonZeroU32::new(q.saturating_sub(p)).map(|d| (p, d))
    };
    let mut rects = Vec::with_capacity(shown.len());
    for &r in shown {
        if !finite_rect(r) || r.width < 0.0 || r.height < 0.0 {
            return None;
        }
        if let (Some((x, width)), Some((y, height))) =
            (span(r.x, r.width, mw), span(r.y, r.height, mh))
        {
            rects.push(softbuffer::Rect {
                x,
                y,
                width,
                height,
            });
        }
    }
    Some(rects)
}
