use crate::core::alignment;
use crate::core::text::Alignment;
use crate::core::{Color, Point, Rectangle, Size, Transformation};
use crate::engine::{Area, meet, touches};
use crate::graphics::text::{Text, cache, cosmic_text, font_system};
use rustc_hash::FxHashMap;

#[derive(Debug, Default)]
pub struct Pipeline {
    glyph_cache: GlyphCache,
    cache: cache::Cache,
}

// The area that the text can paint. Glyphs can go out of the layout bounds
// by one line. The damage and the clip use the same area, so a partial
// redraw removes and paints the full glyphs.
pub(crate) fn ink(text: &Text) -> Option<Rectangle> {
    let (bounds, clip, transformation) = match text {
        Text::Paragraph {
            paragraph,
            position,
            clip_bounds,
            transformation,
            ..
        } => (
            Rectangle::new(*position, paragraph.min_bounds),
            clip_bounds,
            *transformation,
        ),
        Text::Editor {
            editor,
            position,
            clip_bounds,
            transformation,
            ..
        } => (
            Rectangle::new(*position, editor.bounds),
            clip_bounds,
            *transformation,
        ),
        Text::Cached {
            bounds,
            align_x,
            align_y,
            clip_bounds,
            ..
        } => {
            let x = match align_x {
                Alignment::Center => bounds.x - bounds.width / 2.0,
                Alignment::Right => bounds.x - bounds.width,
                _ => bounds.x,
            };
            let y = match align_y {
                alignment::Vertical::Top => bounds.y,
                alignment::Vertical::Center => bounds.y - bounds.height / 2.0,
                alignment::Vertical::Bottom => bounds.y - bounds.height,
            };
            (
                Rectangle::new(Point::new(x, y), bounds.size()),
                clip_bounds,
                Transformation::IDENTITY,
            )
        }
        Text::Raw {
            raw,
            transformation,
        } => return Some(raw.clip_bounds * *transformation),
    };
    let ink = bounds.expand(bounds.height.min(32.0));
    let ink = match bounds.is_within(clip) {
        true => Some(ink),
        false => ink.intersection(clip),
    };
    ink.map(|ink| ink * transformation)
}

impl Pipeline {
    pub fn draw(
        &mut self,
        text: &Text,
        scale: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        area: Area,
    ) {
        let Some(clip) = ink(text).map(|ink| meet(area, ink * scale)) else {
            return;
        };
        if !touches(clip, area) {
            return;
        }
        let mut fonts = font_system().write().expect("Write font system");
        let fonts = fonts.raw();
        let mut render = |fonts: &mut cosmic_text::FontSystem,
                          buffer: &cosmic_text::Buffer,
                          position: Point,
                          color: Color,
                          local: Transformation| {
            let glyphs = &mut self.glyph_cache;
            draw(
                fonts,
                glyphs,
                buffer,
                position,
                color,
                pixels,
                clip,
                scale * local,
            );
        };
        match text {
            Text::Paragraph {
                paragraph,
                position,
                color,
                transformation,
                ..
            } => {
                if let Some(p) = paragraph.upgrade() {
                    render(fonts, p.buffer(), *position, *color, *transformation);
                }
            }
            Text::Editor {
                editor,
                position,
                color,
                transformation,
                ..
            } => {
                if let Some(e) = editor.upgrade() {
                    render(fonts, e.buffer(), *position, *color, *transformation);
                }
            }
            Text::Raw {
                raw,
                transformation,
            } => {
                if let Some(b) = raw.buffer.upgrade() {
                    render(fonts, &b, raw.position, raw.color, *transformation);
                }
            }
            Text::Cached {
                content,
                bounds,
                color,
                size,
                line_height,
                font,
                align_x,
                align_y,
                shaping,
                ..
            } => {
                let key = cache::Key {
                    bounds: bounds.size(),
                    content,
                    font: *font,
                    size: (*size).into(),
                    line_height: (*line_height).into(),
                    shaping: *shaping,
                    align_x: *align_x,
                };
                let (_, entry) = self.cache.allocate(fonts, key);
                let Size { width, height } = entry.min_bounds;
                let x = match align_x {
                    Alignment::Default
                    | Alignment::Left
                    | Alignment::Justified => bounds.x,
                    Alignment::Center => bounds.x - width / 2.0,
                    Alignment::Right => bounds.x - width,
                };
                let y = match align_y {
                    alignment::Vertical::Top => bounds.y,
                    alignment::Vertical::Center => bounds.y - height / 2.0,
                    alignment::Vertical::Bottom => bounds.y - height,
                };
                render(
                    fonts,
                    &entry.buffer,
                    Point::new(x, y),
                    *color,
                    Transformation::IDENTITY,
                );
            }
        }
    }

