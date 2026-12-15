use crate::core::{Color, Point, Rectangle, Size};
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
    layer_stack: VecDeque<(Color, f32, Arc<[Layer]>)>,
    max_age: u8,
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
            layer_stack: VecDeque::new(),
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

        surface.layer_stack.clear();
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
        surface.layer_stack.truncate(surface.max_age as usize);
        let scale = viewport.scale_factor();
        let last = age
            .checked_sub(1)
            .and_then(|n| surface.layer_stack.get(n as usize))
            .filter(|(color, s, _)| *color == background_color && *s == scale)
            .map(|(_, _, layers)| layers);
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
        surface
            .layer_stack
            .push_front((background_color, scale, layers));
        if !damage.is_empty() {
            let size = physical_size;
            let size = Size::new(size.width as f32, size.height as f32);
            let damage = damage
                .into_iter()
                .filter_map(|b| b.intersection(&bounds))
                .map(|b| {
                    let [x0, y0, x1, y1] =
                        crate::engine::round_out(b * scale).map(|v| v as f32);
                    Rectangle::new(
                        Point::new(x0, y0),
                        Size::new(x1 - x0, y1 - y0),
                    )
                });
            let damage =
                damage::group(damage.collect(), Rectangle::with_size(size));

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
        &[Rectangle::with_size(Size::new(
            size.width as f32,
            size.height as f32,
        ))],
        background_color,
    );
    let mut rgba = pixels.take();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    rgba
}
