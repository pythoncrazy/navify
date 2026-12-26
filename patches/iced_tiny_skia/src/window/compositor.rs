use crate::core::{Color, Rectangle, Size};
use crate::engine::round_out;
use crate::graphics::compositor::{self, Information};
use crate::graphics::damage;
use crate::graphics::error::{self, Error};
use crate::graphics::{self, Shell, Viewport};
use crate::{Layer, Renderer, Settings};

use raw_window_handle::RawWindowHandle;
use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

const RESIZE_WINDOW: Duration = Duration::from_millis(250);
const FAST_WINDOW: Duration = Duration::from_millis(140);

#[derive(Default)]
pub(crate) struct ResizeState {
    last: Option<Instant>,
    until: Option<Instant>,
    draft: bool,
}

impl ResizeState {
    pub(crate) fn on_resize(&mut self, now: Instant) {
        let live = self
            .last
            .is_some_and(|at| now.saturating_duration_since(at) < RESIZE_WINDOW);
        self.until = live.then(|| now + FAST_WINDOW);
        self.last = Some(now);
    }

    pub(crate) fn begin_present(&mut self, now: Instant) -> (bool, bool) {
        if self.until.is_some_and(|until| now < until) {
            return (true, false);
        }
        self.until = None;
        (false, std::mem::take(&mut self.draft))
    }

    pub(crate) fn mark_draft(&mut self) {
        self.draft = true;
    }
}

pub struct Compositor {
    context: softbuffer::Context<Box<dyn compositor::Display>>,
    settings: Settings,
}

pub struct Surface {
    window: Option<softbuffer::Surface<Box<dyn compositor::Display>, Box<dyn compositor::Window>>>,
    frames: VecDeque<(Color, f32, Arc<[Layer]>)>,
    max_age: u8,
    x11: bool,
    wayland: bool,
    size: (u32, u32),
    resize: ResizeState,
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
        match backend {
            None | Some("tiny-skia") | Some("tiny_skia") => {
                let context = softbuffer::Context::new(Box::new(display) as _)
                    .map_err(|e| Error::BackendError(e.to_string()))?;
                Ok(Self { context, settings })
            }
            Some(backend) => Err(Error::GraphicsAdapterNotFound {
                backend: "tiny-skia",
                reason: error::Reason::DidNotMatch {
                    preferred_backend: backend.to_owned(),
                },
            }),
        }
    }

    fn create_renderer(&self) -> Self::Renderer {
        Renderer::new(self.settings.default_font, self.settings.default_text_size)
    }

    fn create_surface<W: compositor::Window + Clone>(
        &mut self,
        window: W,
        width: u32,
        height: u32,
    ) -> Self::Surface {
        let (x11, wayland) = window
            .window_handle()
            .map(|handle| {
                let raw = handle.as_raw();
                (
                    matches!(raw, RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)),
                    matches!(raw, RawWindowHandle::Wayland(_)),
                )
            })
            .unwrap_or((false, false));
        let window = softbuffer::Surface::new(&self.context, Box::new(window) as _).ok();

        let mut surface = Surface {
            window,
            frames: VecDeque::new(),
            max_age: 0,
            x11,
            wayland,
            size: (0, 0),
            resize: ResizeState::default(),
        };

        if width > 0 && height > 0 {
            self.configure_surface(&mut surface, width, height);
        }

        surface
    }

    fn configure_surface(&mut self, surface: &mut Self::Surface, width: u32, height: u32) {
        let (Some(w), Some(h)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else {
            surface.size = (0, 0);
            surface.frames.clear();
            return;
        };
        if surface.size == (width, height) {
            return;
        }
        surface.resize.on_resize(Instant::now());
        surface.frames.clear();
        let Some(window) = &mut surface.window else {
            surface.size = (0, 0);
            return;
        };
        surface.size = if window.resize(w, h).is_ok() {
            (width, height)
        } else {
            (0, 0)
        };
    }

    fn information(&self) -> Information {
        Information {
            adapter: String::from("CPU"),
            backend: String::from("tiny-skia"),
        }
    }

    fn present(
        &mut self,
        renderer: &mut Self::Renderer,
        surface: &mut Self::Surface,
        viewport: &Viewport,
        background_color: Color,
        on_pre_present: impl FnOnce(),
    ) -> Result<(), compositor::SurfaceError> {
        let physical_size = viewport.physical_size();
        if physical_size.width == 0 || physical_size.height == 0 {
            return Ok(());
        }

        let (fast, invalidate) = surface.resize.begin_present(Instant::now());
        if invalidate {
            surface.frames.clear();
        }

        let Some(window) = &mut surface.window else {
            surface.size = (0, 0);
            surface.frames.clear();
            return Err(compositor::SurfaceError::Lost);
        };
        if surface.size != (physical_size.width, physical_size.height) {
            surface.frames.clear();
            return Err(compositor::SurfaceError::Outdated);
        }
        let mut buffer = match window.buffer_mut() {
            Ok(buffer) => buffer,
            Err(_) => {
                surface.size = (0, 0);
                surface.frames.clear();
                return Err(compositor::SurfaceError::Lost);
            }
        };
        if (buffer.width().get(), buffer.height().get())
            != (physical_size.width, physical_size.height)
        {
            surface.size = (0, 0);
            surface.frames.clear();
            return Err(compositor::SurfaceError::Outdated);
        }

        let age = buffer.age();
        surface.max_age = surface.max_age.max(age);
        surface.frames.truncate(surface.max_age as usize);
        let scale = viewport.scale_factor();
        let last = age
            .checked_sub(1)
            .and_then(|n| surface.frames.get(n as usize))
            .filter(|(color, s, _)| *color == background_color && *s == scale)
            .map(|(_, _, layers)| layers);
        let bounds = Rectangle::with_size(viewport.logical_size());
        let current = renderer.layers();
        let changed = |old: &Arc<[Layer]>| Layer::changes(old, current);
        let damage = last.map_or_else(|| vec![(bounds, current.len())], |old| changed(old));
        let physical = |damage: Vec<(Rectangle, usize)>| {
            let damage = damage.into_iter().filter_map(|(area, above)| {
                Layer::hidden(round_out(area * scale), &current[above..], scale)
            });
            damage::group(damage.collect(), whole(physical_size))
        };
        let draw_damage = if damage.is_empty() {
            Vec::new()
        } else {
            physical(damage)
        };
        let rects = if surface.x11 {
            None
        } else {
            let shown = match surface.frames.front() {
                _ if age == 1 => draw_damage.clone(),
                Some((color, s, old)) if *color == background_color && *s == scale => {
                    physical(changed(old))
                }
                _ => physical(vec![(bounds, current.len())]),
            };
            damage_rects(&shown, physical_size)
        };
        let layers = match last.filter(|_| draw_damage.is_empty()) {
            Some(last) => last.clone(),
            None => Arc::from(current),
        };
        if !draw_damage.is_empty() {
            let Some(mut frame) = tiny_skia::PixmapMut::from_bytes(
                bytemuck::cast_slice_mut(&mut buffer),
                physical_size.width,
                physical_size.height,
            ) else {
                surface.size = (0, 0);
                surface.frames.clear();
                return Err(compositor::SurfaceError::Outdated);
            };

            if renderer.draw(&mut frame, viewport, &draw_damage, background_color, fast) {
                surface.resize.mark_draft();
            }
        }
        surface.frames.push_front((background_color, scale, layers));

        if !surface.wayland {
            on_pre_present();
        }
        let shown = match rects.as_deref() {
            Some(rects) => buffer.present_with_damage(rects),
            None => buffer.present(),
        };
        if shown.is_err() {
            surface.size = (0, 0);
            surface.frames.clear();
            return Err(compositor::SurfaceError::Lost);
        }
        Ok(())
    }

    fn screenshot(
        &mut self,
        renderer: &mut Self::Renderer,
        viewport: &Viewport,
        background_color: Color,
    ) -> Vec<u8> {
        screenshot(renderer, viewport, background_color)
    }
}