    pub fn trim_cache(&mut self) {
        self.cache.trim();
        self.glyph_cache.trim();
    }
}

fn draw(
    font_system: &mut cosmic_text::FontSystem,
    glyph_cache: &mut GlyphCache,
    buffer: &cosmic_text::Buffer,
    position: Point,
    color: Color,
    pixels: &mut tiny_skia::PixmapMut<'_>,
    clip: Area,
    transformation: Transformation,
) {
    let position = position * transformation;

    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical_glyph = glyph.physical(
                (position.x, position.y),
                transformation.scale_factor(),
            );

            if let Some((buffer, placement)) = glyph_cache.allocate(
                physical_glyph.cache_key,
                glyph.color_opt.map(from_color).unwrap_or(color),
                font_system,
            ) {
                let pixmap = tiny_skia::PixmapRef::from_bytes(
                    buffer,
                    placement.width,
                    placement.height,
                )
                .expect("Create glyph pixel map");

                let opacity = color.a
                    * glyph
                        .color_opt
                        .map(|c| c.a() as f32 / 255.0)
                        .unwrap_or(1.0);

                let x = physical_glyph.x + placement.left;
                let y = physical_glyph.y - placement.top
                    + (run.line_y * transformation.scale_factor()).round()
                        as i32;

                blit(pixels, x, y, pixmap, opacity, clip);
            }
        }
    }
}

fn from_color(color: cosmic_text::Color) -> Color {
    let [r, g, b, a] = color.as_rgba();

    Color::from_rgba8(r, g, b, a as f32 / 255.0)
}

#[derive(Debug, Default)]
struct GlyphCache {
    entries: FxHashMap<
        (cosmic_text::CacheKey, [u8; 3]),
        (usize, Option<(Vec<u32>, cosmic_text::Placement)>),
    >,
    swash: Option<cosmic_text::SwashCache>,
    trim_count: usize,
}

impl GlyphCache {
    const TRIM_INTERVAL: usize = 300;
    const CAPACITY_LIMIT: usize = 16 * 1024;

    fn allocate(
        &mut self,
        cache_key: cosmic_text::CacheKey,
        color: Color,
        font_system: &mut cosmic_text::FontSystem,
    ) -> Option<(&[u8], cosmic_text::Placement)> {
        let [r, g, b, _a] = color.into_rgba8();
        let key = (cache_key, [r, g, b]);
        let Self {
            entries,
            swash,
            trim_count,
        } = self;
        let (seen, value) = entries.entry(key).or_insert_with(|| {
            let mut render = || {
                let swash =
                    swash.get_or_insert_with(cosmic_text::SwashCache::new);
                let image = swash.get_image_uncached(font_system, cache_key)?;

                let glyph_size = image.placement.width as usize
                    * image.placement.height as usize;

                if glyph_size == 0 {
                    return None;
                }

                let pixel = |r, g, b, a| {
                    bytemuck::cast::<_, u32>(
                        tiny_skia::ColorU8::from_rgba(b, g, r, a).premultiply(),
                    )
                };
                let buffer = match image.content {
                    cosmic_text::SwashContent::Mask => {
                        image.data.iter().map(|&a| pixel(r, g, b, a)).collect()
                    }
                    cosmic_text::SwashContent::Color => image
                        .data
                        .chunks_exact(4)
                        .map(|c| pixel(c[0], c[1], c[2], c[3]))
                        .collect(),
                    cosmic_text::SwashContent::SubpixelMask => {
                        vec![0; glyph_size]
                    }
                };
                Some((buffer, image.placement))
            };
            (*trim_count, render())
        });
        *seen = *trim_count;
        let (buffer, placement) = value.as_ref()?;
        Some((bytemuck::cast_slice(buffer), *placement))
    }

