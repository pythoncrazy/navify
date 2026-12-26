use crate::core::alignment::Vertical;
use crate::core::text::Alignment;
use crate::core::{Point, Rectangle, Size, Transformation};
use crate::engine::{into_pixel, round};
use crate::graphics::text::cosmic_text::{CacheKey, SwashCache, SwashContent};
use crate::graphics::text::{Text, cache, font_system};

use rustc_hash::FxHashMap;
use tiny_skia::{IntSize, Pixmap, PixmapMut};

#[derive(Debug, Default)]
pub struct Pipeline {
    glyphs: Glyphs,
    cache: cache::Cache,
}

// The area that the text can paint. Glyphs can go out of the layout bounds
// by one line. The damage and the clip use the same area, so a partial
// redraw removes and paints the full glyphs.
pub(crate) fn ink(text: &Text) -> Option<Rectangle> {
    let (position, size, clip, transformation) = match text {
        Text::Paragraph {
            paragraph,
            position,
            clip_bounds,
            transformation,
            ..
        } => (
            *position,
            paragraph.min_bounds,
            clip_bounds,
            *transformation,
        ),
        Text::Editor {
            editor,
            position,
            clip_bounds,
            transformation,
            ..
        } => (*position, editor.bounds, clip_bounds, *transformation),
        Text::Cached {
            bounds,
            align_x,
            align_y,
            clip_bounds,
            ..
        } => {
            let position = origin(bounds, bounds.size(), *align_x, *align_y);
            (
                position,
                bounds.size(),
                clip_bounds,
                Transformation::IDENTITY,
            )
        }
        Text::Raw { .. } => unreachable!("Navify draws no raw text"),
    };
    let bounds = Rectangle::new(position, size);
    let ink = bounds.expand(size.height.min(32.0));
    let ink = match bounds.is_within(clip) {
        true => Some(ink),
        false => ink.intersection(clip),
    };
    ink.map(|ink| ink * transformation)
}

fn origin(at: &Rectangle, size: Size, align_x: Alignment, align_y: Vertical) -> Point {
    let x = match align_x {
        Alignment::Center => at.x - size.width / 2.0,
        Alignment::Right => at.x - size.width,
        Alignment::Default | Alignment::Left | Alignment::Justified => at.x,
    };
    let y = match align_y {
        Vertical::Top => at.y,
        Vertical::Center => at.y - size.height / 2.0,
        Vertical::Bottom => at.y - size.height,
    };
    Point::new(x, y)
}

impl Pipeline {
    pub fn draw(
        &mut self,
        text: &Text,
        scale: Transformation,
        pixels: &mut PixmapMut<'_>,
        clip: Rectangle,
    ) {
        let clip = ink(text).and_then(|ink| round(ink * scale).intersection(&clip));
        let Some(clip) = clip else { return };
        let (shown_paragraph, shown_editor);
        let mut fonts = None;
        let (buffer, position, color, scale) = match text {
            Text::Paragraph {
                paragraph,
                position,
                color,
                transformation,
                ..
            } => {
                shown_paragraph = paragraph.upgrade();
                let Some(shown) = &shown_paragraph else {
                    return;
                };
                (shown.buffer(), *position, color, scale * *transformation)
            }
            Text::Editor {
                editor,
                position,
                color,
                transformation,
                ..
            } => {
                shown_editor = editor.upgrade();
                let Some(shown) = &shown_editor else { return };
                (shown.buffer(), *position, color, scale * *transformation)
            }
            Text::Raw { .. } => unreachable!("Navify draws no raw text"),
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
                let lock = fonts.get_or_insert_with(|| font_system().write().expect("Write font system"));
                let (_, entry) = self.cache.allocate(lock.raw(), key);
                let position = origin(bounds, entry.min_bounds, *align_x, *align_y);
                (&entry.buffer, position, color, scale)
            }
        };
        let (position, scale) = (position * scale, scale.scale_factor());
        let [cr, cg, cb, _] = color.into_rgba8();
        for run in buffer.layout_runs() {
            let line = (run.line_y * scale).round() as i32;
            for glyph in run.glyphs {
                let at = glyph.physical((position.x, position.y), scale);
                let [r, g, b, a] = glyph
                    .color_opt
                    .map_or([cr, cg, cb, 255], |color| color.as_rgba());
                let drawn = self.glyphs.allocate(at.cache_key, |swash| {
                    let lock = fonts
                        .get_or_insert_with(|| font_system().write().expect("Write font system"));
                    swash.get_image_uncached(lock.raw(), at.cache_key)
                });
                if let Some(glyph) = drawn {
                    let (x, y) = (
                        at.x.saturating_add(glyph.left),
                        at.y.saturating_sub(glyph.top).saturating_add(line),
                    );
                    let opacity = color.a * f32::from(a) / 255.0;
                    match &glyph.image {
                        GlyphImage::Mask(data) => {
                            blit_mask(pixels, x, y, (glyph.width, glyph.height, data), [r, g, b], opacity, clip);
                        }
                        GlyphImage::Color(pixmap) => {
                            blit(pixels, x, y, (pixmap, false), opacity, clip);
                        }
                    }
                }
            }
        }
    }

    pub fn trim_cache(&mut self) {
        self.cache.trim();
        self.glyphs.trim();
    }
}

