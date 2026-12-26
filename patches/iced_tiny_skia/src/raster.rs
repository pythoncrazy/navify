use crate::core::image::{Allocation, Error, Handle, Id, allocate};
use crate::core::{Rectangle, Size, Transformation};
use crate::engine::{
    blend_over, circle_cov, clip_rect, clipped, into_pixel, into_transform, round, rounded,
    rounded_rectangle,
};
use crate::graphics::{self, Image};

use image::metadata::Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
use image::{ImageDecoder, ImageReader};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::io::Cursor;
use tiny_skia::{FilterQuality, IntSize, Pixmap, PixmapMut, PixmapPaint};
use wide::{i16x8, u8x16, u16x8};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

const AGE: u64 = 180;
const CIRCLE: u32 = u32::MAX;
const SMALL_PX: u32 = 64 * 64;
const SMALL_BUDGET: usize = 1536 * 1024;
const POOL_MAX: usize = 8;
const POOL_MIN_BYTES: usize = 32 * 1024;
const POOL_BYTES: usize = 512 * 1024;
const POOL_IDLE: u64 = 30;

#[derive(Debug, Default)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

#[derive(Debug, Default)]
struct Cache {
    entries: FxHashMap<Id, (u64, Option<Entry>)>,
    frame: u64,
    scratch: Vec<u8>,
    pool: Vec<Vec<u8>>,
    pool_used: u64,
}