    pub fn trim(&mut self) {
        self.trim_count += 1;
        let age = if self.entries.len() >= Self::CAPACITY_LIMIT {
            30
        } else {
            Self::TRIM_INTERVAL
        };
        if self.trim_count.is_multiple_of(age) {
            self.entries
                .retain(|_, (last, _)| self.trim_count - *last <= age);
        }
    }
}

pub(crate) fn blit(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    x: i32,
    y: i32,
    glyph: tiny_skia::PixmapRef<'_>,
    opacity: f32,
    [cx0, cy0, cx1, cy1]: Area,
) {
    let (w, h) = (pixels.width() as i32, pixels.height() as i32);
    let (gw, gh) = (glyph.width() as i32, glyph.height() as i32);
    let (x0, x1) = (x.max(0).max(cx0), (x + gw).min(w).min(cx1));
    let (y0, y1) = (y.max(0).max(cy0), (y + gh).min(h).min(cy1));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let scale = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
    let n = (x1 - x0) as usize * 4;
    let (src, dst) = (glyph.data(), pixels.data_mut());
    for row in y0..y1 {
        let s = ((row - y) * gw + x0 - x) as usize * 4;
        let d = (row * w + x0) as usize * 4;
        let pairs = src[s..s + n]
            .chunks_exact(4)
            .zip(dst[d..d + n].chunks_exact_mut(4));
        for (s, d) in pairs {
            let keep = 255 - ((u32::from(s[3]) * scale) >> 8);
            for (s, d) in s.iter().zip(d) {
                let over = (u32::from(*d) * keep + 255) >> 8;
                *d = (((u32::from(*s) * scale) >> 8) + over).min(255) as u8;
            }
        }
    }
}

#[test]
fn partial_redraw_does_not_darken_the_first_letter() {
    use crate::core::text::Paragraph as _;
    use crate::core::{Font, Pixels, Text as CoreText};
    use crate::graphics::text::Paragraph;

    let bytes = include_bytes!("../../../assets/fonts/Figtree-Regular.ttf");
    font_system().write().expect("font system").load_font(bytes.as_slice().into());
    let text = Paragraph::with_text(CoreText {
        content: "Jan 1, 2025",
        bounds: Size::new(160., 32.),
        size: Pixels(14.),
        font: Font::with_name("Figtree"),
        line_height: Default::default(),
        align_x: Alignment::Left,
        align_y: alignment::Vertical::Top,
        shaping: Default::default(),
        wrapping: Default::default(),
    });
    let mut frame = tiny_skia::Pixmap::new(200, 48).expect("frame");
    let pos = Point::new(20.75, 8.);
    let paragraph = crate::graphics::Text::Paragraph {
        paragraph: text.downgrade(),
        position: pos,
        color: Color::WHITE,
        clip_bounds: Rectangle::INFINITE,
        transformation: Transformation::IDENTITY,
    };
    Pipeline::default().draw(&paragraph, Transformation::IDENTITY, &mut frame.as_mut(), [21, 8, 181, 40]);
    assert!(frame.pixels().iter().any(|p| p.alpha() > 0));
    assert!(frame.pixels().chunks_exact(200).all(|row| row[..21].iter().all(|p| p.alpha() == 0)));
}
