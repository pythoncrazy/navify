use crate::core::image::{Allocation, Error, Handle, Id, allocate};
use crate::core::{Point, Rectangle, Size, Transformation};
use crate::engine::{
    blend_over, circle_cov, clip_rect, clipped, into_pixel, into_transform, now_sec, round,
    rounded, rounded_rectangle, scale_alpha,
};
use crate::graphics::{self, Image};

use image::metadata::Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
use image::{ImageDecoder, ImageReader};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::io::Cursor;
use tiny_skia::{
    FillRule, FilterQuality, IntSize, Paint, Pattern, Pixmap, PixmapMut, PixmapPaint, SpreadMode,
    Transform,
};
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
const POOL_IDLE: u64 = 15;
const POOL_IDLE_SECS: u32 = 5;
const ENTRY_IDLE_SECS: u32 = 30;

type ScaleKey = (u32, u32, u32, [u32; 4]);

#[derive(Debug, Default)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

#[derive(Debug, Default)]
struct Cache {
    entries: FxHashMap<Id, (u64, u32, Option<Entry>)>,
    frame: u64,
    scratch: Vec<u8>,
    pool: Vec<Vec<u8>>,
    pool_used: u64,
    pool_used_sec: u32,
}

#[derive(Debug, Default)]
struct Entry {
    size: Size<u32>,
    pixels: Option<Pixmap>,
    opaque: Option<bool>,
    scaled: Vec<(ScaleKey, Pixmap, bool)>,
    keep: bool,
}

impl Pipeline {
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
        let Some(clip) = frame.map_or(Some(clip), |f| clip.intersection(&f)) else {
            return false;
        };
        if !physical.intersects(&clip) {
            return false;
        }
        let cache = self.cache.get_mut();
        let Ok(entry_size) = cache.entry(&image.handle).map(|e| e.size) else {
            return false;
        };

        let phys = *bounds * scale;
        let target = round(phys);
        let visible = frame
            .and_then(|f| target.intersection(&f))
            .unwrap_or(target);
        let side = visible.width.min(visible.height);
        let raw_radii = <[f32; 4]>::from(image.border_radius * scale.scale_factor());
        let radii = raw_radii.map(|r| r.min(side / 2.0));
        let (width, height) = (target.width as u32, target.height as u32);
        let in_range = width <= entry_size.width.saturating_mul(2)
            && height <= entry_size.height.saturating_mul(2);
        if image.rotation.0 == 0.0 && side >= 1.0 && width >= 1 && height >= 1 && in_range {
            let mid = |a: f32, b: f32, w: u32, vw: u32| {
                a >= b && ((a - b) as u32).abs_diff(w.saturating_sub(vw) / 2) <= 1
            };
            let circle = [
                Some((target, phys, false)),
                (frame.is_some()
                    && mid(visible.x, target.x, width, visible.width as u32)
                    && mid(visible.y, target.y, height, visible.height as u32))
                .then(|| (visible, *clip_bounds * scale, true)),
            ]
            .into_iter()
            .flatten()
            .find_map(|(r, raw, cropped)| {
                let (w, h, s_min) = (r.width as u32, r.height as u32, raw.width.min(raw.height));
                let lim = (s_min / 2.0).min(r.width.min(r.height) / 2.0);
                let sq = w == h
                    || (w.min(h) >= 4
                        && w.abs_diff(h) <= 1
                        && (raw.width - raw.height).abs() <= 1.0);
                let full = lim > 0.0 && raw_radii.iter().all(|&rad| rad > 0.0 && rad + 1e-3 >= lim);
                (w >= 1 && sq && full).then(|| {
                    let s = (s_min.round() as u32).clamp(1, w.max(h));
                    let wanted = if cropped {
                        (width.max(s), height.max(s))
                    } else {
                        (s, s)
                    };
                    (
                        s,
                        Rectangle::new(r.position(), Size::new(s as f32, s as f32)),
                        wanted,
                    )
                })
            });
            let (tag, dest, wanted, radii, crop) = match circle {
                Some((s, dest, wanted)) => (CIRCLE, dest, wanted, [0.0; 4], Some(s)),
                None => (0, target, (width, height), radii, None),
            };
            let key = (crop.unwrap_or(width), crop.unwrap_or(height), tag, [0; 4]);
            if fast
                && let Some((.., Some(entry))) = cache.entries.get(&image.handle.id())
                && entry.cached(key).is_none()
                && let Some((_, copy, opaque)) = entry.scaled.iter().find(|(k, ..)| k.2 == tag)
            {
                rounded(pixels, visible, radii, clip, |p| {
                    blit_scaled(
                        p,
                        dest,
                        (copy, *opaque && tag != CIRCLE),
                        image.opacity,
                        clip,
                    );
                });
                return true;
            }
            let Some(scaled) = cache.fit(&image.handle, wanted, crop) else {
                return false;
            };
            let pos = (dest.x as i32, dest.y as i32);
            if tag == CIRCLE {
                blit_circle(pixels, pos, scaled, image.opacity, clip);
            } else {
                rounded(pixels, visible, radii, clip, |p| {
                    crate::text::blit(p, pos, scaled, image.opacity, clip);
                });
            }
            return false;
        }