#[derive(Debug)]
struct Entry {
    size: Size<u32>,
    pixels: Option<Pixmap>,
    opaque: Option<bool>,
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
        let entry_size = match cache.entry(&image.handle) {
            Ok(entry) => entry.size,
            Err(_) => return false,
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
        let near_square = |w: u32, h: u32, raw: Rectangle| {
            w == h || (w.min(h) >= 4 && w.abs_diff(h) <= 1 && (raw.width - raw.height).abs() <= 1.0)
        };
        let circle = if width >= 1 && near_square(width, height, phys) && is_round(target_half) {
            let s = (phys.width.min(phys.height).round() as u32).clamp(1, width.max(height));
            Some((s, Rectangle::new(target.position(), Size::new(s as f32, s as f32)), (s, s)))
        } else if let Some(c) = frame.map(|_| *clip_bounds * scale)
            && vw >= 1
            && near_square(vw, vh, c)
            && centered
            && is_round((c.width.min(c.height) / 2.0).min(half))
        {
            let s = (c.width.min(c.height).round() as u32).clamp(1, vw.max(vh));
            Some((
                s,
                Rectangle::new(visible.position(), Size::new(s as f32, s as f32)),
                (width.max(s), height.max(s)),
            ))
        } else {
            None
        };

        // An upright image is scaled one time to its display size and
        // then copied to whole pixels. During a live resize, reuse an existing
        // scaled copy directly instead of decoding and shrinking on every step.
        let upright = image.rotation.0 == 0.0 && side >= 1.0 && width >= 1 && height >= 1;
        let in_range = width <= entry_size.width.saturating_mul(2)
            && height <= entry_size.height.saturating_mul(2);
        if upright && in_range {
            let (tag, key, dest, wanted, radii, crop) = match circle {
                Some((s, dest, wanted)) => {
                    (CIRCLE, (s, s, CIRCLE, [0; 4]), dest, wanted, [0.0; 4], Some(s))
                }
                None => (0, (width, height, 0, [0; 4]), target, (width, height), radii, None),
            };
            if fast
                && let Some((_, Some(entry))) = cache.entries.get(&image.handle.id())
                && entry.cached(key).is_none()
                && let Some((_, copy, opaque)) = entry.scaled.iter().find(|(k, ..)| k.2 == tag)
            {
                rounded(pixels, visible, radii, clip, |pixels| {
                    blit_scaled(pixels, dest, (copy, *opaque && tag != CIRCLE), image.opacity, clip);
                });
                return true;
            }
            let Some(scaled) = cache.fit(&image.handle, wanted, crop) else {
                return false;
            };
            if tag == CIRCLE {
                blit_circle(pixels, dest.x as i32, dest.y as i32, scaled, image.opacity, clip);
            } else {
                rounded(pixels, visible, radii, clip, |pixels| {
                    crate::text::blit(pixels, dest.x as i32, dest.y as i32, scaled, image.opacity, clip);
                });
            }
            return false;
        }

        let (rw, rh) = (phys.width.round() as u32, phys.height.round() as u32);
        let angle = image.rotation.0;
        let Some((_, Some(entry))) = cache.entries.get_mut(&image.handle.id()) else {
            return false;
        };
        if angle.is_finite() && angle != 0.0 && rw >= 1 && rh >= 1 && rw <= 1024 && rh <= 1024 {
            let rot_tag = angle.to_bits();
            let rot_half = rw.min(rh) as f32 / 2.0;
            let rot_radii = raw_radii.map(|r| if r > 0.0 { r.min(rot_half) } else { 0.0 });
            let radii_key = rot_radii.map(f32::to_bits);
            let center = physical.center();
            if fast
                && entry.cached((rw, rh, rot_tag, radii_key)).is_none()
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

    pub(crate) fn trim_offscreen<'a>(&mut self, shown: impl Iterator<Item = &'a Image>, fast: bool) {
        let shown: FxHashSet<Id> = shown
            .filter_map(|item| match item {
                Image::Raster { image, .. } => Some(image.handle.id()),
                _ => None,
            })
            .collect();
        let Cache {
            entries,
            frame,
            pool,
            ..
        } = self.cache.get_mut();
        let mut offscreen: Vec<(u64, Id, usize)> = Vec::new();
        let mut small_bytes = 0usize;
        for (id, (seen, entry)) in entries.iter_mut() {
            let visible = shown.contains(id);
            if visible {
                *seen = *frame;
                continue;
            }
            if fast {
                continue;
            }
            let keep = *seen + AGE > *frame;
            if let Some(entry) = entry {
                let mut i = 0;
                while i < entry.scaled.len() {
                    let ((w, h, ..), ..) = entry.scaled[i];
                    if keep && w.saturating_mul(h) <= SMALL_PX {
                        i += 1;
                    } else {
                        recycle_pixmap(pool, entry.scaled.swap_remove(i).1);
                    }
                }
                let bytes: usize = entry.scaled.iter().map(|(_, p, _)| p.data().len()).sum();
                if bytes > 0 {
                    small_bytes += bytes;
                    offscreen.push((*seen, *id, bytes));
                }
            }
        }
        if !fast && small_bytes > SMALL_BUDGET {
            offscreen.sort_unstable_by_key(|&(seen, ..)| seen);
            for (_, id, bytes) in offscreen {
                if small_bytes <= SMALL_BUDGET {
                    break;
                }
                if let Some((_, Some(entry))) = entries.get_mut(&id) {
                    for (_, p, _) in entry.scaled.drain(..) {
                        recycle_pixmap(pool, p);
                    }
                }
                small_bytes = small_bytes.saturating_sub(bytes);
            }
        }
    }

    pub(crate) fn trim_frame(&mut self) {
        let Cache {
            entries,
            frame,
            scratch,
            pool,
            pool_used,
        } = self.cache.get_mut();
        entries.retain(|_, (seen, entry)| {
            let keep = *seen + AGE > *frame;
            if let Some(entry) = entry {
                if !std::mem::take(&mut entry.keep)
                    && let Some(pixels) = entry.pixels.take()
                {
                    recycle_pixmap(pool, pixels);
                }
                if !keep {
                    for (_, p, _) in entry.scaled.drain(..) {
                        recycle_pixmap(pool, p);
                    }
                }
            }
            keep
        });
        if *frame > *pool_used + POOL_IDLE {
            pool.clear();
            pool.shrink_to_fit();
            scratch.clear();
            scratch.shrink_to_fit();
        }
        if entries.capacity() > 512 && entries.capacity() > entries.len() * 4 {
            entries.shrink_to_fit();
        }
        *frame += 1;
    }

    #[cfg(test)]
    pub fn trim_cache<'a>(&mut self, shown: impl Iterator<Item = &'a Image>, fast: bool) {
        self.trim_offscreen(shown, fast);
        self.trim_frame();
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
                opaque: None,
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
        let entry = self.entries.get_mut(&handle.id())?.1.as_mut()?;
        if entry.cached(key).is_none() {
            self.pool_used = self.frame;
            let fuse_circle = circle == Some(wanted.0) && wanted.0 == wanted.1;
            let step = |(sw, sh): (u32, u32)| match (sw / 2, sh / 2) {
                (w, h) if w < wanted.0 || h < wanted.1 => wanted,
                next => next,
            };
            let mut half: Option<Pixmap> = None;
            if (entry.size.width, entry.size.height) == wanted {
                let _ = entry.source(handle)?;
                half = if entry.keep { entry.pixels.clone() } else { entry.pixels.take() };
            } else if entry.pixels.is_none()
                && !entry.keep
                && let Some((sw, sh)) = decode_jpeg_into(handle, &mut self.scratch, POOL_BYTES)
            {
                #[cfg(test)]
                {
                    entry.decodes += 1;
                }
                entry.opaque = Some(true);
                let next = step((sw, sh));
                let raw = self.scratch[..sw as usize * sh as usize * 4].as_chunks::<4>().0;
                half = Some(shrink_raw(
                    raw,
                    (sw, sh),
                    next,
                    fuse_circle && next == wanted,
                    &mut self.pool,
                )?);
            }
            while half.as_ref().map(|p| (p.width(), p.height())) != Some(wanted) {
                let next_pixmap = {
                    let from = match &half {
                        Some(half) => half,
                        None => entry.source(handle)?,
                    };
                    let src = (from.width(), from.height());
                    let next = step(src);
                    let raw = from.data().as_chunks::<4>().0;
                    shrink_raw(raw, src, next, fuse_circle && next == wanted, &mut self.pool)?
                };
                if let Some(prev) = half.replace(next_pixmap) {
                    recycle_pixmap(&mut self.pool, prev);
                }
            }
            let mut half = half?;
            let opaque = entry.opaque.unwrap_or(false);
            if let Some(side) = circle
                && (!fuse_circle || (entry.size.width, entry.size.height) == wanted)
            {
                if half.width() != side || half.height() != side {
                    let (ox, oy) = ((half.width() - side) / 2, (half.height() - side) / 2);
                    let mut cropped = take_pixmap(&mut self.pool, side, side)?;
                    let (sw, cw) = (half.width() as usize * 4, side as usize * 4);
                    let (src, dst) = (half.data(), cropped.data_mut());
                    for y in 0..side as usize {
                        let s = (oy as usize + y) * sw + ox as usize * 4;
                        dst[y * cw..(y + 1) * cw].copy_from_slice(&src[s..s + cw]);
                    }
                    recycle_pixmap(&mut self.pool, half);
                    half = cropped;
                }
                mask_circle(&mut half);
            }
            entry.scaled.truncate(2);
            entry.scaled.insert(0, (key, half, opaque));
        }
        entry.cached(key)
    }
}

