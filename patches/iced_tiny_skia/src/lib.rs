pub mod window;

mod engine;
mod layer;
mod raster;
mod text;

pub use iced_graphics as graphics;
pub use iced_graphics::core;

pub use graphics::Settings;
pub use layer::Layer;

use crate::core::renderer;
use crate::core::{Background, Color, Font, Pixels, Point, Rectangle, Size, Transformation};
use crate::graphics::text::{Editor, Paragraph};
use crate::graphics::{Text, Viewport, compositor};

#[derive(Debug)]
pub struct Renderer {
    font: Font,
    text_size: Pixels,
    layers: layer::Stack,
    text: crate::text::Pipeline,
    raster: crate::raster::Pipeline,
}

impl Renderer {
    pub fn new(font: Font, text_size: Pixels) -> Self {
        Self {
            font,
            text_size,
            layers: layer::Stack::new(),
            text: crate::text::Pipeline::default(),
            raster: crate::raster::Pipeline::default(),
        }
    }

    pub fn layers(&mut self) -> &[Layer] {
        self.layers.flush();
        self.layers.as_slice()
    }

    fn draw(
        &mut self,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        viewport: &Viewport,
        damage: &[Rectangle],
        bg: Color,
        fast: bool,
    ) -> bool {
        let sf = viewport.scale_factor();
        let scale = Transformation::scale(sf);
        self.layers.flush();

        let half = (pixels.width() * pixels.height()) as f32 / 2.0;
        let around = damage.iter().copied().reduce(|a, b| a.union(&b));
        let damage = if damage.iter().map(Rectangle::area).sum::<f32>() > half {
            around.as_slice()
        } else {
            damage
        };
        self.raster
            .trim_offscreen(self.layers.iter().flat_map(|l| &l.images), fast);
        let mut draft = false;
        for &dmg in damage {
            let hidden = self
                .layers
                .as_slice()
                .iter()
                .enumerate()
                .rev()
                .find_map(|(n, l)| {
                    let ok = dmg.is_within(&engine::round(l.bounds * sf));
                    ok.then(|| {
                        l.quads
                            .iter()
                            .rposition(|(q, c)| engine::covers(q, c, scale, dmg))
                    })
                    .flatten()
                    .map(|q| (n, q))
                });
            if hidden.is_none() {
                engine::paint_rect(pixels, dmg, engine::into_color(bg), false);
            }
            let (first_layer, first_quad) = hidden.unwrap_or_default();
            for (n, layer) in self.layers.iter().enumerate().skip(first_layer) {
                let Some(clip) = engine::round(layer.bounds * sf).intersection(&dmg) else {
                    continue;
                };
                let first = if n == first_layer { first_quad } else { 0 };
                for (q, c) in &layer.quads[first..] {
                    engine::draw_quad(q, c, scale, pixels, clip);
                }
                for img in &layer.images {
                    draft |= self.raster.draw(img, scale, pixels, clip, fast);
                }
                for txt in &layer.text {
                    self.text.draw(txt, scale, pixels, clip);
                }
            }
        }
        self.text.trim_cache();
        self.raster.trim_frame();
        draft
    }

    pub(crate) fn screenshot(&mut self, viewport: &Viewport, bg: Color) -> Vec<u8> {
        let s = viewport.physical_size();
        let Some(mut pixels) = tiny_skia::Pixmap::new(s.width, s.height) else {
            return Vec::new();
        };
        let whole = Rectangle::with_size(Size::new(s.width as f32, s.height as f32));
        let _ = self.draw(&mut pixels.as_mut(), viewport, &[whole], bg, false);
        let mut rgba = pixels.take();
        rgba.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
        rgba
    }
}

impl core::Renderer for Renderer {
    fn start_layer(&mut self, bounds: Rectangle) {
        self.layers.push_clip(bounds);
    }

    fn end_layer(&mut self) {
        self.layers.pop_clip();
    }

    fn start_transformation(&mut self, transformation: Transformation) {
        self.layers.push_transformation(transformation);
    }

    fn end_transformation(&mut self) {
        self.layers.pop_transformation();
    }