        let (rw, rh) = (phys.width.round() as u32, phys.height.round() as u32);
        let angle = image.rotation.0;
        let Some((.., Some(entry))) = cache.entries.get_mut(&image.handle.id()) else {
            return false;
        };
        let center = physical.center();
        if angle.is_finite() && angle != 0.0 && (1..=1024).contains(&rw) && (1..=1024).contains(&rh)
        {
            let tag = angle.to_bits();
            let half = rw.min(rh) as f32 / 2.0;
            let rot_radii = raw_radii.map(|r| if r > 0.0 { r.min(half) } else { 0.0 });
            let key = (rw, rh, tag, rot_radii.map(f32::to_bits));
            if fast
                && entry.cached(key).is_none()
                && let Some((_, copy, opaque)) = entry.scaled.iter().find(|(k, ..)| k.2 == tag)
            {
                let (tw, th) = turned_size(rw, rh, angle);
                let rect = Rectangle::new(
                    Point::new((center.x - tw / 2.0).round(), (center.y - th / 2.0).round()),
                    Size::new(tw, th),
                );
                blit_scaled(pixels, rect, (copy, *opaque), image.opacity, clip);
                return true;
            }
            let Some(turned) = entry.turned(&image.handle, (rw, rh), angle, rot_radii) else {
                return false;
            };
            let pos = (
                (center.x - turned.0.width() as f32 / 2.0).round() as i32,
                (center.y - turned.0.height() as f32 / 2.0).round() as i32,
            );
            crate::text::blit(pixels, pos, turned, image.opacity, clip);
            return false;
        }

