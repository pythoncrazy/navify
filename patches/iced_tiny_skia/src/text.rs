use crate::core::alignment;
use crate::core::text::Alignment;
use crate::core::{Color, Point, Rectangle, Size, Transformation};
use crate::engine::area;
use crate::graphics::text::{Text, cache, cosmic_text, font_system};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::hash_map;

#[derive(Debug, Default)]
pub struct Pipeline {
    glyph_cache: GlyphCache,
    cache: cache::Cache,
}

impl Pipeline {
    pub fn draw(
        &mut self,
        text: &Text,
        scale: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip: Rectangle,
    ) {
        let mask = |bounds: Rectangle, clip: Rectangle| {
            clip.intersects(&bounds)
                .then(|| (!bounds.is_within(&clip)).then(|| area(clip)))
        };
        let mut render = |buffer: &cosmic_text::Buffer,
                          position: Point,
                          size: Size,
                          color: Color,
                          local: Transformation,
                          bounds: Option<Rectangle>| {
            let transform = scale * local;
            let clip = match bounds {
                Some(b) => clip.intersection(&(b * transform))?,
                None => clip,
            };
            let mask = mask(Rectangle::new(position, size) * transform, clip)?;
            let mut fonts = font_system().write().expect("Write font system");
            draw(
                fonts.raw(),
                &mut self.glyph_cache,
                buffer,
                position,
                color,
                pixels,
                mask,
                transform,
            );
            Some(())
        };
        match text {
            Text::Paragraph {
                paragraph,
                position,
                color,
                clip_bounds,
                transformation,
            } => {
                if let Some(p) = paragraph.upgrade() {
                    let _ = render(
                        p.buffer(),
                        *position,
                        paragraph.min_bounds,
                        *color,
                        *transformation,
                        Some(*clip_bounds),
                    );
                }
            }
            Text::Editor {
                editor,
                position,
                color,
                clip_bounds,
                transformation,
            } => {
                if let Some(e) = editor.upgrade() {
                    let _ = render(
                        e.buffer(),
                        *position,
                        editor.bounds,
                        *color,
                        *transformation,
                        Some(*clip_bounds),
                    );
                }
            }
            Text::Raw {
                raw,
                transformation,
            } => {
                if let Some(b) = raw.buffer.upgrade() {
                    let (w, h) = b.size();
                    let size = Size::new(
                        w.unwrap_or(clip.width),
                        h.unwrap_or(clip.height),
                    );
                    let _ = render(
                        &b,
                        raw.position,
                        size,
                        raw.color,
                        *transformation,
                        None,
                    );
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
                clip_bounds,
            } => {
                let Some(mask) = mask(*clip_bounds * scale, clip) else {
                    return;
                };
                let mut fonts =
                    font_system().write().expect("Write font system");
                let key = cache::Key {
                    bounds: bounds.size(),
                    content,
                    font: *font,
                    size: (*size).into(),
                    line_height: (*line_height).into(),
                    shaping: *shaping,
                    align_x: *align_x,
                };
                let (_, entry) = self.cache.allocate(fonts.raw(), key);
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
                draw(
                    fonts.raw(),
                    &mut self.glyph_cache,
                    &entry.buffer,
                    Point::new(x, y),
                    *color,
                    pixels,
                    mask,
                    scale,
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
    clip_mask: Option<[i32; 4]>,
    transformation: Transformation,
) {
    let position = position * transformation;

    let mut swash = cosmic_text::SwashCache::new();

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
                &mut swash,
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

                blit(pixels, x, y, pixmap, opacity, clip_mask);
            }
        }
    }
}

fn from_color(color: cosmic_text::Color) -> Color {
    let [r, g, b, a] = color.as_rgba();

    Color::from_rgba8(r, g, b, a as f32 / 255.0)
}

#[derive(Debug, Clone, Default)]
struct GlyphCache {
    entries: FxHashMap<
        (cosmic_text::CacheKey, [u8; 3]),
        (Vec<u32>, cosmic_text::Placement),
    >,
    recently_used: FxHashSet<(cosmic_text::CacheKey, [u8; 3])>,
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
        swash: &mut cosmic_text::SwashCache,
    ) -> Option<(&[u8], cosmic_text::Placement)> {
        let [r, g, b, _a] = color.into_rgba8();
        let key = (cache_key, [r, g, b]);

        if let hash_map::Entry::Vacant(entry) = self.entries.entry(key) {
            // TODO: Outline support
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

            let _ = entry.insert((buffer, image.placement));
        }

        let _ = self.recently_used.insert(key);

        self.entries.get(&key).map(|(buffer, placement)| {
            (bytemuck::cast_slice(buffer.as_slice()), *placement)
        })
    }

    pub fn trim(&mut self) {
        if self.trim_count > Self::TRIM_INTERVAL
            || self.recently_used.len() >= Self::CAPACITY_LIMIT
        {
            self.entries
                .retain(|key, _| self.recently_used.contains(key));

            self.recently_used.clear();

            self.entries.shrink_to(Self::CAPACITY_LIMIT);
            self.recently_used.shrink_to(Self::CAPACITY_LIMIT);

            self.trim_count = 0;
        } else {
            self.trim_count += 1;
        }
    }
}

pub(crate) fn blit(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    x: i32,
    y: i32,
    glyph: tiny_skia::PixmapRef<'_>,
    opacity: f32,
    clip: Option<[i32; 4]>,
) {
    let (w, h) = (pixels.width() as i32, pixels.height() as i32);
    let [cx0, cy0, cx1, cy1] = clip.unwrap_or([0, 0, w, h]);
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