impl Entry {
    fn source(&mut self, handle: &Handle) -> Option<&Pixmap> {
        if self.pixels.is_none() {
            #[cfg(test)]
            {
                self.decodes += 1;
            }
            if let Some(pixmap) = decode_jpeg(handle) {
                self.opaque = Some(true);
                self.pixels = Some(pixmap);
            } else if let Some(pixmap) = decode(handle) {
                if self.opaque.is_none() {
                    self.opaque = Some(pixmap.pixels().iter().all(|p| p.alpha() == 255));
                }
                self.pixels = Some(pixmap);
            }
        }
        self.pixels.as_ref()
    }

    fn cached(&self, key: (u32, u32, u32, [u32; 4])) -> Option<(&Pixmap, bool)> {
        self.scaled
            .iter()
            .find(|(k, ..)| *k == key)
            .map(|(_, copy, opaque)| (copy, *opaque))
    }

    fn turned(
        &mut self,
        handle: &Handle,
        (w, h): (u32, u32),
        angle: f32,
        radii: [f32; 4],
    ) -> Option<(&Pixmap, bool)> {
        let key = (w, h, angle.to_bits(), radii.map(f32::to_bits));
        if self.cached(key).is_none() {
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
                let path = rounded_rectangle(Rectangle::with_size(Size::new(wf, hf)), radii)?;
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
        }
        self.cached(key)
    }
}

