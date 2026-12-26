use crate::core::image::{Allocation, Error, Handle, Id, allocate};
use crate::core::{Rectangle, Size, Transformation};
use crate::engine::{clipped, into_pixel, into_transform, round, rounded};
use crate::graphics::{self, Image};

use image::metadata::Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
use image::{ImageDecoder, ImageReader};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::io::Cursor;
use tiny_skia::{FilterQuality, IntSize, Pixmap, PixmapMut, PixmapPaint};
use wide::{f32x4, f32x8, i16x8, i32x4, i32x8, u8x16, u16x8};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

// Entries and copies that were not used in the last `AGE` frames are
// dropped. The copies of an image that is not in the frame are dropped at
// once, because a window at rest draws no next frame. A partial redraw thus
// keeps the covers that are on screen but outside the damage area.
// Full-size pixels are dropped after each frame. A new entry reads only the
// image size, so a layout decodes no pixels for images off the screen.
const AGE: u64 = 30;
const CIRCLE: u32 = u32::MAX;
const SMALL_PX: u32 = 64 * 64;
const SMALL_BUDGET: usize = 512 * 1024;

#[derive(Debug, Default)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

#[derive(Debug, Default)]
struct Cache {
    entries: FxHashMap<Id, (u64, Option<Entry>)>,
    frame: u64,
}

#[derive(Debug)]
struct Entry {
    size: Size<u32>,
    pixels: Option<Pixmap>,
    scaled: Vec<((u32, u32, u32, [u32; 4]), Pixmap, bool)>,
    keep: bool,
    #[cfg(test)]
    decodes: usize,
}

impl Pipeline {
    #[cfg(test)]
    pub(crate) fn decodes(&self, handle: &Handle) -> usize {
        self.cache
            .borrow()
            .entries
            .get(&handle.id())
            .and_then(|(_, e)| e.as_ref())
            .map_or(0, |e| e.decodes)
    }

    #[cfg(test)]
    pub(crate) fn scaled_keys(&self, handle: &Handle) -> Vec<(u32, u32, u32)> {
        self.cache
            .borrow()
            .entries
            .get(&handle.id())
            .and_then(|(_, e)| e.as_ref())
            .map(|e| {
                e.scaled
                    .iter()
                    .map(|((w, h, tag, _), ..)| (*w, *h, *tag))
                    .collect()
            })
            .unwrap_or_default()
    }
    pub fn dimensions(&self, handle: &Handle) -> Result<Size<u32>, Error> {
        Ok(self.cache.borrow_mut().entry(handle)?.size)
    }

    pub fn load(&self, handle: &Handle) -> Result<Allocation, Error> {
        let size = self.dimensions(handle)?;

        #[allow(unsafe_code)]
        Ok(unsafe { allocate(handle, size) })
    }

