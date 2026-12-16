use crate::core::{Color, Rectangle, Size};
use crate::engine::Area;
use crate::graphics::compositor::{self, Information};
use crate::graphics::damage;
use crate::graphics::error::{self, Error};
use crate::graphics::{self, Shell, Viewport};
use crate::{Layer, Renderer, Settings};

use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::sync::Arc;

pub struct Compositor {
    context: softbuffer::Context<Box<dyn compositor::Display>>,
    settings: Settings,
}

pub struct Surface {
    window: softbuffer::Surface<
        Box<dyn compositor::Display>,
        Box<dyn compositor::Window>,
    >,
    frames: VecDeque<Frame>,
    max_age: u8,
}

struct Frame {
    background_color: Color,
    scale: f32,
    layers: Arc<[Layer]>,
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
                    .expect("Create softbuffer context");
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
        Renderer::new(
            self.settings.default_font,
            self.settings.default_text_size,
        )
    }

    fn create_surface<W: compositor::Window + Clone>(
        &mut self,
        window: W,
        width: u32,
        height: u32,
    ) -> Self::Surface {
        let window =
            softbuffer::Surface::new(&self.context, Box::new(window) as _)
                .expect("Create softbuffer surface for window");

        let mut surface = Surface {
            window,
            frames: VecDeque::new(),
            max_age: 0,
        };

        if width > 0 && height > 0 {
            self.configure_surface(&mut surface, width, height);
        }

        surface
    }

    fn configure_surface(
        &mut self,
        surface: &mut Self::Surface,
        width: u32,
        height: u32,
    ) {
        surface
            .window
            .resize(
                NonZeroU32::new(width).expect("Non-zero width"),
                NonZeroU32::new(height).expect("Non-zero height"),
            )
            .expect("Resize surface");

        surface.frames.clear();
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

        let mut buffer = surface
            .window
            .buffer_mut()
            .map_err(|_| compositor::SurfaceError::Lost)?;

        let age = buffer.age();
        surface.max_age = surface.max_age.max(age);
        surface.frames.truncate(surface.max_age as usize);
        let scale = viewport.scale_factor();
        let last = age
            .checked_sub(1)
            .and_then(|n| surface.frames.get(n as usize))
            .filter(|frame| {
                frame.background_color == background_color
                    && frame.scale == scale
            })
            .map(|frame| &frame.layers);
        let bounds = Rectangle::with_size(viewport.logical_size());
        let current = renderer.layers();
        let damage = match last {
            Some(old) => damage::diff(
                old,
                current,
                |layer| vec![layer.bounds],
                Layer::damage,
            ),
            None => vec![bounds],
        };
        let layers = if damage.is_empty() {
            last.expect("previous frame").clone()
        } else {
            Arc::from(current)
        };
        surface.frames.push_front(Frame {
            background_color,
            scale,
            layers,
        });
        if !damage.is_empty() {
            let damage = damage
                .into_iter()
                .filter_map(|b| b.intersection(&bounds))
                .map(|b| Area::round_out(b * scale).rectangle());
            let damage =
                damage::group(damage.collect(), whole(physical_size));

            let mut frame = tiny_skia::PixmapMut::from_bytes(
                bytemuck::cast_slice_mut(&mut buffer),
                physical_size.width,
                physical_size.height,
            )
            .expect("valid frame dimensions");

            renderer.draw(&mut frame, viewport, &damage, background_color);
        }

        on_pre_present();
        buffer.present().map_err(|_| compositor::SurfaceError::Lost)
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

fn whole(size: Size<u32>) -> Rectangle {
    Rectangle::with_size(Size::new(size.width as f32, size.height as f32))
}

pub fn screenshot(
    renderer: &mut Renderer,
    viewport: &Viewport,
    background_color: Color,
) -> Vec<u8> {
    let size = viewport.physical_size();
    let mut pixels = tiny_skia::Pixmap::new(size.width, size.height)
        .expect("Create offscreen pixel map");
    renderer.draw(
        &mut pixels.as_mut(),
        viewport,
        &[whole(size)],
        background_color,
    );
    let mut rgba = pixels.take();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    rgba
}