fn blit_scaled(
    pixels: &mut PixmapMut<'_>,
    target: Rectangle,
    (image, opaque): (&Pixmap, bool),
    opacity: f32,
    clip: Rectangle,
) {
    let scale = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
    let (tx, ty) = (target.x as i32, target.y as i32);
    let (tw, th) = (target.width as i32, target.height as i32);
    let (sw, sh) = (image.width() as usize, image.height() as usize);
    let Some((x0, x1, y0, y1)) = (scale > 0 && sw > 0 && sh > 0)
        .then(|| clip_rect(pixels, tx, ty, tw, th, clip))
        .flatten()
    else {
        return;
    };
    let (w, count) = (pixels.width() as usize, (x1 - x0) as usize);
    let src = image.data().as_chunks::<4>().0;
    let dst = pixels.data_mut().as_chunks_mut::<4>().0;
    let step_x = ((sw as u64) << 16) / tw as u64;
    let step_y = ((sh as u64) << 16) / th as u64;
    let start_x = u64::from(x0.abs_diff(tx)) * step_x + (step_x >> 1);
    let mut sy_acc = u64::from(y0.abs_diff(ty)) * step_y + (step_y >> 1);
    let (max_x, max_y) = (sw - 1, sh - 1);
    if scale == 256 && opaque {
        let mut prev: Option<(usize, usize)> = None;
        for row in y0..y1 {
            let sy = ((sy_acc >> 16) as usize).min(max_y);
            sy_acc += step_y;
            let d = row as usize * w + x0 as usize;
            if let Some((py, pd)) = prev
                && py == sy
            {
                dst.copy_within(pd..pd + count, d);
                continue;
            }
            prev = Some((sy, d));
            let src_row = &src[sy * sw..(sy + 1) * sw];
            let mut sx = start_x;
            let (quads, tail) = dst[d..d + count].as_chunks_mut::<4>();
            for out in quads {
                *out = [
                    src_row[((sx >> 16) as usize).min(max_x)],
                    src_row[(((sx + step_x) >> 16) as usize).min(max_x)],
                    src_row[(((sx + step_x * 2) >> 16) as usize).min(max_x)],
                    src_row[(((sx + step_x * 3) >> 16) as usize).min(max_x)],
                ];
                sx += step_x * 4;
            }
            for pixel in tail {
                *pixel = src_row[((sx >> 16) as usize).min(max_x)];
                sx += step_x;
            }
        }
        return;
    }
    for row in y0..y1 {
        let sy = ((sy_acc >> 16) as usize).min(max_y);
        sy_acc += step_y;
        let src_row = &src[sy * sw..(sy + 1) * sw];
        let d = row as usize * w + x0 as usize;
        let mut sx = start_x;
        for pixel in &mut dst[d..d + count] {
            let s = src_row[((sx >> 16) as usize).min(max_x)];
            sx += step_x;
            blend_over(pixel, s, scale);
        }
    }
}

fn with_circle_spans<R>(side: Option<u32>, f: impl FnOnce(&[(i32, i32, i32, i32)]) -> R) -> R {
    let Some(side) = side else {
        return f(&[]);
    };
    thread_local! {
        static SPANS: RefCell<(u32, Vec<(i32, i32, i32, i32)>)> =
            const { RefCell::new((0, Vec::new())) };
    }
    SPANS.with_borrow_mut(|(cached, table)| {
        if *cached != side {
            table.clear();
            let s = side as i32;
            table.reserve(side as usize);
            let r = side as f32 / 2.0;
            let out_r2 = (r + 0.5) * (r + 0.5);
            let in_r2 = if r > 0.5 { (r - 0.5) * (r - 0.5) } else { -1.0 };
            let ceil_pos = |v: f32| {
                let v = v.max(0.0);
                (v as i32) + i32::from((v as i32 as f32) < v)
            };
            for ry in 0..s {
                let dy = ry as f32 + 0.5 - r;
                let dy2 = dy * dy;
                if dy2 >= out_r2 {
                    table.push((0, 0, 0, 0));
                    continue;
                }
                let dx_out = (out_r2 - dy2).sqrt();
                let out0 = ((r - 0.5 - dx_out).max(0.0) as i32).min(s);
                let out1 = ceil_pos(r + 0.5 + dx_out).clamp(out0, s);
                let (in0, in1) = if dy2 < in_r2 {
                    let dx_in = (in_r2 - dy2).sqrt();
                    let mut a = ceil_pos(r - 0.5 - dx_in).clamp(out0, out1);
                    let mut b = ((r - 0.5 + dx_in).max(0.0) as i32 + 1).clamp(a, out1);
                    while a < b && (a as f32 + 0.5 - r).powi(2) + dy2 > in_r2 {
                        a += 1;
                    }
                    while b > a && ((b - 1) as f32 + 0.5 - r).powi(2) + dy2 > in_r2 {
                        b -= 1;
                    }
                    (a, b)
                } else {
                    (out1, out1)
                };
                table.push((out0, in0, in1, out1));
            }
            *cached = side;
        }
        f(table)
    })
}