    pub fn draw(
        &mut self,
        item: &Image,
        scale: Transformation,
        pixels: &mut PixmapMut<'_>,
        clip: Rectangle,
        fast: bool,
    ) -> bool {
        let Image::Raster {
            image,
            bounds,
            clip_bounds,
        } = item
        else {
            unreachable!("only raster images enter the layer")
        };
        let physical = item.bounds() * scale;
        let frame = (clip_bounds.width.is_finite() && clip_bounds.height.is_finite())
            .then(|| round(*clip_bounds * scale));
        let Some(clip) = frame.map_or(Some(clip), |frame| clip.intersection(&frame)) else {
            return false;
        };
        if !physical.intersects(&clip) {
            return false;
        }
        let cache = self.cache.get_mut();
        let Ok(entry) = cache.entry(&image.handle) else {
            return false;
        };

        let phys = *bounds * scale;
        let target = round(phys);
        let visible = frame
            .and_then(|frame| target.intersection(&frame))
            .unwrap_or(target);
        let side = visible.width.min(visible.height);
        let half = side / 2.0;
        let raw_radii = <[f32; 4]>::from(image.border_radius * scale.scale_factor());
        let radii = raw_radii.map(|r| r.min(half));
        let (width, height) = (target.width as u32, target.height as u32);
        let (vw, vh) = (visible.width as u32, visible.height as u32);
        let is_round = |limit: f32| limit > 0.0 && raw_radii.iter().all(|&r| r > 0.0 && r + 1e-3 >= limit);
        let target_half = (phys.width.min(phys.height) / 2.0).min(target.width.min(target.height) / 2.0);
        let centered = visible.x >= target.x
            && visible.y >= target.y
            && ((visible.x - target.x) as u32).abs_diff(width.saturating_sub(vw) / 2) <= 1
            && ((visible.y - target.y) as u32).abs_diff(height.saturating_sub(vh) / 2) <= 1;
        let clip_half = frame.map_or(half, |_| {
            let c = *clip_bounds * scale;
            (c.width.min(c.height) / 2.0).min(half)
        });
        let circle = if width >= 1 && width == height && is_round(target_half) {
            Some((width, target))
        } else if vw >= 1 && vw == vh && centered && is_round(clip_half) {
            Some((vw, visible))
        } else {
            None
        };

        // An upright image is scaled one time to its display size and
        // then copied to whole pixels. During a live resize, reuse an existing
        // scaled copy directly instead of decoding and shrinking on every step.
        let upright = image.rotation.0 == 0.0 && side >= 1.0 && width >= 1 && height >= 1;
        let in_range = width <= entry.size.width.saturating_mul(2)
            && height <= entry.size.height.saturating_mul(2);
        if upright && in_range {
            let (tag, key, dest, radii, crop) = match circle {
                Some((s, dest)) => (CIRCLE, (s, s, CIRCLE, [0; 4]), dest, [0.0; 4], Some(s)),
                None => (0, (width, height, 0, [0; 4]), target, radii, None),
            };
            if let Some(scaled) = entry.cached(key) {
                rounded(pixels, visible, radii, clip, |pixels| {
                    let (x, y) = (dest.x as i32, dest.y as i32);
                    crate::text::blit(pixels, x, y, scaled, image.opacity, clip);
                });
                return false;
            }
            if fast
                && let Some((_, copy, opaque)) = entry.scaled.iter().find(|(k, ..)| k.2 == tag)
            {
                rounded(pixels, visible, radii, clip, |pixels| {
                    blit_scaled(pixels, dest, (copy, *opaque), image.opacity, clip);
                });
                return true;
            }
            let Some(scaled) = entry.fit(&image.handle, (width, height), crop) else {
                return false;
            };
            rounded(pixels, visible, radii, clip, |pixels| {
                let (x, y) = (dest.x as i32, dest.y as i32);
                crate::text::blit(pixels, x, y, scaled, image.opacity, clip);
            });
            return false;
        }

        let (rw, rh) = (phys.width.round() as u32, phys.height.round() as u32);
        let angle = image.rotation.0;
        if angle.is_finite() && angle != 0.0 && rw >= 1 && rh >= 1 && rw <= 1024 && rh <= 1024 {
            let rot_tag = angle.to_bits();
            let rot_half = rw.min(rh) as f32 / 2.0;
            let rot_radii = raw_radii.map(|r| if r > 0.0 { r.min(rot_half) } else { 0.0 });
            let radii_key = rot_radii.map(f32::to_bits);
            let center = physical.center();
            if entry.cached((rw, rh, rot_tag, radii_key)).is_none()
                && fast
                && let Some((_, copy, opaque)) = entry.scaled.iter().find(|(k, ..)| k.2 == rot_tag)
            {
                let (sin, cos) = angle.sin_cos();
                let (wf, hf) = (rw as f32, rh as f32);
                let tw = (wf * cos.abs() + hf * sin.abs()).ceil() + 2.0;
                let th = (wf * sin.abs() + hf * cos.abs()).ceil() + 2.0;
                let rect = Rectangle::new(
                    crate::core::Point::new(
                        (center.x - tw / 2.0).round(),
                        (center.y - th / 2.0).round(),
                    ),
                    Size::new(tw, th),
                );
                blit_scaled(pixels, rect, (copy, *opaque), image.opacity, clip);
                return true;
            }
            let Some(turned) = entry.turned(&image.handle, (rw, rh), angle, rot_radii) else {
                return false;
            };
            let x = (center.x - turned.0.width() as f32 / 2.0).round() as i32;
            let y = (center.y - turned.0.height() as f32 / 2.0).round() as i32;
            crate::text::blit(pixels, x, y, turned, image.opacity, clip);
            return false;
        }

        entry.keep = true;
        let Some(source) = entry.source(&image.handle) else {
            return false;
        };
        let center = physical.center();
        let angle = image.rotation.0.to_degrees();
        let transform = into_transform(scale)
            .post_rotate_at(angle, center.x, center.y)
            .pre_translate(bounds.x, bounds.y)
            .pre_scale(
                bounds.width / source.width() as f32,
                bounds.height / source.height() as f32,
            );
        rounded(pixels, visible, radii, clip, |pixels| {
            clipped(pixels, physical, clip, |pixels| {
                let paint = smooth(image.opacity);
                pixels.draw_pixmap(0, 0, source.as_ref(), &paint, transform, None);
            });
        });
        false
    }