pub(crate) fn damage_rects(shown: &[Rectangle], size: Size<u32>) -> Option<Vec<softbuffer::Rect>> {
    let max_w = f64::from(i32::try_from(size.width).ok()?);
    let max_h = f64::from(i32::try_from(size.height).ok()?);
    let mut rects = Vec::with_capacity(shown.len());
    for r in shown {
        if !(r.x.is_finite()
            && r.y.is_finite()
            && r.width.is_finite()
            && r.height.is_finite()
            && r.width >= 0.0
            && r.height >= 0.0)
        {
            return None;
        }
        let x0 = f64::from(r.x).floor().clamp(0.0, max_w) as u32;
        let y0 = f64::from(r.y).floor().clamp(0.0, max_h) as u32;
        let x1 = (f64::from(r.x) + f64::from(r.width)).ceil().clamp(0.0, max_w) as u32;
        let y1 = (f64::from(r.y) + f64::from(r.height)).ceil().clamp(0.0, max_h) as u32;
        let (Some(width), Some(height)) = (
            NonZeroU32::new(x1.saturating_sub(x0)),
            NonZeroU32::new(y1.saturating_sub(y0)),
        ) else {
            continue;
        };
        if i32::try_from(x0).is_err()
            || i32::try_from(y0).is_err()
            || i32::try_from(width.get()).is_err()
            || i32::try_from(height.get()).is_err()
        {
            return None;
        }
        rects.push(softbuffer::Rect {
            x: x0,
            y: y0,
            width,
            height,
        });
    }
    Some(rects)
}

fn whole(size: Size<u32>) -> Rectangle {
    Rectangle::with_size(Size::new(size.width as f32, size.height as f32))
}

pub fn screenshot(
    renderer: &mut Renderer,
    viewport: &Viewport,
    background_color: Color,
) -> Vec<u8> {
    let size = viewport.physical_size();
    let Some(mut pixels) = tiny_skia::Pixmap::new(size.width, size.height) else {
        return Vec::new();
    };
    let _ = renderer.draw(
        &mut pixels.as_mut(),
        viewport,
        &[whole(size)],
        background_color,
        false,
    );
    let mut rgba = pixels.take();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    rgba
}