        entry.keep = true;
        let Some(source) = entry.source(&image.handle) else {
            return false;
        };
        let tf = into_transform(scale)
            .post_rotate_at(angle.to_degrees(), center.x, center.y)
            .pre_translate(bounds.x, bounds.y)
            .pre_scale(
                bounds.width / source.width() as f32,
                bounds.height / source.height() as f32,
            );
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            opacity: image.opacity,
            ..Default::default()
        };
        rounded(pixels, visible, radii, clip, |p| {
            clipped(p, physical, clip, |p| {
                let _ = p.draw_pixmap(0, 0, source.as_ref(), &paint, tf, None);
            });
        });
        false
    }

    pub(crate) fn trim_offscreen<'a>(
        &mut self,
        shown: impl Iterator<Item = &'a Image>,
        fast: bool,
    ) {
        let shown: FxHashSet<Id> = shown
            .filter_map(|item| match item {
                Image::Raster { image, .. } => Some(image.handle.id()),
                _ => None,
            })
            .collect();
        let c = self.cache.get_mut();
        let sec = now_sec();
        if sec.saturating_sub(c.pool_used_sec) >= POOL_IDLE_SECS {
            c.clear_buffers();
        }
        let (mut offscreen, mut small_bytes) = (Vec::new(), 0usize);
        for (id, (seen, seen_sec, entry)) in &mut c.entries {
            if shown.contains(id) {
                (*seen, *seen_sec) = (c.frame, sec);
                continue;
            }
            let (false, Some(entry)) = (fast, entry) else {
                continue;
            };
            let keep = *seen + AGE > c.frame && sec.saturating_sub(*seen_sec) < ENTRY_IDLE_SECS;
            for (_, p, _) in entry.scaled.extract_if(.., |((w, h, ..), ..)| {
                !(keep && w.saturating_mul(*h) <= SMALL_PX)
            }) {
                if keep {
                    recycle_pixmap(&mut c.pool, p);
                }
            }
            let bytes: usize = entry.scaled.iter().map(|(_, p, _)| p.data().len()).sum();
            if bytes > 0 {
                small_bytes += bytes;
                offscreen.push((*seen, *id, bytes));
            }
        }
        if small_bytes > SMALL_BUDGET {
            offscreen.sort_unstable_by_key(|&(seen, ..)| seen);
            for (_, id, bytes) in offscreen {
                if small_bytes <= SMALL_BUDGET {
                    break;
                }
                if let Some((.., Some(entry))) = c.entries.get_mut(&id) {
                    entry
                        .scaled
                        .drain(..)
                        .for_each(|(_, p, _)| recycle_pixmap(&mut c.pool, p));
                }
                small_bytes = small_bytes.saturating_sub(bytes);
            }
        }
    }

    pub(crate) fn trim_frame(&mut self) {
        let c = self.cache.get_mut();
        let sec = now_sec();
        c.entries.retain(|_, (seen, seen_sec, entry)| {
            let keep = *seen + AGE > c.frame && sec.saturating_sub(*seen_sec) < ENTRY_IDLE_SECS;
            if let Some(e) = entry {
                if !std::mem::take(&mut e.keep)
                    && let Some(p) = e.pixels.take()
                {
                    recycle_pixmap(&mut c.pool, p);
                }
                if !keep {
                    e.scaled.clear();
                }
            }
            keep
        });
        if c.frame > c.pool_used + POOL_IDLE
            || sec.saturating_sub(c.pool_used_sec) >= POOL_IDLE_SECS
        {
            c.clear_buffers();
        }
        if c.entries.capacity() > 128 && c.entries.capacity() > c.entries.len() * 4 {
            c.entries.shrink_to_fit();
        }
        c.frame += 1;
    }
}

impl Cache {
    fn clear_buffers(&mut self) {
        self.pool = Vec::new();
        self.scratch = Vec::new();
    }

    fn entry(&mut self, handle: &Handle) -> Result<&mut Entry, Error> {
        let load = || {
            let size = match handle {
                Handle::Rgba { width, height, .. } => Size::new(*width, *height),
                Handle::Bytes(_, bytes) => measure(bytes)?,
                Handle::Path(..) => unreachable!("Navify draws no image files"),
            };
            Some(Entry {
                size,
                ..Default::default()
            })
        };
        let sec = now_sec();
        let (seen, seen_sec, entry) = self
            .entries
            .entry(handle.id())
            .or_insert_with(|| (0, sec, load()));
        (*seen, *seen_sec) = (self.frame, sec);
        entry.as_mut().ok_or(Error::Empty)
    }