    pub fn trim_cache<'a>(&mut self, shown: impl Iterator<Item = &'a Image>, fast: bool) {
        let shown: FxHashSet<Id> = shown
            .filter_map(|item| match item {
                Image::Raster { image, .. } => Some(image.handle.id()),
                _ => None,
            })
            .collect();
        let Cache { entries, frame } = self.cache.get_mut();
        let mut offscreen: Vec<(u64, Id, usize)> = Vec::new();
        let mut small_bytes = 0usize;
        entries.retain(|id, (seen, entry)| {
            let visible = shown.contains(id);
            if visible {
                *seen = *frame;
            }
            let keep = *seen + AGE > *frame;
            if let Some(entry) = entry {
                if !visible && !fast {
                    entry
                        .scaled
                        .retain(|&((w, h, ..), ..)| keep && w.saturating_mul(h) <= SMALL_PX);
                    let bytes: usize = entry
                        .scaled
                        .iter()
                        .map(|(_, p, _)| p.data().len())
                        .sum();
                    if bytes > 0 {
                        small_bytes += bytes;
                        offscreen.push((*seen, *id, bytes));
                    }
                }
                if !std::mem::take(&mut entry.keep) {
                    entry.pixels = None;
                }
            }
            keep
        });
        if small_bytes > SMALL_BUDGET {
            offscreen.sort_unstable_by_key(|&(seen, ..)| seen);
            for (_, id, bytes) in offscreen {
                if small_bytes <= SMALL_BUDGET {
                    break;
                }
                if let Some((_, Some(entry))) = entries.get_mut(&id) {
                    entry.scaled.clear();
                }
                small_bytes = small_bytes.saturating_sub(bytes);
            }
        }
        *frame += 1;
    }
}

impl Cache {
    fn entry(&mut self, handle: &Handle) -> Result<&mut Entry, Error> {
        let load = || {
            let size = match handle {
                Handle::Rgba { width, height, .. } => Size::new(*width, *height),
                Handle::Bytes(_, bytes) => measure(bytes)?,
                Handle::Path(..) => unreachable!("Navify draws no image files"),
            };
            Some(Entry {
                size,
                pixels: None,
                scaled: Vec::new(),
                keep: false,
                #[cfg(test)]
                decodes: 0,
            })
        };
        let entry = self.entries.entry(handle.id());
        let (seen, entry) = entry.or_insert_with(|| (0, load()));
        *seen = self.frame;
        entry.as_mut().ok_or(Error::Empty)
    }
}

impl Entry {
    fn source(&mut self, handle: &Handle) -> Option<&Pixmap> {
        if self.pixels.is_none() {
            #[cfg(test)]
            {
                self.decodes += 1;
            }
            self.pixels = decode_jpeg(handle).or_else(|| decode(handle));
        }
        self.pixels.as_ref()
    }

    fn cached(&self, key: (u32, u32, u32, [u32; 4])) -> Option<(&Pixmap, bool)> {
        self.scaled
            .iter()
            .find(|(k, ..)| *k == key)
            .map(|(_, copy, opaque)| (copy, *opaque))
    }

