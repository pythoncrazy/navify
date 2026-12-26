use crate::core::alignment::Vertical;
use crate::core::text::Alignment;
use crate::core::{Point, Rectangle, Size, Transformation};
use crate::engine::{blend_lanes, blend_over, clip_rect, into_pixel, now_sec, round};
use crate::graphics::text::cosmic_text::{CacheKey, SwashCache, SwashContent};
use crate::graphics::text::{Text, cache, font_system};

use rustc_hash::FxHashMap;
use tiny_skia::{IntSize, Pixmap, PixmapMut};

const GLYPH_BYTES: usize = 2 * 1024 * 1024;
const GLYPH_TTL_SECS: u32 = 30;

#[derive(Debug)]
enum GlyphImage {
    Mask(u32, u32, Box<[u8]>),
    Color(Pixmap),
}

impl GlyphImage {
    fn bytes(&self) -> usize {
        match self {
            Self::Mask(.., data) => data.len(),
            Self::Color(pixmap) => pixmap.data().len(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Pipeline {
    cache: cache::Cache,
    entries: FxHashMap<CacheKey, (usize, u32, Option<(i32, i32, GlyphImage)>)>,
    swash: Option<SwashCache>,
    bytes: usize,
    frame: usize,
    trimmed_sec: u32,
}

pub(crate) fn ink(text: &Text) -> Option<Rectangle> {
    let (pos, size, clip, tf) = match text {
        Text::Paragraph {
            paragraph: p,
            position: pos,
            clip_bounds: c,
            transformation: tf,
            ..
        } => (*pos, p.min_bounds, c, *tf),
        Text::Editor {
            editor: e,
            position: pos,
            clip_bounds: c,
            transformation: tf,
            ..
        } => (*pos, e.bounds, c, *tf),
        Text::Cached {
            bounds: b,
            align_x: ax,
            align_y: ay,
            clip_bounds: c,
            ..
        } => (
            origin(b, b.size(), *ax, *ay),
            b.size(),
            c,
            Transformation::IDENTITY,
        ),
        Text::Raw { .. } => unreachable!("Navify draws no raw text"),
    };
    let bounds = Rectangle::new(pos, size);
    let ink = bounds.expand(size.height.min(32.0));
    bounds
        .is_within(clip)
        .then_some(ink)
        .or_else(|| ink.intersection(clip))
        .map(|r| r * tf)
}

fn origin(at: &Rectangle, size: Size, align_x: Alignment, align_y: Vertical) -> Point {
    let x = match align_x {
        Alignment::Center => at.x - size.width / 2.0,
        Alignment::Right => at.x - size.width,
        _ => at.x,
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
        let Some(clip) = ink(text).and_then(|ink| round(ink * scale).intersection(&clip)) else {
            return;
        };
        let (shown_p, shown_e);
        let mut fonts = None;
        let (buffer, pos, color, scale) = match text {
            Text::Paragraph {
                paragraph: p,
                position: pos,
                color,
                transformation: tf,
                ..
            } => {
                shown_p = p.upgrade();
                let Some(s) = &shown_p else { return };
                (s.buffer(), *pos, color, scale * *tf)
            }
            Text::Editor {
                editor: e,
                position: pos,
                color,
                transformation: tf,
                ..
            } => {
                shown_e = e.upgrade();
                let Some(s) = &shown_e else { return };
                (s.buffer(), *pos, color, scale * *tf)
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
                let lock =
                    fonts.get_or_insert_with(|| font_system().write().expect("Write font system"));
                let (_, e) = self.cache.allocate(lock.raw(), key);
                (
                    &e.buffer,
                    origin(bounds, e.min_bounds, *align_x, *align_y),
                    color,
                    scale,
                )
            }
        };
        let (pos, scale) = (pos * scale, scale.scale_factor());
        let [cr, cg, cb, _] = color.into_rgba8();
        let sec = now_sec();
        for run in buffer.layout_runs() {
            let line = (run.line_y * scale).round() as i32;
            for glyph in run.glyphs {
                let at = glyph.physical((pos.x, pos.y), scale);
                let [r, g, b, a] = glyph.color_opt.map_or([cr, cg, cb, 255], |c| c.as_rgba());
                let drawn = if let Some((seen, seen_sec, g)) = self.entries.get_mut(&at.cache_key) {
                    (*seen, *seen_sec) = (self.frame, sec);
                    g.as_ref()
                } else {
                    let swash = self.swash.get_or_insert_with(SwashCache::new);
                    let lock = fonts
                        .get_or_insert_with(|| font_system().write().expect("Write font system"));
                    let g = swash
                        .get_image_uncached(lock.raw(), at.cache_key)
                        .and_then(|img| {
                            let size = IntSize::from_wh(img.placement.width, img.placement.height)?;
                            let data = match img.content {
                                SwashContent::Mask => GlyphImage::Mask(
                                    size.width(),
                                    size.height(),
                                    img.data.into_boxed_slice(),
                                ),
                                SwashContent::Color => {
                                    let px = img
                                        .data
                                        .as_chunks()
                                        .0
                                        .iter()
                                        .flat_map(|&p| into_pixel(p))
                                        .collect();
                                    GlyphImage::Color(Pixmap::from_vec(px, size)?)
                                }
                                SwashContent::SubpixelMask => return None,
                            };
                            Some((img.placement.left, img.placement.top, data))
                        });
                    if let Some((.., img)) = &g {
                        self.bytes += img.bytes();
                    }
                    self.entries
                        .entry(at.cache_key)
                        .or_insert((self.frame, sec, g))
                        .2
                        .as_ref()
                };
                let Some((left, top, image)) = drawn else {
                    continue;
                };
                let xy = (
                    at.x.saturating_add(*left),
                    at.y.saturating_sub(*top).saturating_add(line),
                );
                let opacity = color.a * f32::from(a) / 255.0;
                match image {
                    GlyphImage::Mask(w, h, data) => {
                        blit_mask(pixels, xy, (*w, *h, data), [r, g, b], opacity, clip);
                    }
                    GlyphImage::Color(pixmap) => blit(pixels, xy, (pixmap, false), opacity, clip),
                }
            }
        }
    }

    pub fn trim_cache(&mut self) {
        self.cache.trim();
        let sec = now_sec();
        self.frame += 1;
        let over = self.bytes > GLYPH_BYTES || self.entries.len() >= 8_192;
        let idle = sec.saturating_sub(self.trimmed_sec) >= GLYPH_TTL_SECS;
        let age = if over { 30 } else { 120 };
        if !over && !idle && !self.frame.is_multiple_of(age) {
            return;
        }
        let mut bytes = 0;
        self.entries.retain(|_, (seen, seen_sec, glyph)| {
            let keep = self.frame - *seen < age && sec.saturating_sub(*seen_sec) < GLYPH_TTL_SECS;
            if keep && let Some((.., img)) = glyph {
                bytes += img.bytes();
            }
            keep
        });
        if bytes > GLYPH_BYTES {
            let mut stale: Vec<_> = self
                .entries
                .iter()
                .filter(|(_, (seen, ..))| *seen + 1 < self.frame)
                .map(|(&k, (seen, _, g))| (*seen, k, g.as_ref().map_or(0, |(.., i)| i.bytes())))
                .collect();
            stale.sort_unstable_by_key(|&(seen, ..)| seen);
            for (_, key, size) in stale {
                if bytes <= GLYPH_BYTES {
                    break;
                }
                let _ = self.entries.remove(&key);
                bytes = bytes.saturating_sub(size);
            }
        }
        (self.bytes, self.trimmed_sec) = (bytes, sec);
        if idle {
            self.swash = None;
        }
        if self.entries.capacity() > 256 && self.entries.capacity() > self.entries.len() * 4 {
            self.entries.shrink_to_fit();
        }
    }
}

fn blit_mask(
    pixels: &mut PixmapMut<'_>,
    (x, y): (i32, i32),
    (iw, ih, mask): (u32, u32, &[u8]),
    [r, g, b]: [u8; 3],
    opacity: f32,
    clip: Rectangle,
) {
    let (iw, ih) = (iw as i32, ih as i32);
    let Some((scale, x0, x1, y0, y1)) = clip_rect(pixels, (x, y), (iw, ih), opacity, clip) else {
        return;
    };
    let (w, count) = (pixels.width() as i32, (x1 - x0) as usize);
    let dst = pixels.data_mut();
    let solid = [b, g, r, 255];
    let (br, ga) = (
        u32::from(b) | (u32::from(r) << 16),
        u32::from(g) | (255u32 << 16),
    );
    let premul = |lanes: u32, a: u32| {
        let t = lanes * a + 0x0080_0080;
        ((t + ((t >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
    };
    for row in y0..y1 {
        let s = ((row - y) * iw + x0 - x) as usize;
        let d = (row * w + x0) as usize * 4;
        let to = dst[d..d + count * 4].as_chunks_mut::<4>().0;
        for (&alpha, d) in mask[s..s + count].iter().zip(to) {
            if alpha == 0 {
                continue;
            }
            if scale == 256 && alpha == 255 {
                *d = solid;
                continue;
            }
            let a = u32::from(alpha);
            if scale == 256 {
                blend_lanes(d, premul(br, a), premul(ga, a), 255 - a);
            } else {
                let s0 = ((premul(br, a) * scale) >> 8) & 0x00ff_00ff;
                let s1 = ((premul(ga, a) * scale) >> 8) & 0x00ff_00ff;
                blend_lanes(d, s0, s1, 255 - ((a * scale) >> 8));
            }
        }
    }
}

pub(crate) fn blit(
    pixels: &mut PixmapMut<'_>,
    (x, y): (i32, i32),
    (image, opaque): (&Pixmap, bool),
    opacity: f32,
    clip: Rectangle,
) {
    let (iw, ih) = (image.width() as i32, image.height() as i32);
    let Some((scale, x0, x1, y0, y1)) = clip_rect(pixels, (x, y), (iw, ih), opacity, clip) else {
        return;
    };
    let (w, n) = (pixels.width() as i32, (x1 - x0) as usize * 4);
    let (src, dst) = (image.data(), pixels.data_mut());
    for row in y0..y1 {
        let (s, d) = (
            ((row - y) * iw + x0 - x) as usize * 4,
            (row * w + x0) as usize * 4,
        );
        let (from, to) = (&src[s..s + n], &mut dst[d..d + n]);
        if scale == 256 && opaque {
            to.copy_from_slice(from);
        } else {
            for (&p, d) in from
                .as_chunks::<4>()
                .0
                .iter()
                .zip(to.as_chunks_mut::<4>().0)
            {
                blend_over(d, p, scale);
            }
        }
    }
}