    fn fit(
        &mut self,
        handle: &Handle,
        wanted: (u32, u32),
        circle: Option<u32>,
    ) -> Option<(&Pixmap, bool)> {
        let key = match circle {
            Some(s) => (s, s, CIRCLE, [0; 4]),
            None => (wanted.0, wanted.1, 0, [0; 4]),
        };
        let sec = now_sec();
        let entry = self.entries.get_mut(&handle.id())?.2.as_mut()?;
        if entry.cached(key).is_none() {
            (self.pool_used, self.pool_used_sec) = (self.frame, sec);
            let fuse = circle == Some(wanted.0) && wanted.0 == wanted.1;
            let step_from = |raw: &[[u8; 4]], src: (u32, u32), pool: &mut Vec<Vec<u8>>| {
                let next = match (src.0 / 2, src.1 / 2) {
                    (w, h) if w < wanted.0 || h < wanted.1 => wanted,
                    next => next,
                };
                shrink_raw(raw, src, next, fuse && next == wanted, pool)
            };
            let mut half = if (entry.size.width, entry.size.height) == wanted {
                let _ = entry.source(handle)?;
                if entry.keep {
                    entry.pixels.clone()
                } else {
                    entry.pixels.take()
                }
            } else if entry.pixels.is_none()
                && !entry.keep
                && let Some(src) = decode_jpeg_into(handle, &mut self.scratch, POOL_BYTES)
            {
                entry.opaque = Some(true);
                let raw = self.scratch[..src.0 as usize * src.1 as usize * 4]
                    .as_chunks::<4>()
                    .0;
                Some(step_from(raw, src, &mut self.pool)?)
            } else {
                None
            };
            while half.as_ref().map(|p| (p.width(), p.height())) != Some(wanted) {
                let from = match &half {
                    Some(p) => p,
                    None => entry.source(handle)?,
                };
                let pix = step_from(
                    from.data().as_chunks::<4>().0,
                    (from.width(), from.height()),
                    &mut self.pool,
                )?;
                if let Some(prev) = half.replace(pix) {
                    recycle_pixmap(&mut self.pool, prev);
                }
            }
            let mut half = half?;
            let opaque = entry.opaque.unwrap_or(false);
            if let Some(side) = circle
                && (!fuse || (entry.size.width, entry.size.height) == wanted)
            {
                if (half.width(), half.height()) != (side, side) {
                    let (ox, oy) = ((half.width() - side) / 2, (half.height() - side) / 2);
                    let mut cropped = take_pixmap(&mut self.pool, side, side)?;
                    let (sw, cw) = (half.width() as usize * 4, side as usize * 4);
                    for (y, dst) in cropped.data_mut().chunks_exact_mut(cw).enumerate() {
                        let s = (oy as usize + y) * sw + ox as usize * 4;
                        dst.copy_from_slice(&half.data()[s..s + cw]);
                    }
                    recycle_pixmap(&mut self.pool, half);
                    half = cropped;
                }
                let w = half.width() as usize;
                let data = half.data_mut().as_chunks_mut::<4>().0;
                with_circle_spans(Some(side), |spans| {
                    for (y, (row, &span)) in data.chunks_exact_mut(w).zip(spans).enumerate() {
                        mask_circle_row(row, y, span);
                    }
                });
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
            let mut data = Vec::new();
            if let Some((w, h)) = decode_jpeg_into(handle, &mut data, usize::MAX)
                && let Some(p) = IntSize::from_wh(w, h).and_then(|s| Pixmap::from_vec(data, s))
            {
                (self.opaque, self.pixels) = (Some(true), Some(p));
            } else if let Some(p) = decode(handle) {
                let _ = self
                    .opaque
                    .get_or_insert_with(|| p.pixels().iter().all(|c| c.alpha() == 255));
                self.pixels = Some(p);
            }
        }
        self.pixels.as_ref()
    }

    fn cached(&self, key: ScaleKey) -> Option<(&Pixmap, bool)> {
        self.scaled
            .iter()
            .find(|(k, ..)| *k == key)
            .map(|(_, p, o)| (p, *o))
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
            let (tw, th) = turned_size(w, h, angle);
            let (mut rw, mut rh) = (tw as u32, th as u32);
            rw += u32::from(rw % 2 != w % 2);
            rh += u32::from(rh % 2 != h % 2);
            let mut pixmap = Pixmap::new(rw, rh)?;
            let (cx, cy) = (rw as f32 / 2.0, rh as f32 / 2.0);
            let scale =
                Transform::from_scale(wf / source.width() as f32, hf / source.height() as f32);
            let rotate = Transform::from_translate(cx - wf / 2.0, cy - hf / 2.0).post_rotate_at(
                angle.to_degrees(),
                cx,
                cy,
            );
            let path = rounded_rectangle(Rectangle::with_size(Size::new(wf, hf)), radii)?;
            let paint = Paint {
                shader: Pattern::new(
                    source.as_ref(),
                    SpreadMode::Pad,
                    FilterQuality::Bilinear,
                    1.0,
                    scale,
                ),
                anti_alias: true,
                ..Default::default()
            };
            pixmap.fill_path(&path, &paint, FillRule::EvenOdd, rotate, None);
            self.scaled.truncate(2);
            self.scaled.insert(0, (key, pixmap, false));
        }
        self.cached(key)
    }
}