fn mask_circle_row(row: &mut [[u8; 4]], y: usize, (out0, in0, in1, out1): (i32, i32, i32, i32)) {
    let r = row.len() as f32 / 2.0;
    let dy = y as f32 + 0.5 - r;
    let dy2 = dy * dy;
    row[..out0 as usize].fill([0; 4]);
    row[out1 as usize..].fill([0; 4]);
    for x in (out0..in0).chain(in1..out1) {
        let dx = x as f32 + 0.5 - r;
        let cov = circle_cov(dx * dx + dy2, r);
        let pixel = &mut row[x as usize];
        if cov == 0.0 {
            *pixel = [0; 4];
        } else if cov < 1.0 {
            let k = (cov * 255.0).round() as u32;
            *pixel = pixel.map(|c| ((u32::from(c) * k + 127) / 255) as u8);
        }
    }
}

pub(crate) fn mask_circle(pixmap: &mut Pixmap) {
    let w = pixmap.width() as usize;
    debug_assert_eq!(pixmap.width(), pixmap.height());
    let data = pixmap.data_mut().as_chunks_mut::<4>().0;
    with_circle_spans(Some(w as u32), |spans| {
        for (y, (row, &span)) in data.chunks_exact_mut(w).zip(spans).enumerate() {
            if span.0 >= span.3 {
                row.fill([0; 4]);
            } else {
                mask_circle_row(row, y, span);
            }
        }
    });
}

pub(crate) fn blit_circle(
    pixels: &mut PixmapMut<'_>,
    x: i32,
    y: i32,
    (image, opaque): (&Pixmap, bool),
    opacity: f32,
    clip: Rectangle,
) {
    let scale = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
    let side = image.width() as i32;
    let Some((x0, x1, y0, y1)) = (scale > 0 && side == image.height() as i32)
        .then(|| clip_rect(pixels, x, y, side, side, clip))
        .flatten()
    else {
        return;
    };
    let w = pixels.width() as usize;
    let src = image.data().as_chunks::<4>().0;
    let dst = pixels.data_mut().as_chunks_mut::<4>().0;
    let (cx0, cx1) = (x0 - x, x1 - x);
    let copy_interior = scale == 256 && opaque;
    with_circle_spans(Some(side as u32), |spans| {
        for row in y0..y1 {
            let ry = (row - y) as usize;
            let (out0, in0, in1, out1) = spans[ry];
            let (a, d) = (out0.max(cx0), out1.min(cx1));
            if a >= d {
                continue;
            }
            let (s_base, d_base) = (ry * side as usize, row as usize * w);
            if copy_interior {
                let (b, c) = (in0.clamp(a, d), in1.clamp(a, d));
                for i in (a..b).chain(c..d) {
                    blend_over(&mut dst[d_base + (x + i) as usize], src[s_base + i as usize], 256);
                }
                if b < c {
                    let (s0, d0, n) =
                        (s_base + b as usize, d_base + (x + b) as usize, (c - b) as usize);
                    dst[d0..d0 + n].copy_from_slice(&src[s0..s0 + n]);
                }
            } else {
                let (s0, d0, n) = (s_base + a as usize, d_base + (x + a) as usize, (d - a) as usize);
                for (&s, dst) in src[s0..s0 + n].iter().zip(&mut dst[d0..d0 + n]) {
                    blend_over(dst, s, scale);
                }
            }
        }
    });
}