    fn fit(
        &mut self,
        handle: &Handle,
        wanted: (u32, u32),
        circle: Option<u32>,
    ) -> Option<(&Pixmap, bool)> {
        let key = match circle {
            Some(side) => (side, side, CIRCLE, [0; 4]),
            None => (wanted.0, wanted.1, 0, [0; 4]),
        };
        let size = |image: &Pixmap| (image.width(), image.height());
        let at = match self.scaled.iter().position(|(k, ..)| *k == key) {
            Some(at) => at,
            None => {
                let mut half: Option<Pixmap> = None;
                if (self.size.width, self.size.height) == wanted {
                    let _ = self.source(handle)?;
                    half = if self.keep {
                        self.pixels.clone()
                    } else {
                        self.pixels.take()
                    };
                }
                while half.as_ref().map(size) != Some(wanted) {
                    let from = match &half {
                        Some(half) => half,
                        None => self.source(handle)?,
                    };
                    let (w, h) = (from.width() / 2, from.height() / 2);
                    let (w, h) = match w < wanted.0 || h < wanted.1 {
                        true => wanted,
                        false => (w, h),
                    };
                    half = Some(shrink(from, w, h)?);
                }
                let mut half = half?;
                let opaque = if let Some(side) = circle {
                    if half.width() != side || half.height() != side {
                        let (ox, oy) = ((half.width() - side) / 2, (half.height() - side) / 2);
                        let mut cropped = Pixmap::new(side, side)?;
                        let (sw, cw) = (half.width() as usize * 4, side as usize * 4);
                        let (src, dst) = (half.data(), cropped.data_mut());
                        for y in 0..side as usize {
                            let s = (oy as usize + y) * sw + ox as usize * 4;
                            dst[y * cw..(y + 1) * cw].copy_from_slice(&src[s..s + cw]);
                        }
                        half = cropped;
                    }
                    mask_circle(&mut half);
                    false
                } else {
                    half.pixels().iter().all(|pixel| pixel.alpha() == 255)
                };
                self.scaled.truncate(2);
                self.scaled.insert(0, (key, half, opaque));
                0
            }
        };
        let (_, copy, opaque) = &self.scaled[at];
        Some((copy, *opaque))
    }

    fn turned(
        &mut self,
        handle: &Handle,
        (w, h): (u32, u32),
        angle: f32,
        radii: [f32; 4],
    ) -> Option<(&Pixmap, bool)> {
        let key = (w, h, angle.to_bits(), radii.map(f32::to_bits));
        let at = match self.scaled.iter().position(|(k, ..)| *k == key) {
            Some(at) => at,
            None => {
                let source = self.source(handle)?;
                let (wf, hf) = (w as f32, h as f32);
                let (sin, cos) = angle.sin_cos();
                let mut rw = (wf * cos.abs() + hf * sin.abs()).ceil() as u32 + 2;
                let mut rh = (wf * sin.abs() + hf * cos.abs()).ceil() as u32 + 2;
                rw += u32::from(rw % 2 != w % 2);
                rh += u32::from(rh % 2 != h % 2);
                let mut pixmap = Pixmap::new(rw, rh)?;
                let (cx, cy) = (rw as f32 / 2.0, rh as f32 / 2.0);
                let scale = tiny_skia::Transform::from_scale(
                    wf / source.width() as f32,
                    hf / source.height() as f32,
                );
                let rotate = tiny_skia::Transform::from_translate(cx - wf / 2.0, cy - hf / 2.0)
                    .post_rotate_at(angle.to_degrees(), cx, cy);
                if radii == [0.0; 4] {
                    let transform = scale.post_concat(rotate);
                    let _ = pixmap.draw_pixmap(0, 0, source.as_ref(), &smooth(1.0), transform, None);
                } else {
                    let [tl, tr, br, bl] = radii;
                    let mut path = tiny_skia::PathBuilder::new();
                    path.move_to(tl, 0.0);
                    for (px, py, dx, dy, r) in [
                        (wf, 0.0, 1.0, 0.0, tr),
                        (wf, hf, 0.0, 1.0, br),
                        (0.0, hf, -1.0, 0.0, bl),
                        (0.0, 0.0, 0.0, -1.0, tl),
                    ] {
                        path.line_to(px - dx * r, py - dy * r);
                        if r > 0.0 {
                            let near = r * 0.447_715_2;
                            path.cubic_to(
                                px - dx * near,
                                py - dy * near,
                                px - dy * near,
                                py + dx * near,
                                px - dy * r,
                                py + dx * r,
                            );
                        }
                    }
                    path.close();
                    let path = path.finish()?;
                    let paint = tiny_skia::Paint {
                        shader: tiny_skia::Pattern::new(
                            source.as_ref(),
                            tiny_skia::SpreadMode::Pad,
                            FilterQuality::Bilinear,
                            1.0,
                            scale,
                        ),
                        anti_alias: true,
                        ..Default::default()
                    };
                    pixmap.fill_path(&path, &paint, tiny_skia::FillRule::EvenOdd, rotate, None);
                }
                self.scaled.truncate(2);
                self.scaled.insert(0, (key, pixmap, false));
                0
            }
        };
        let (_, copy, opaque) = &self.scaled[at];
        Some((copy, *opaque))
    }
}