fn turned_size(w: u32, h: u32, angle: f32) -> (f32, f32) {
    let ((wf, hf), (sin, cos)) = ((w as f32, h as f32), angle.sin_cos());
    (
        (wf * cos.abs() + hf * sin.abs()).ceil() + 2.0,
        (wf * sin.abs() + hf * cos.abs()).ceil() + 2.0,
    )
}

fn blit_scaled(
    pixels: &mut PixmapMut<'_>,
    target: Rectangle,
    (image, opaque): (&Pixmap, bool),
    opacity: f32,
    clip: Rectangle,
) {
    let ((tx, ty), (tw, th)) = (
        (target.x as i32, target.y as i32),
        (target.width as i32, target.height as i32),
    );
    let (sw, sh) = (image.width() as usize, image.height() as usize);
    let Some((scale, x0, x1, y0, y1)) = (sw > 0 && sh > 0)
        .then(|| clip_rect(pixels, (tx, ty), (tw, th), opacity, clip))
        .flatten()
    else {
        return;
    };
    let (w, count) = (pixels.width() as usize, (x1 - x0) as usize);
    let (src, dst) = (
        image.data().as_chunks::<4>().0,
        pixels.data_mut().as_chunks_mut::<4>().0,
    );
    let (step_x, step_y) = (
        ((sw as u64) << 16) / tw as u64,
        ((sh as u64) << 16) / th as u64,
    );
    let start_x = u64::from(x0.abs_diff(tx)) * step_x + (step_x >> 1);
    let mut sy_acc = u64::from(y0.abs_diff(ty)) * step_y + (step_y >> 1);
    let (max_x, max_y, copy) = (sw - 1, sh - 1, scale == 256 && opaque);
    let mut prev: Option<(usize, usize)> = None;
    for row in y0..y1 {
        let sy = ((sy_acc >> 16) as usize).min(max_y);
        sy_acc += step_y;
        let d = row as usize * w + x0 as usize;
        if copy
            && let Some((py, pd)) = prev
            && py == sy
        {
            dst.copy_within(pd..pd + count, d);
            continue;
        }
        prev = Some((sy, d));
        let src_row = &src[sy * sw..(sy + 1) * sw];
        let mut sx = start_x;
        for pixel in &mut dst[d..d + count] {
            let s = src_row[((sx >> 16) as usize).min(max_x)];
            sx += step_x;
            if copy {
                *pixel = s;
            } else {
                blend_over(pixel, s, scale);
            }
        }
    }
}

fn with_circle_spans<R>(side: Option<u32>, f: impl FnOnce(&[(i32, i32, i32, i32)]) -> R) -> R {
    let Some(side) = side else {
        return f(&[]);
    };
    thread_local! {
        static SPANS: RefCell<(u32, Vec<(i32, i32, i32, i32)>)> = const { RefCell::new((0, Vec::new())) };
    }
    SPANS.with_borrow_mut(|(cached, table)| {
        if *cached != side {
            table.clear();
            let (s, r) = (side as i32, side as f32 / 2.0);
            let out_r2 = (r + 0.5).powi(2);
            let in_r2 = if r > 0.5 { (r - 0.5).powi(2) } else { -1.0 };
            table.extend((0..s).map(|ry| {
                let dy2 = (ry as f32 + 0.5 - r).powi(2);
                if dy2 >= out_r2 {
                    return (0, 0, 0, 0);
                }
                let dx_out = (out_r2 - dy2).sqrt();
                let out0 = ((r - 0.5 - dx_out).max(0.0) as i32).min(s);
                let out1 = ((r + 0.5 + dx_out).max(0.0).ceil() as i32).clamp(out0, s);
                if dy2 >= in_r2 {
                    return (out0, out1, out1, out1);
                }
                let dx_in = (in_r2 - dy2).sqrt();
                let mut a = ((r - 0.5 - dx_in).max(0.0).ceil() as i32).clamp(out0, out1);
                let mut b = ((r - 0.5 + dx_in).max(0.0) as i32 + 1).clamp(a, out1);
                while a < b && (a as f32 + 0.5 - r).powi(2) + dy2 > in_r2 {
                    a += 1;
                }
                while b > a && ((b - 1) as f32 + 0.5 - r).powi(2) + dy2 > in_r2 {
                    b -= 1;
                }
                (out0, a, b, out1)
            }));
            *cached = side;
        }
        f(table)
    })
}