    fn fill_quad(&mut self, mut quad: renderer::Quad, background: impl Into<Background>) {
        let (layer, tf) = self.layers.current_mut();
        quad.bounds = quad.bounds * tf;
        layer.quads.push((quad, background.into()));
    }

    fn reset(&mut self, new_bounds: Rectangle) {
        self.layers.reset(new_bounds);
    }

    fn allocate_image(
        &mut self,
        handle: &core::image::Handle,
        callback: impl FnOnce(Result<core::image::Allocation, core::image::Error>) + Send + 'static,
    ) {
        callback(self.raster.load(handle));
    }
}

impl core::text::Renderer for Renderer {
    type Font = Font;
    type Paragraph = Paragraph;
    type Editor = Editor;

    const ICON_FONT: Font = Font::with_name("Iced-Icons");
    const CHECKMARK_ICON: char = '\u{f00c}';
    const ARROW_DOWN_ICON: char = '\u{e800}';
    const ICED_LOGO: char = '\u{e801}';
    const SCROLL_UP_ICON: char = '\u{e802}';
    const SCROLL_DOWN_ICON: char = '\u{e803}';
    const SCROLL_LEFT_ICON: char = '\u{e804}';
    const SCROLL_RIGHT_ICON: char = '\u{e805}';

    fn default_font(&self) -> Self::Font {
        self.font
    }

    fn default_size(&self) -> Pixels {
        self.text_size
    }

    fn fill_paragraph(
        &mut self,
        p: &Paragraph,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.text.push(Text::Paragraph {
            paragraph: p.downgrade(),
            position,
            color,
            clip_bounds,
            transformation,
        });
    }

    fn fill_editor(&mut self, e: &Editor, position: Point, color: Color, clip_bounds: Rectangle) {
        let (layer, transformation) = self.layers.current_mut();
        layer.text.push(Text::Editor {
            editor: e.downgrade(),
            position,
            color,
            clip_bounds,
            transformation,
        });
    }

    fn fill_text(&mut self, t: core::Text, pos: Point, color: Color, clip: Rectangle) {
        let (layer, tf) = self.layers.current_mut();
        let s = tf.scale_factor();
        layer.text.push(Text::Cached {
            content: t.content,
            bounds: Rectangle::new(pos, t.bounds) * tf,
            color,
            size: t.size * s,
            line_height: t.line_height.to_absolute(t.size) * s,
            font: t.font,
            align_x: t.align_x,
            align_y: t.align_y,
            shaping: t.shaping,
            clip_bounds: clip * tf,
        });
    }
}

impl core::image::Renderer for Renderer {
    type Handle = core::image::Handle;

    fn load_image(
        &self,
        handle: &Self::Handle,
    ) -> Result<core::image::Allocation, core::image::Error> {
        self.raster.load(handle)
    }

    fn measure_image(&self, handle: &Self::Handle) -> Option<Size<u32>> {
        self.raster.dimensions(handle).ok()
    }

    fn draw_image(&mut self, image: core::Image, bounds: Rectangle, clip_bounds: Rectangle) {
        let (layer, tf) = self.layers.current_mut();
        layer.images.push(graphics::Image::Raster {
            image: core::Image {
                border_radius: image.border_radius * tf.scale_factor(),
                ..image
            },
            bounds: bounds * tf,
            clip_bounds: clip_bounds * tf,
        });
    }
}

impl compositor::Default for Renderer {
    type Compositor = window::Compositor;
}

impl renderer::Headless for Renderer {
    async fn new(font: Font, size: Pixels, backend: Option<&str>) -> Option<Self> {
        backend
            .is_none_or(|b| matches!(b, "tiny-skia" | "tiny_skia"))
            .then(|| Self::new(font, size))
    }

    fn name(&self) -> String {
        "tiny-skia".to_owned()
    }

    fn screenshot(&mut self, size: Size<u32>, sf: f32, bg: Color) -> Vec<u8> {
        self.screenshot(&Viewport::with_physical_size(size, sf), bg)
    }
}