fn recycle_pixmap(pool: &mut Vec<Vec<u8>>, pixmap: Pixmap) {
    let buf = pixmap.take();
    let cap = buf.capacity();
    if (POOL_MIN_BYTES..=POOL_BYTES).contains(&cap) {
        if pool.len() >= POOL_MAX {
            let _ = pool.remove(0);
        }
        pool.push(buf);
    }
}

fn take_pixmap(pool: &mut Vec<Vec<u8>>, width: u32, height: u32) -> Option<Pixmap> {
    let size = IntSize::from_wh(width, height)?;
    let len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if let Some(i) = pool
        .iter()
        .position(|b| b.len() == len)
        .or_else(|| pool.iter().position(|b| b.capacity() >= len && b.capacity() <= len * 2))
    {
        let mut buf = pool.swap_remove(i);
        buf.resize(len, 0);
        return Pixmap::from_vec(buf, size);
    }
    Pixmap::new(width, height)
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
#[cfg(test)]
pub(crate) fn shrink(from: &Pixmap, width: u32, height: u32) -> Option<Pixmap> {
    let raw = from.data().as_chunks::<4>().0;
    shrink_raw(raw, (from.width(), from.height()), (width, height), false, &mut Vec::new())
}

#[inline(never)]
fn shrink_raw(
    source: &[[u8; 4]],
    (src_w, src_h): (u32, u32),
    (width, height): (u32, u32),
    circle: bool,
    pool: &mut Vec<Vec<u8>>,
) -> Option<Pixmap> {
    let mut to = take_pixmap(pool, width, height)?;
    let (from_w, to_w) = (src_w as usize, width as usize);
    let dst = to.data_mut().as_chunks_mut::<4>().0;
    thread_local! {
        static BUF: RefCell<(Vec<(usize, usize, [i16; 4])>, Vec<[i16; 4]>)> =
            const { RefCell::new((Vec::new(), Vec::new())) };
    }
    let (mut columns, mut mid) = BUF.with_borrow_mut(std::mem::take);
    columns.clear();
    columns.extend(taps(src_w, width).map(|(x0, x1, fx)| {
        (x0, x1, [(fx * 32768.0).round().clamp(0.0, 32767.0) as i16; 4])
    }));
    mid.resize(from_w, [0; 4]);
    let c32 = i16x8::splat(32);
    with_circle_spans(circle.then_some(width), |spans| {
        for (row_y, (line, (y0, y1, fy))) in dst
            .chunks_exact_mut(to_w)
            .zip(taps(src_h, height))
            .enumerate()
        {
            let span = spans.get(row_y).copied();
            let (x_start, x_end) =
                span.map_or((0, to_w), |(o0, _, _, o1)| (o0 as usize, o1 as usize));
            if x_start >= x_end {
                line.fill([0; 4]);
                continue;
            }
            let s0 = columns[x_start].0;
            let s1 = (columns[x_end - 1].1 + 1).min(from_w);
            let top = &source[y0 * from_w + s0..y0 * from_w + s1];
            let bot = &source[y1 * from_w + s0..y1 * from_w + s1];
            let wy = (fy * 32768.0).round().clamp(0.0, 32767.0) as i16;
            let wy_v = i16x8::splat(wy);
            let (mid_q, mid_t) = mid[s0..s1].as_chunks_mut::<4>();
            let (top_q, top_t) = top.as_chunks::<4>();
            let (bot_q, bot_t) = bot.as_chunks::<4>();
            for ((m, t), b) in mid_q.iter_mut().zip(top_q).zip(bot_q) {
                let tv = u8x16::from(bytemuck::cast::<[[u8; 4]; 4], [u8; 16]>(*t));
                let bv = u8x16::from(bytemuck::cast::<[[u8; 4]; 4], [u8; 16]>(*b));
                let t_lo = u16x8::from_u8x16_low(tv).cast_signed();
                let b_lo = u16x8::from_u8x16_low(bv).cast_signed();
                let t_hi = u16x8::from_u8x16_high(tv).cast_signed();
                let b_hi = u16x8::from_u8x16_high(bv).cast_signed();
                let lo = (t_lo << 6_i16) + ((b_lo - t_lo) << 7_i16).mul_keep_high(wy_v);
                let hi = (t_hi << 6_i16) + ((b_hi - t_hi) << 7_i16).mul_keep_high(wy_v);
                let [a, b]: [[i16; 4]; 2] = bytemuck::cast(lo);
                let [c, d]: [[i16; 4]; 2] = bytemuck::cast(hi);
                *m = [a, b, c, d];
            }
            for ((m, t), b) in mid_t.iter_mut().zip(top_t).zip(bot_t) {
                *m = std::array::from_fn(|k| {
                    let (tv, bv) = (i32::from(t[k]), i32::from(b[k]));
                    ((tv << 6) + (((bv - tv) << 7) * i32::from(wy) >> 16)) as i16
                });
            }
            let sample2 = |c0: (usize, usize, [i16; 4]), c1: (usize, usize, [i16; 4])| {
                let p0: i16x8 = bytemuck::cast([mid[c0.0], mid[c1.0]]);
                let p1: i16x8 = bytemuck::cast([mid[c0.1], mid[c1.1]]);
                let w: i16x8 = bytemuck::cast([c0.2, c1.2]);
                let diff = p1 - p0;
                (p0 + (diff + diff).mul_keep_high(w) + c32) >> 6_i16
            };
            let (out_q, out_t) = line[x_start..x_end].as_chunks_mut::<4>();
            let (col_q, col_t) = columns[x_start..x_end].as_chunks::<4>();
            for (out, &[c0, c1, c2, c3]) in out_q.iter_mut().zip(col_q) {
                *out = bytemuck::cast(
                    u8x16::narrow_i16x8(sample2(c0, c1), sample2(c2, c3)).to_array(),
                );
            }
            for (pixel, &(x0, x1, wx)) in out_t.iter_mut().zip(col_t) {
                let (a, b) = (mid[x0], mid[x1]);
                *pixel = std::array::from_fn(|k| {
                    let (av, bv) = (i32::from(a[k]), i32::from(b[k]));
                    ((av + (((bv - av) << 1) * i32::from(wx[0]) >> 16) + 32) >> 6).clamp(0, 255)
                        as u8
                });
            }
            if let Some(span) = span {
                mask_circle_row(line, row_y, span);
            }
        }
    });
    if columns.capacity() <= 2048 && mid.capacity() <= 2048 {
        BUF.with_borrow_mut(|slot| *slot = (columns, mid));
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

fn decode_jpeg_into(handle: &Handle, out: &mut Vec<u8>, max_bytes: usize) -> Option<(u32, u32)> {
    let Handle::Bytes(_, bytes) = handle else {
        return None;
    };
    let options = DecoderOptions::default()
        .set_strict_mode(false)
        .jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&bytes[..]), options);
    decoder.decode_headers().ok()?;
    if decoder.input_colorspace() != Some(ColorSpace::YCbCr) || decoder.exif().is_some() {
        return None;
    }
    let (width, height) = decoder.dimensions()?;
    let len = width.checked_mul(height)?.checked_mul(4)?;
    if len > max_bytes {
        return None;
    }
    out.resize(len, 0);
    decoder.decode_into(&mut out[..len]).ok()?;
    Some((width as u32, height as u32))
}

// The same pixels as `decode` gives, with no copy between the formats. A
// photo with EXIF data can be turned, so it uses `decode`.
pub(crate) fn decode_jpeg(handle: &Handle) -> Option<Pixmap> {
    let mut data = Vec::new();
    let (width, height) = decode_jpeg_into(handle, &mut data, usize::MAX)?;
    Pixmap::from_vec(data, IntSize::from_wh(width, height)?)
}

pub(crate) fn decode(handle: &Handle) -> Option<Pixmap> {
    let (size, mut data) = match handle {
        Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } => {
            let size = IntSize::from_wh(*width, *height)?;
            let len = size.width() as usize * size.height() as usize * 4;
            (size, pixels.get(..len)?.to_vec())
        }
        _ => {
            let image = graphics::image::load(handle).ok()?;
            let size = IntSize::from_wh(image.width(), image.height())?;
            let mut data: Vec<u8> = image.into_raw().into();
            data.truncate(size.width() as usize * size.height() as usize * 4);
            (size, data)
        }
    };
    for pixel in data.as_chunks_mut::<4>().0 {
        *pixel = into_pixel(*pixel);
    }
    Pixmap::from_vec(data, size)
}