const GLYPH_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug)]
enum GlyphImage {
    Mask(Box<[u8]>),
    Color(Pixmap),
}

#[derive(Debug)]
struct CachedGlyph {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    image: GlyphImage,
}

impl CachedGlyph {
    fn bytes(&self) -> usize {
        match &self.image {
            GlyphImage::Mask(data) => data.len(),
            GlyphImage::Color(pixmap) => pixmap.data().len(),
        }
    }
}

#[derive(Debug, Default)]
struct Glyphs {
    entries: FxHashMap<CacheKey, (usize, Option<CachedGlyph>)>,
    swash: Option<SwashCache>,
    bytes: usize,
    frame: usize,
}

impl Glyphs {
    fn allocate(
        &mut self,
        key: CacheKey,
        raster: impl FnOnce(&mut SwashCache) -> Option<crate::graphics::text::cosmic_text::SwashImage>,
    ) -> Option<&CachedGlyph> {
        use std::collections::hash_map::Entry;
        match self.entries.entry(key) {
            Entry::Occupied(entry) => {
                let (seen, glyph) = entry.into_mut();
                *seen = self.frame;
                glyph.as_ref()
            }
            Entry::Vacant(entry) => {
                let swash = self.swash.get_or_insert_with(SwashCache::new);
                let glyph = raster(swash).and_then(|image| {
                    let size = IntSize::from_wh(image.placement.width, image.placement.height)?;
                    let image_data = match image.content {
                        SwashContent::Mask => GlyphImage::Mask(image.data.into_boxed_slice()),
                        SwashContent::Color => {
                            let pixels = image.data.as_chunks().0.iter();
                            let data = pixels.flat_map(|&pixel| into_pixel(pixel)).collect();
                            GlyphImage::Color(Pixmap::from_vec(data, size)?)
                        }
                        SwashContent::SubpixelMask => return None,
                    };
                    Some(CachedGlyph {
                        left: image.placement.left,
                        top: image.placement.top,
                        width: size.width(),
                        height: size.height(),
                        image: image_data,
                    })
                });
                if let Some(glyph) = &glyph {
                    self.bytes += glyph.bytes();
                }
                entry.insert((self.frame, glyph)).1.as_ref()
            }
        }
    }

    fn trim(&mut self) {
        self.frame += 1;
        let age = if self.bytes > GLYPH_BYTES || self.entries.len() >= 8_192 {
            30
        } else {
            300
        };
        if self.bytes > GLYPH_BYTES || self.frame.is_multiple_of(age) {
            let mut bytes = 0;
            self.entries.retain(|_, (seen, glyph)| {
                let keep = self.frame - *seen < age;
                if keep && let Some(glyph) = glyph {
                    bytes += glyph.bytes();
                }
                keep
            });
            self.bytes = bytes;
            if self.entries.capacity() > 1024 && self.entries.capacity() > self.entries.len() * 4 {
                self.entries.shrink_to_fit();
            }
        }
    }
}