fn mask_circle_row(row: &mut [[u8; 4]], y: usize, (out0, in0, in1, out1): (i32, i32, i32, i32)) {
    if out0 >= out1 {
        row.fill([0; 4]);
        return;
    }
    let r = row.len() as f32 / 2.0;
    let dy2 = (y as f32 + 0.5 - r).powi(2);
    row[..out0 as usize].fill([0; 4]);
    row[out1 as usize..].fill([0; 4]);
    for x in (out0..in0).chain(in1..out1) {
        let cov = circle_cov((x as f32 + 0.5 - r).powi(2) + dy2, r);
        row[x as usize] = scale_alpha(row[x as usize], cov);
    }
}

fn blit_circle(
    pixels: &mut PixmapMut<'_>,
    (x, y): (i32, i32),
    (image, opaque): (&Pixmap, bool),
    opacity: f32,
    clip: Rectangle,
) {
    let side = image.width() as i32;
    let Some((scale, x0, x1, y0, y1)) = (side == image.height() as i32)
        .then(|| clip_rect(pixels, (x, y), (side, side), opacity, clip))
        .flatten()
    else {
        return;
    };
    let (w, copy) = (pixels.width() as usize, scale == 256 && opaque);
    let (src, dst) = (
        image.data().as_chunks::<4>().0,
        pixels.data_mut().as_chunks_mut::<4>().0,
    );
    let (cx0, cx1) = (x0 - x, x1 - x);
    with_circle_spans(Some(side as u32), |spans| {
        for row in y0..y1 {
            let ry = (row - y) as usize;
            let (out0, in0, in1, out1) = spans[ry];
            let (a, d) = (out0.max(cx0), out1.min(cx1));
            if a >= d {
                continue;
            }
            let (srow, drow) = (&src[ry * side as usize..], &mut dst[row as usize * w..]);
            let (b, c) = if copy {
                (in0.clamp(a, d), in1.clamp(a, d))
            } else {
                (d, d)
            };
            for i in (a..b).chain(c..d) {
                blend_over(&mut drow[(x + i) as usize], srow[i as usize], scale);
            }
            if b < c {
                let (s0, d0, n) = (b as usize, (x + b) as usize, (c - b) as usize);
                drow[d0..d0 + n].copy_from_slice(&srow[s0..s0 + n]);
            }
        }
    });
}

fn recycle_pixmap(pool: &mut Vec<Vec<u8>>, pixmap: Pixmap) {
    let buf = pixmap.take();
    if (POOL_MIN_BYTES..=POOL_BYTES).contains(&buf.capacity()) {
        if pool.len() >= POOL_MAX {
            let _ = pool.remove(0);
        }
        pool.push(buf);
    }
}

fn take_pixmap(pool: &mut Vec<Vec<u8>>, w: u32, h: u32) -> Option<Pixmap> {
    let size = IntSize::from_wh(w, h)?;
    let len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if let Some(i) = pool.iter().position(|b| b.len() == len).or_else(|| {
        pool.iter()
            .position(|b| b.capacity() >= len && b.capacity() <= len * 2)
    }) {
        let mut buf = pool.swap_remove(i);
        buf.resize(len, 0);
        return Pixmap::from_vec(buf, size);
    }
    Pixmap::new(w, h)
}