fn blit_scaled(
    pixels: &mut PixmapMut<'_>,
    target: Rectangle,
    (image, opaque): (&Pixmap, bool),
    opacity: f32,
    clip: Rectangle,
) {
    let (w, h) = (pixels.width() as i32, pixels.height() as i32);
    let (tx, ty) = (target.x as i32, target.y as i32);
    let (tw, th) = (target.width as i32, target.height as i32);
    let (sw, sh) = (image.width() as usize, image.height() as usize);
    if tw <= 0 || th <= 0 || sw == 0 || sh == 0 {
        return;
    }
    let (right, bottom) = (clip.x + clip.width, clip.y + clip.height);
    let (x0, x1) = (
        tx.max(0).max(clip.x as i32),
        tx.saturating_add(tw).min(w).min(right as i32),
    );
    let (y0, y1) = (
        ty.max(0).max(clip.y as i32),
        ty.saturating_add(th).min(h).min(bottom as i32),
    );
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let scale = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
    let src = image.data().as_chunks::<4>().0;
    let dst = pixels.data_mut().as_chunks_mut::<4>().0;
    let step_x = ((sw as u64) << 16) / tw as u64;
    let step_y = ((sh as u64) << 16) / th as u64;
    let start_x = u64::from(x0.abs_diff(tx)) * step_x + (step_x >> 1);
    let mut sy_acc = u64::from(y0.abs_diff(ty)) * step_y + (step_y >> 1);
    let max_x = sw - 1;
    let max_y = sh - 1;
    let lanes = |value: u32, by: u32| (value >> by) & 0x00ff_00ff;
    for row in y0..y1 {
        let sy = ((sy_acc >> 16) as usize).min(max_y);
        sy_acc += step_y;
        let src_row = &src[sy * sw..(sy + 1) * sw];
        let d = (row * w + x0) as usize;
        let to = &mut dst[d..d + (x1 - x0) as usize];
        let mut sx_acc = start_x;
        if scale == 256 && opaque {
            for pixel in to {
                *pixel = src_row[((sx_acc >> 16) as usize).min(max_x)];
                sx_acc += step_x;
            }
            continue;
        }
        for pixel in to {
            let s = src_row[((sx_acc >> 16) as usize).min(max_x)];
            sx_acc += step_x;
            let (new, alpha) = (u32::from_le_bytes(s), u32::from(s[3]));
            let keep = 255 - ((alpha * scale) >> 8);
            let old = u32::from_le_bytes(*pixel);
            let mix = |by| {
                let over = lanes(lanes(old, by) * keep + 0x00ff_00ff, 8);
                let sum = lanes(lanes(new, by) * scale, 8) + over;
                let carry = sum & 0x0100_0100;
                (sum | (carry - (carry >> 8))) & 0x00ff_00ff
            };
            *pixel = match (alpha, scale) {
                (0, _) => continue,
                (255, 256) => s,
                _ => (mix(0) | mix(8) << 8).to_le_bytes(),
            };
        }
    }
}