pub(crate) fn blit_mask(
    pixels: &mut PixmapMut<'_>,
    x: i32,
    y: i32,
    (iw, ih, mask): (u32, u32, &[u8]),
    [r, g, b]: [u8; 3],
    opacity: f32,
    clip: Rectangle,
) {
    let (w, h) = (pixels.width() as i32, pixels.height() as i32);
    let (iw, ih) = (iw as i32, ih as i32);
    let (right, bottom) = (clip.x + clip.width, clip.y + clip.height);
    let (x0, x1) = (
        x.max(0).max(clip.x as i32),
        x.saturating_add(iw).min(w).min(right as i32),
    );
    let (y0, y1) = (
        y.max(0).max(clip.y as i32),
        y.saturating_add(ih).min(h).min(bottom as i32),
    );
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let scale = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
    let count = (x1 - x0) as usize;
    let dst = pixels.data_mut();
    let lanes = |value: u32, by: u32| (value >> by) & 0x00ff_00ff;
    let solid = [b, g, r, 255];
    let br = u32::from(b) | (u32::from(r) << 16);
    let ga = u32::from(g) | (255u32 << 16);
    for row in y0..y1 {
        let s = ((row - y) * iw + x0 - x) as usize;
        let d = (row * w + x0) as usize * 4;
        let (from, to) = (&mask[s..s + count], &mut dst[d..d + count * 4]);
        if scale == 256 {
            for (&alpha, d) in from.iter().zip(to.as_chunks_mut::<4>().0) {
                if alpha == 0 {
                    continue;
                }
                if alpha == 255 {
                    *d = solid;
                    continue;
                }
                let a = u32::from(alpha);
                let t0 = br * a + 0x0080_0080;
                let p0 = ((t0 + ((t0 >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
                let t1 = ga * a + 0x0080_0080;
                let p1 = ((t1 + ((t1 >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
                let keep = 255 - a;
                let old = u32::from_le_bytes(*d);
                let s0 = p0 + lanes(lanes(old, 0) * keep + 0x00ff_00ff, 8);
                let c0 = s0 & 0x0100_0100;
                let r0 = (s0 | (c0 - (c0 >> 8))) & 0x00ff_00ff;
                let s1 = p1 + lanes(lanes(old, 8) * keep + 0x00ff_00ff, 8);
                let c1 = s1 & 0x0100_0100;
                let r1 = (s1 | (c1 - (c1 >> 8))) & 0x00ff_00ff;
                *d = (r0 | (r1 << 8)).to_le_bytes();
            }
            continue;
        }
        for (&alpha, d) in from.iter().zip(to.as_chunks_mut::<4>().0) {
            if alpha == 0 {
                continue;
            }
            let a = u32::from(alpha);
            let t0 = br * a + 0x0080_0080;
            let p0 = ((t0 + ((t0 >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
            let t1 = ga * a + 0x0080_0080;
            let p1 = ((t1 + ((t1 >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
            let keep = 255 - ((a * scale) >> 8);
            let old = u32::from_le_bytes(*d);
            let s0 = lanes(p0 * scale, 8) + lanes(lanes(old, 0) * keep + 0x00ff_00ff, 8);
            let c0 = s0 & 0x0100_0100;
            let r0 = (s0 | (c0 - (c0 >> 8))) & 0x00ff_00ff;
            let s1 = lanes(p1 * scale, 8) + lanes(lanes(old, 8) * keep + 0x00ff_00ff, 8);
            let c1 = s1 & 0x0100_0100;
            let r1 = (s1 | (c1 - (c1 >> 8))) & 0x00ff_00ff;
            *d = (r0 | (r1 << 8)).to_le_bytes();
        }
    }
}

pub(crate) fn blit(
    pixels: &mut PixmapMut<'_>,
    x: i32,
    y: i32,
    (image, opaque): (&Pixmap, bool),
    opacity: f32,
    clip: Rectangle,
) {
    let (w, h) = (pixels.width() as i32, pixels.height() as i32);
    let (iw, ih) = (image.width() as i32, image.height() as i32);
    let (right, bottom) = (clip.x + clip.width, clip.y + clip.height);
    let (x0, x1) = (
        x.max(0).max(clip.x as i32),
        x.saturating_add(iw).min(w).min(right as i32),
    );
    let (y0, y1) = (
        y.max(0).max(clip.y as i32),
        y.saturating_add(ih).min(h).min(bottom as i32),
    );
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let scale = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
    let n = (x1 - x0) as usize * 4;
    let (src, dst) = (image.data(), pixels.data_mut());
    // Two channels at a time, each in 16 bits, with the same rounding as one
    // channel at a time.
    let lanes = |value: u32, by: u32| (value >> by) & 0x00ff_00ff;
    for row in y0..y1 {
        let s = ((row - y) * iw + x0 - x) as usize * 4;
        let d = (row * w + x0) as usize * 4;
        let (from, to) = (&src[s..s + n], &mut dst[d..d + n]);
        if scale == 256 && opaque {
            to.copy_from_slice(from);
            continue;
        }
        for (pixel, d) in from.as_chunks::<4>().0.iter().zip(to.as_chunks_mut::<4>().0) {
            let alpha = u32::from(pixel[3]);
            if alpha == 0 {
                continue;
            }
            if alpha == 255 && scale == 256 {
                *d = *pixel;
                continue;
            }
            let new = u32::from_le_bytes(*pixel);
            let keep = 255 - ((alpha * scale) >> 8);
            let old = u32::from_le_bytes(*d);
            let mix = |by| {
                let over = lanes(lanes(old, by) * keep + 0x00ff_00ff, 8);
                let sum = lanes(lanes(new, by) * scale, 8) + over;
                let carry = sum & 0x0100_0100;
                (sum | (carry - (carry >> 8))) & 0x00ff_00ff
            };
            *d = (mix(0) | mix(8) << 8).to_le_bytes();
        }
    }
}