fn taps(from: u32, to: u32) -> impl Iterator<Item = (usize, usize, i16)> {
    let (step, last) = (1.0 / (to as f32 / from as f32), from as usize - 1);
    let near = move |at: f32| (at as usize).min(last);
    (0..to).map(move |i| {
        let at = (i as f32 + 0.5) * step;
        let f = (at + 0.5) - ((at + 0.5) as u32) as f32;
        (
            near(at - 0.5),
            near(at - 0.5 + 1.0),
            (f * 32768.0).round().clamp(0.0, 32767.0) as i16,
        )
    })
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
    columns.extend(taps(src_w, width).map(|(x0, x1, w)| (x0, x1, [w; 4])));
    mid.resize(from_w, [0; 4]);
    let c32 = i16x8::splat(32);
    with_circle_spans(circle.then_some(width), |spans| {
        for (row_y, (line, (y0, y1, wy))) in dst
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
            let (s0, s1) = (columns[x_start].0, (columns[x_end - 1].1 + 1).min(from_w));
            let top = &source[y0 * from_w + s0..y0 * from_w + s1];
            let bot = &source[y1 * from_w + s0..y1 * from_w + s1];
            let wy_v = i16x8::splat(wy);
            let lerp = |t: u16x8, b: u16x8| {
                let (t, b) = (t.cast_signed(), b.cast_signed());
                (t << 6_i16) + ((b - t) << 7_i16).mul_keep_high(wy_v)
            };
            let (mid_q, mid_t) = mid[s0..s1].as_chunks_mut::<4>();
            let ((top_q, top_t), (bot_q, bot_t)) = (top.as_chunks::<4>(), bot.as_chunks::<4>());
            for ((m, t), b) in mid_q.iter_mut().zip(top_q).zip(bot_q) {
                let [tv, bv] = [*t, *b].map(bytemuck::cast::<_, u8x16>);
                let lo = lerp(u16x8::from_u8x16_low(tv), u16x8::from_u8x16_low(bv));
                let hi = lerp(u16x8::from_u8x16_high(tv), u16x8::from_u8x16_high(bv));
                *m = bytemuck::cast([lo, hi]);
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
                let diff = p1 - p0;
                (p0 + (diff + diff).mul_keep_high(bytemuck::cast([c0.2, c1.2])) + c32) >> 6_i16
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

fn measure(bytes: &[u8]) -> Option<Size<u32>> {
    let mut dec = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = dec.dimensions();
    Some(match dec.orientation() {
        Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH) => Size::new(h, w),
        _ => Size::new(w, h),
    })
}

fn decode_jpeg_into(handle: &Handle, out: &mut Vec<u8>, max_bytes: usize) -> Option<(u32, u32)> {
    let Handle::Bytes(_, bytes) = handle else {
        return None;
    };
    let opts = DecoderOptions::default()
        .set_strict_mode(false)
        .jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(&bytes[..]), opts);
    dec.decode_headers().ok()?;
    if dec.input_colorspace() != Some(ColorSpace::YCbCr) || dec.exif().is_some() {
        return None;
    }
    let (w, h) = dec.dimensions()?;
    let len = w.checked_mul(h)?.checked_mul(4)?;
    if len > max_bytes {
        return None;
    }
    out.resize(len, 0);
    dec.decode_into(&mut out[..len]).ok()?;
    Some((w as u32, h as u32))
}

fn decode(handle: &Handle) -> Option<Pixmap> {
    let (size, mut data) = match handle {
        Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } => {
            let s = IntSize::from_wh(*width, *height)?;
            (
                s,
                pixels
                    .get(..s.width() as usize * s.height() as usize * 4)?
                    .to_vec(),
            )
        }
        _ => {
            let img = graphics::image::load(handle).ok()?;
            let s = IntSize::from_wh(img.width(), img.height())?;
            let mut data: Vec<u8> = img.into_raw().into();
            data.truncate(s.width() as usize * s.height() as usize * 4);
            (s, data)
        }
    };
    data.as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|p| *p = into_pixel(*p));
    Pixmap::from_vec(data, size)
}