fn mask_circle(pixmap: &mut Pixmap) {
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    let r = w.min(h) as f32 / 2.0;
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let inner_sq = if r > 0.5 {
        let inner = r - 0.5;
        inner * inner
    } else {
        -1.0
    };
    let outer_sq = (r + 0.5) * (r + 0.5);
    let data = pixmap.data_mut().as_chunks_mut::<4>().0;
    for y in 0..h {
        let dy = y as f32 + 0.5 - cy;
        let dy2 = dy * dy;
        let row = &mut data[y * w..(y + 1) * w];
        for (x, pixel) in row.iter_mut().enumerate() {
            let dx = x as f32 + 0.5 - cx;
            let d2 = dx * dx + dy2;
            if d2 <= inner_sq {
                continue;
            }
            if d2 >= outer_sq {
                *pixel = [0, 0, 0, 0];
                continue;
            }
            let alpha = (r - d2.sqrt() + 0.5).clamp(0.0, 1.0);
            let k = (alpha * 255.0).round() as u32;
            for c in pixel.iter_mut() {
                *c = ((u32::from(*c) * k + 127) / 255) as u8;
            }
        }
    }
}

fn smooth(opacity: f32) -> PixmapPaint {
    PixmapPaint {
        quality: FilterQuality::Bilinear,
        opacity,
        ..Default::default()
    }
}

// The two source pixels and the weight of the second one for each target pixel.
fn taps(from: u32, to: u32) -> impl Iterator<Item = (usize, usize, f32)> {
    let step = 1.0 / (to as f32 / from as f32);
    let last = from as usize - 1;
    let near = move |at: f32| (at as usize).min(last);
    (0..to).map(move |i| {
        let at = (i as f32 + 0.5) * step;
        let p = at + 0.5;
        (near(at - 0.5), near(at - 0.5 + 1.0), p - (p as u32) as f32)
    })
}

// The same bytes as `draw_pixmap` with a bilinear filter, in less time: the
// weights of a column are the same in each row, and each source row is
// converted to numbers one time. The vector type is explicit, because the
// size level of the release build makes no vector code from plain loops.
#[inline(never)]
pub(crate) fn shrink(from: &Pixmap, width: u32, height: u32) -> Option<Pixmap> {
    let mut to = Pixmap::new(width, height)?;
    let (from_w, to_w) = (from.width() as usize, width as usize);
    let source = from.data().as_chunks::<4>().0;
    let dst = to.data_mut().as_chunks_mut::<4>().0;
    thread_local! {
        static BUF: RefCell<(Vec<(usize, usize, f32, f32)>, Vec<f32x4>, Vec<f32x4>)> =
            const { RefCell::new((Vec::new(), Vec::new(), Vec::new())) };
    }
    let (mut columns, mut row0, mut row1) = BUF.with_borrow_mut(std::mem::take);
    columns.clear();
    columns.extend(taps(from.width(), width).map(|(x0, x1, fx)| (x0, x1, 1.0 - fx, fx)));
    row0.resize(from_w, f32x4::ZERO);
    row1.resize(from_w, f32x4::ZERO);
    let mut rows = [(usize::MAX, row0), (usize::MAX, row1)];
    let inv = f32x4::splat(1.0 / 255.0);
    let inv8 = f32x8::splat(1.0 / 255.0);
    let scale = f32x4::splat(255.0);
    for (line, (y0, y1, fy)) in dst.chunks_exact_mut(to_w).zip(taps(from.height(), height)) {
        if rows[1].0 == y0 {
            rows.swap(0, 1);
        }
        for ((at, row), y) in rows.iter_mut().zip([y0, y1]) {
            if std::mem::replace(at, y) != y {
                let (src_q, src_t) = source[y * from_w..(y + 1) * from_w].as_chunks::<4>();
                let (dst_q, dst_t) = row[..from_w].as_chunks_mut::<4>();
                for (d, s) in dst_q.iter_mut().zip(src_q) {
                    let v = u8x16::from(bytemuck::cast::<[[u8; 4]; 4], [u8; 16]>(*s));
                    let lo = i32x8::from_u16x8(u16x8::from_u8x16_low(v)).round_float() * inv8;
                    let hi = i32x8::from_u16x8(u16x8::from_u8x16_high(v)).round_float() * inv8;
                    let [a, b]: [f32x4; 2] = bytemuck::cast(lo);
                    let [c, e]: [f32x4; 2] = bytemuck::cast(hi);
                    *d = [a, b, c, e];
                }
                for (dst, &[b, g, r, a]) in dst_t.iter_mut().zip(src_t) {
                    let v = i32x4::from([i32::from(b), i32::from(g), i32::from(r), i32::from(a)]);
                    *dst = v.round_float() * inv;
                }
            }
        }
        let top = &rows[0].1[..from_w];
        let bottom = &rows[1].1[..from_w];
        let (wy0, wy1) = (1.0 - fy, fy);
        let sample = |(x0, x1, wx0, wx1): (usize, usize, f32, f32)| {
            let sum = top[x0] * (wx0 * wy0)
                + top[x1] * (wx1 * wy0)
                + bottom[x0] * (wx0 * wy1)
                + bottom[x1] * (wx1 * wy1);
            (sum.fast_min(f32x4::ONE) * scale).fast_round_int()
        };
        let (out_q, out_t) = line.as_chunks_mut::<4>();
        let (col_q, col_t) = columns.as_chunks::<4>();
        for (out, &[c0, c1, c2, c3]) in out_q.iter_mut().zip(col_q) {
            let lo = i16x8::from_i32x8_saturate(bytemuck::cast([sample(c0), sample(c1)]));
            let hi = i16x8::from_i32x8_saturate(bytemuck::cast([sample(c2), sample(c3)]));
            *out = bytemuck::cast(u8x16::narrow_i16x8(lo, hi).to_array());
        }
        for (pixel, &col) in out_t.iter_mut().zip(col_t) {
            let [b, g, r, a] = sample(col).to_array();
            *pixel = [b as u8, g as u8, r as u8, a as u8];
        }
    }
    let [(_, row0), (_, row1)] = rows;
    if columns.capacity() <= 2048 && row0.capacity() <= 2048 {
        BUF.with_borrow_mut(|slot| *slot = (columns, row0, row1));
    }
    Some(to)
}

// The same size as `decode` gives: some EXIF orientations turn the image.
pub(crate) fn measure(bytes: &[u8]) -> Option<Size<u32>> {
    let reader = ImageReader::new(Cursor::new(bytes));
    let mut decoder = reader.with_guessed_format().ok()?.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    Some(match decoder.orientation() {
        Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH) => Size::new(height, width),
        _ => Size::new(width, height),
    })
}

// The same pixels as `decode` gives, with no copy between the formats. A
// photo with EXIF data can be turned, so it uses `decode`.
pub(crate) fn decode_jpeg(handle: &Handle) -> Option<Pixmap> {
    let Handle::Bytes(_, bytes) = handle else {
        return None;
    };
    let options = DecoderOptions::default().set_strict_mode(false);
    let options = options.jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&bytes[..]), options);
    decoder.decode_headers().ok()?;
    if decoder.input_colorspace() != Some(ColorSpace::YCbCr) || decoder.exif().is_some() {
        return None;
    }
    let (width, height) = decoder.dimensions()?;
    let data = decoder.decode().ok()?;
    Pixmap::from_vec(data, IntSize::from_wh(width as u32, height as u32)?)
}

pub(crate) fn decode(handle: &Handle) -> Option<Pixmap> {
    if let Handle::Rgba {
        width,
        height,
        pixels,
        ..
    } = handle
    {
        let size = IntSize::from_wh(*width, *height)?;
        let mut pixmap = Pixmap::new(size.width(), size.height())?;
        if pixels.len() < pixmap.data().len() {
            return None;
        }
        for (dst, &src) in pixmap
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixels.as_chunks::<4>().0)
        {
            *dst = into_pixel(src);
        }
        return Some(pixmap);
    }
    let image = graphics::image::load(handle).ok()?;
    let size = IntSize::from_wh(image.width(), image.height())?;
    let mut data: Vec<u8> = image.into_raw().into();
    data.truncate(size.width() as usize * size.height() as usize * 4);
    for pixel in data.as_chunks_mut::<4>().0 {
        *pixel = into_pixel(*pixel);
    }
    Pixmap::from_vec(data, size)
}
