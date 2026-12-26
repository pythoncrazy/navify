use std::cell::RefCell;

use crate::core::renderer::Quad;
use crate::core::{Background, Color, Gradient, Rectangle, Transformation};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, PixmapMut, Point, Rect, Shader};
use tiny_skia::{GradientStop, LinearGradient, SpreadMode, Stroke, Transform};
use wide::{u8x16, u16x8};

// Each edge is rounded alone, so each damage area gives the same edge.
fn edges(b: Rectangle, low: fn(f32) -> f32, high: fn(f32) -> f32) -> Rectangle {
    let (x, y) = (low(b.x), low(b.y));
    let (right, bottom) = (high(b.x + b.width), high(b.y + b.height));
    Rectangle::new((x, y).into(), (right - x, bottom - y).into())
}

pub(crate) fn round(bounds: Rectangle) -> Rectangle {
    edges(bounds, f32::round, f32::round)
}

pub(crate) fn round_out(bounds: Rectangle) -> Rectangle {
    edges(bounds, f32::floor, f32::ceil)
}

// Draws without a mask and puts the pixels outside the clip area back. A
// partial redraw thus gives the same pixels as a full redraw.
pub(crate) fn clipped(
    pixels: &mut PixmapMut<'_>,
    bounds: Rectangle,
    clip: Rectangle,
    draw: impl FnOnce(&mut PixmapMut<'_>),
) {
    let bounds = round_out(bounds);
    let (w, h) = (pixels.width() as usize, pixels.height() as usize);
    let (wf, hf) = (w as f32, h as f32);
    let left = bounds.x.clamp(0.0, wf) as usize;
    let right = (bounds.x + bounds.width).clamp(0.0, wf) as usize;
    let top = bounds.y.clamp(0.0, hf) as usize;
    let bottom = (bounds.y + bounds.height).clamp(0.0, hf) as usize;
    if left >= right || top >= bottom {
        return draw(pixels);
    }
    let cx0 = clip.x.clamp(left as f32, right as f32) as usize;
    let cx1 = ((clip.x + clip.width).clamp(left as f32, right as f32) as usize).max(cx0);
    let cy0 = clip.y.clamp(top as f32, bottom as f32) as usize;
    let cy1 = ((clip.y + clip.height).clamp(top as f32, bottom as f32) as usize).max(cy0);
    if left == cx0 && right == cx1 && top == cy0 && bottom == cy1 {
        return draw(pixels);
    }
    let row_bytes = (right - left) * 4;
    let (lw, rw) = ((cx0 - left) * 4, (right - cx1) * 4);
    let total = ((cy0 - top) + (bottom - cy1)) * row_bytes + (cy1 - cy0) * (lw + rw);
    fn visit(
        w: usize,
        [top, cy0, cy1, bottom]: [usize; 4],
        [left, cx0, cx1, right]: [usize; 4],
        mut f: impl FnMut(std::ops::Range<usize>),
    ) {
        for y in (top..cy0).chain(cy1..bottom) {
            let base = y * w * 4;
            f(base + left * 4..base + right * 4);
        }
        for y in cy0..cy1 {
            let base = y * w * 4;
            if left < cx0 {
                f(base + left * 4..base + cx0 * 4);
            }
            if cx1 < right {
                f(base + cx1 * 4..base + right * 4);
            }
        }
    }
    let mut saved = Vec::with_capacity(total);
    let data = pixels.data_mut();
    visit(w, [top, cy0, cy1, bottom], [left, cx0, cx1, right], |span| {
        saved.extend_from_slice(&data[span]);
    });
    draw(pixels);
    let mut rest = &saved[..];
    let data = pixels.data_mut();
    visit(w, [top, cy0, cy1, bottom], [left, cx0, cx1, right], |span| {
        let (row, next) = rest.split_at(span.len());
        data[span].copy_from_slice(row);
        rest = next;
    });
}

fn fill_span(span: &mut [u8], px: [u8; 4]) {
    let head = span.len().min(64);
    for pixel in span[..head].as_chunks_mut::<4>().0 {
        *pixel = px;
    }
    let mut filled = head;
    while filled < span.len() {
        let n = filled.min(span.len() - filled);
        span.copy_within(..n, filled);
        filled += n;
    }
}

#[inline(always)]
fn blend_pixel(dst: &mut [u8; 4], src: u32, keep: u32) {
    let old = u32::from_le_bytes(*dst);
    let mix = |by: u32| {
        let over = (((old >> by) & 0x00ff_00ff) * keep + 0x00ff_00ff) >> 8;
        let sum = ((src >> by) & 0x00ff_00ff) + (over & 0x00ff_00ff);
        let carry = sum & 0x0100_0100;
        (sum | (carry - (carry >> 8))) & 0x00ff_00ff
    };
    *dst = (mix(0) | (mix(8) << 8)).to_le_bytes();
}

fn blend_span(span: &mut [u8], px: [u8; 4]) {
    let keep = 255 - u32::from(px[3]);
    let src_v = u16x8::from([
        u16::from(px[0]),
        u16::from(px[1]),
        u16::from(px[2]),
        u16::from(px[3]),
        u16::from(px[0]),
        u16::from(px[1]),
        u16::from(px[2]),
        u16::from(px[3]),
    ]);
    let keep_v = u16x8::splat(keep as u16);
    let c255 = u16x8::splat(255);
    let (quads, tail) = span.as_chunks_mut::<16>();
    for chunk in quads {
        let v = u8x16::from(*chunk);
        let lo = (src_v + ((u16x8::from_u8x16_low(v) * keep_v + c255) >> 8_u16)).cast_signed();
        let hi = (src_v + ((u16x8::from_u8x16_high(v) * keep_v + c255) >> 8_u16)).cast_signed();
        *chunk = u8x16::narrow_i16x8(lo, hi).to_array();
    }
    let src = u32::from_le_bytes(px);
    for dst in tail.as_chunks_mut::<4>().0 {
        blend_pixel(dst, src, keep);
    }
}

fn paint_rect(pixels: &mut PixmapMut<'_>, area: Rectangle, color: tiny_skia::Color, blend: bool) {
    let width = pixels.width() as usize;
    let [left, right] = [area.x, area.x + area.width].map(|x| x.clamp(0.0, width as f32) as usize);
    let [top, bottom] =
        [area.y, area.y + area.height].map(|y| y.clamp(0.0, pixels.height() as f32) as usize);
    if left >= right || top >= bottom {
        return;
    }
    let px: [u8; 4] = bytemuck::cast(color.premultiply().to_color_u8());
    if blend && px[3] == 0 {
        return;
    }
    let opaque = !blend || px[3] == 255;
    let data = pixels.data_mut();
    if left == 0 && right == width {
        let span = &mut data[top * width * 4..bottom * width * 4];
        if opaque {
            fill_span(span, px);
        } else {
            blend_span(span, px);
        }
        return;
    }
    let (l, r) = (left * 4, right * 4);
    let stride = width * 4;
    if opaque {
        let first = top * stride;
        fill_span(&mut data[first + l..first + r], px);
        if bottom > top + 1 {
            let (head, rest) = data.split_at_mut((top + 1) * stride);
            let src = &head[first + l..first + r];
            for row in rest.chunks_exact_mut(stride).take(bottom - top - 1) {
                row[l..r].copy_from_slice(src);
            }
        }
        return;
    }
    for y in top..bottom {
        let row = y * stride;
        blend_span(&mut data[row + l..row + r], px);
    }
}

pub(crate) fn fill(pixels: &mut PixmapMut<'_>, area: Rectangle, color: tiny_skia::Color) {
    paint_rect(pixels, area, color, false);
}

pub(crate) fn blend_fill(pixels: &mut PixmapMut<'_>, area: Rectangle, color: tiny_skia::Color) {
    paint_rect(pixels, area, color, true);
}

fn fill_rounded(
    pixels: &mut PixmapMut<'_>,
    bounds: Rectangle,
    [tl, tr, br, bl]: [f32; 4],
    color: tiny_skia::Color,
    clip: Rectangle,
) {
    let (pw, ph) = (pixels.width() as i32, pixels.height() as i32);
    let (left, top) = (bounds.x as i32, bounds.y as i32);
    let (right, bottom) = (
        (bounds.x + bounds.width) as i32,
        (bounds.y + bounds.height) as i32,
    );
    let cx0 = (clip.x.floor() as i32).max(left).max(0);
    let cx1 = ((clip.x + clip.width).ceil() as i32).min(right).min(pw);
    let cy0 = (clip.y.floor() as i32).max(top).max(0);
    let cy1 = ((clip.y + clip.height).ceil() as i32).min(bottom).min(ph);
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    let px: [u8; 4] = bytemuck::cast(color.premultiply().to_color_u8());
    if px[3] == 0 {
        return;
    }
    let opaque = px[3] == 255;
    let paint_span = |span: &mut [u8]| {
        if opaque {
            fill_span(span, px);
        } else {
            blend_span(span, px);
        }
    };
    let [tl_n, tr_n, br_n, bl_n] = [tl, tr, br, bl].map(|r| (r - 0.5).ceil().max(0.0) as i32);
    let mid_top = top.saturating_add(tl_n.max(tr_n));
    let mid_bot = bottom.saturating_sub(bl_n.max(br_n));
    let width = pw as usize;
    let data = pixels.data_mut();
    let corner_px = |dst: &mut [u8; 4], dx: f32, dy: f32, r: f32| {
        let d2 = dx * dx + dy * dy;
        let inner = r - 0.5;
        if inner > 0.0 && d2 <= inner * inner {
            if opaque {
                *dst = px;
            } else {
                blend_pixel(dst, u32::from_le_bytes(px), 255 - u32::from(px[3]));
            }
            return;
        }
        let outer = r + 0.5;
        if d2 >= outer * outer {
            return;
        }
        let cov = (0.5 - (d2.sqrt() - r)).clamp(0.0, 1.0);
        let k = (cov * 255.0).round() as u32;
        let c = px.map(|v| ((u32::from(v) * k + 127) / 255) as u8);
        if c[3] > 0 {
            blend_pixel(dst, u32::from_le_bytes(c), 255 - u32::from(c[3]));
        }
    };
    for y in cy0..cy1 {
        let row = y as usize * width * 4;
        if y >= mid_top && y < mid_bot {
            paint_span(&mut data[row + cx0 as usize * 4..row + cx1 as usize * 4]);
            continue;
        }
        let (lr, lr_n, rr, rr_n, dy_l, dy_r) = if y < mid_top {
            let dy = y.saturating_sub(top) as f32;
            (tl, tl_n, tr, tr_n, tl - dy - 0.5, tr - dy - 0.5)
        } else {
            let dy = bottom.saturating_sub(1).saturating_sub(y) as f32;
            (bl, bl_n, br, br_n, bl - dy - 0.5, br - dy - 0.5)
        };
        let l_end = if dy_l > 0.0 {
            left.saturating_add(lr_n)
        } else {
            left
        };
        let r_start = if dy_r > 0.0 {
            right.saturating_sub(rr_n)
        } else {
            right
        };
        let mid_x0 = cx0.max(l_end);
        let mid_x1 = cx1.min(r_start);
        if mid_x0 < mid_x1 {
            paint_span(&mut data[row + mid_x0 as usize * 4..row + mid_x1 as usize * 4]);
        }
        if dy_l > 0.0 {
            for x in cx0..cx1.min(l_end) {
                let dx = lr - x.saturating_sub(left) as f32 - 0.5;
                let at = row + x as usize * 4;
                let dst: &mut [u8; 4] = (&mut data[at..at + 4]).try_into().expect("pixel");
                corner_px(dst, dx, dy_l, lr);
            }
        }
        if dy_r > 0.0 {
            for x in cx0.max(r_start)..cx1 {
                let dx = rr - right.saturating_sub(1).saturating_sub(x) as f32 - 0.5;
                let at = row + x as usize * 4;
                let dst: &mut [u8; 4] = (&mut data[at..at + 4]).try_into().expect("pixel");
                corner_px(dst, dx, dy_r, rr);
            }
        }
    }
}

// Draws an image and blends the old pixels back outside its round corners.
pub(crate) fn rounded(
    pixels: &mut PixmapMut<'_>,
    bounds: Rectangle,
    [top_left, top_right, bottom_right, bottom_left]: [f32; 4],
    clip: Rectangle,
    draw: impl FnOnce(&mut PixmapMut<'_>),
) {
    if top_left <= 0.0 && top_right <= 0.0 && bottom_right <= 0.0 && bottom_left <= 0.0 {
        return draw(pixels);
    }
    let (width, height) = (pixels.width() as i32, pixels.height() as i32);
    let cx0 = (clip.x.floor() as i32).clamp(0, width);
    let cy0 = (clip.y.floor() as i32).clamp(0, height);
    let cx1 = ((clip.x + clip.width).ceil() as i32).clamp(cx0, width);
    let cy1 = ((clip.y + clip.height).ceil() as i32).clamp(cy0, height);
    if cx0 >= cx1 || cy0 >= cy1 {
        return draw(pixels);
    }
    let (left, top) = (bounds.x as i32, bounds.y as i32);
    let right = ((bounds.x + bounds.width) as i32).saturating_sub(1);
    let bottom = ((bounds.y + bounds.height) as i32).saturating_sub(1);
    thread_local! {
        static SAVED: RefCell<Vec<(usize, f32, [u8; 4])>> = const { RefCell::new(Vec::new()) };
    }
    let mut old = SAVED.with_borrow_mut(std::mem::take);
    old.clear();
    let data = pixels.data_mut();
    for (radius, ox, oy, dx, dy) in [
        (top_left, left, top, 1, 1),
        (top_right, right, top, -1, 1),
        (bottom_right, right, bottom, -1, -1),
        (bottom_left, left, bottom, 1, -1),
    ] {
        if radius <= 0.0 {
            continue;
        }
        let side = radius.ceil() as i32;
        let span = side.saturating_sub(1);
        let (x_min, x_max) = if dx > 0 {
            (ox, ox.saturating_add(span))
        } else {
            (ox.saturating_sub(span), ox)
        };
        let (y_min, y_max) = if dy > 0 {
            (oy, oy.saturating_add(span))
        } else {
            (oy.saturating_sub(span), oy)
        };
        if x_max < cx0 || x_min >= cx1 || y_max < cy0 || y_min >= cy1 {
            continue;
        }
        let (j0, j1) = if dy > 0 {
            (
                cy0.saturating_sub(oy).max(0),
                cy1.saturating_sub(oy).clamp(0, side),
            )
        } else {
            (
                oy.saturating_sub(cy1 - 1).max(0),
                oy.saturating_sub(cy0).saturating_add(1).clamp(0, side),
            )
        };
        let (i0, i1) = if dx > 0 {
            (
                cx0.saturating_sub(ox).max(0),
                cx1.saturating_sub(ox).clamp(0, side),
            )
        } else {
            (
                ox.saturating_sub(cx1 - 1).max(0),
                ox.saturating_sub(cx0).saturating_add(1).clamp(0, side),
            )
        };
        let inner_sq = if radius > 0.5 {
            let inner = radius - 0.5;
            inner * inner
        } else {
            -1.0
        };
        let outer = radius + 0.5;
        let outer_sq = outer * outer;
        for j in j0..j1 {
            let y = if dy > 0 {
                oy.saturating_add(j)
            } else {
                oy.saturating_sub(j)
            };
            if y < cy0 || y >= cy1 {
                continue;
            }
            let b = radius - j as f32 - 0.5;
            let b2 = b * b;
            let row = y * width;
            for i in i0..i1 {
                let a = radius - i as f32 - 0.5;
                let d2 = a * a + b2;
                if d2 <= inner_sq {
                    if a >= 0.5 {
                        break;
                    }
                    continue;
                }
                let x = if dx > 0 {
                    ox.saturating_add(i)
                } else {
                    ox.saturating_sub(i)
                };
                if x < cx0 || x >= cx1 {
                    continue;
                }
                let cover = if d2 >= outer_sq {
                    0.0
                } else {
                    (0.5 - (d2.sqrt() - radius)).clamp(0.0, 1.0)
                };
                if cover < 1.0 {
                    let at = (row + x) as usize * 4;
                    let pixel = &data[at..at + 4];
                    old.push((at, cover, [pixel[0], pixel[1], pixel[2], pixel[3]]));
                }
            }
        }
    }
    draw(pixels);
    let data = pixels.data_mut();
    for &(at, cover, saved) in &old {
        let dst = &mut data[at..at + 4];
        if cover == 0.0 {
            dst.copy_from_slice(&saved);
        } else {
            let inv = 1.0 - cover;
            for k in 0..4 {
                dst[k] = (f32::from(saved[k]) * inv + f32::from(dst[k]) * cover).round() as u8;
            }
        }
    }
    old.clear();
    if old.capacity() <= 4096 {
        SAVED.with_borrow_mut(|slot| {
            if slot.capacity() < old.capacity() {
                *slot = old;
            }
        });
    }
}

// Tells if a quad hides all pixels of the area. Its edge pixels do not count.
pub(crate) fn covers(
    quad: &Quad,
    background: &Background,
    scale: Transformation,
    area: Rectangle,
) -> bool {
    let radius = <[f32; 4]>::from(quad.border.radius).into_iter().fold(0.0, f32::max);
    let (bounds, corner) = (quad.bounds * scale, radius * scale.scale_factor());
    let inner = |x: f32, y: f32| Rectangle {
        x: bounds.x + x + 1.0,
        y: bounds.y + y + 1.0,
        width: bounds.width - 2.0 * x - 2.0,
        height: bounds.height - 2.0 * y - 2.0,
    };
    matches!(background, Background::Color(color) if color.a == 1.0)
        && (area.is_within(&inner(corner, 0.0)) || area.is_within(&inner(0.0, corner)))
}

pub(crate) fn draw_quad(
    quad: &Quad,
    background: &Background,
    scale: Transformation,
    pixels: &mut PixmapMut<'_>,
    clip: Rectangle,
) {
    if !(quad.bounds.width > 0.0 && quad.bounds.height > 0.0) {
        return;
    }
    let physical = quad.bounds * scale;
    if !physical.expand(1.0).intersects(&clip) {
        return;
    }
    debug_assert_eq!(quad.shadow.color.a, 0.0, "Navify draws no widget shadows");
    let transform = into_transform(scale);
    let limit = quad.bounds.width.min(quad.bounds.height) / 2.0;
    let border = quad.border.width.min(limit);
    let clear = matches!(background, Background::Color(color) if color.a == 0.0);
    if clear && border <= 0.0 {
        return;
    }
    let radii = <[f32; 4]>::from(quad.border.radius);
    let corners = radii.map(|r| r.min(limit));
    let solid = matches!(background, Background::Color(_)) && corners == [0.0; 4];
    let flat = matches!(background, Background::Color(_)) && border <= 0.0;
    let s = scale.scale_factor();
    if let Background::Color(color) = background
        && flat
        && clip == round(clip)
        && physical == round(physical)
    {
        if solid {
            if let Some(area) = physical.intersection(&clip) {
                blend_fill(pixels, area, into_color(*color));
            }
            return;
        }
        let phys_r = corners.map(|r| r * s);
        let [rtl, rtr, rbr, rbl] = phys_r.map(f32::ceil);
        if rtl + rtr <= physical.width
            && rbl + rbr <= physical.width
            && rtl.max(rtr) + rbl.max(rbr) <= physical.height
        {
            fill_rounded(pixels, physical, phys_r, into_color(*color), clip);
            return;
        }
    }
    let paint = |shader| Paint {
        shader,
        ..Default::default()
    };
    let [tl, tr, br, bl] = corners;
    let (y, end) = (physical.y, physical.y + physical.height);
    let [top, bottom] = [(y + tl.max(tr) * s).ceil(), (end - br.max(bl) * s).floor()];
    let high = Rectangle {
        height: top / s - quad.bounds.y,
        ..quad.bounds
    };
    let low = Rectangle {
        y: bottom / s,
        height: quad.bounds.y + quad.bounds.height - bottom / s,
        ..quad.bounds
    };
    let sides = [physical.x, physical.x + physical.width];
    let cut = flat
        && sides.iter().all(|x| x.fract() == 0.0)
        && top < bottom
        && low.y + low.height == quad.bounds.y + quad.bounds.height;
    let band = |from: f32, to: f32| Rectangle {
        y: from,
        height: to - from,
        ..physical
    };
    let raw = match () {
        _ if solid => [Some((physical, None)), None, None],
        _ if cut => [
            Some((band(y, top), Some((high, [tl, tr, 0.0, 0.0])))),
            Some((band(top, bottom), None)),
            Some((band(bottom, end), Some((low, [0.0, 0.0, br, bl])))),
        ],
        _ => [Some((physical, Some((quad.bounds, corners)))), None, None],
    };
    // A flat part with no border is drawn only inside an integer clip area, or
    // near a fractional clip area.
    let int_clip = clip == round(clip);
    let flat_clip = if int_clip { clip } else { clip.expand(2.0) };
    let mut parts = [(Rectangle::default(), None); 3];
    let mut count = 0;
    for (area, path) in raw.into_iter().flatten() {
        let kept = match path {
            None if flat => area.intersection(&flat_clip).map(|area| (area, path)),
            _ => area.expand(1.0).intersects(&clip).then_some((area, path)),
        };
        if let Some(part) = kept {
            parts[count] = part;
            count += 1;
        }
    }
    let parts = &parts[..count];
    let areas = parts.iter().map(|(area, _)| *area);
    let Some(near) = areas.reduce(|a, b| a.union(&b)) else {
        return;
    };
    // One flat path is drawn only in the rows of the clip area, or in all its
    // rows when the clip area starts or ends in a round corner. tiny-skia then
    // cuts only straight sides, so these rows get the same pixels. When a
    // round corner crosses the frame edge, its cut gives other pixels in the
    // rows, so such a path is drawn in full.
    let height = pixels.height() as f32;
    let straight = top + 1.0..=bottom - 1.0;
    let curved = |row: f32| row > y - 1.0 && row < end + 1.0 && !straight.contains(&row);
    let edges = [(clip.y, (y - 1.0).floor()), (clip.y + clip.height, (end + 1.0).ceil())];
    let [from, to] = edges.map(|(row, all)| if curved(row) { all } else { row });
    let [from, to] = [from, to].map(|row| row.clamp(0.0, height) as usize);
    let inside = !curved(0.0) && !curved(height);
    let rows = matches!(parts[..], [(_, Some(_))] if flat && inside).then_some(from..to);
    // The smooth edge of a path can go past the bounds by a fraction of a
    // pixel; flat integer-clipped rectangles and whole-pixel cuts stay inside.
    let has_path = border > 0.0 || parts.iter().any(|(_, path)| path.is_some());
    let near = if has_path && !cut {
        near.expand(1.0)
    } else {
        near
    };
    let near = match rows.clone() {
        Some(rows) => near.intersection(&Rectangle {
            y: rows.start as f32,
            height: rows.len() as f32,
            ..near
        }),
        None => Some(near),
    };
    let Some(near) = near else {
        return;
    };
    clipped(pixels, near, clip, |pixels| {
        let shader = match background {
            Background::Color(color) => Shader::SolidColor(into_color(*color)),
            Background::Gradient(Gradient::Linear(gradient)) => {
                let (from, to) = gradient.angle.to_distance(&quad.bounds);
                let [from, to] = [from, to].map(|p| Point::from_xy(p.x, p.y));
                let stops = gradient.stops.iter().flatten();
                let stops = stops.map(|s| GradientStop::new(s.offset, into_color(s.color)));
                let (mode, identity) = (SpreadMode::Pad, Transform::identity());
                LinearGradient::new(from, to, stops.collect(), mode, identity)
                    .expect("Create linear gradient")
            }
        };
        let opaque = match background {
            Background::Color(color) if color.a == 1.0 => Some(into_color(*color)),
            _ => None,
        };
        for (area, path) in parts.iter().filter(|_| !clear) {
            let paint = paint(shader.clone());
            match (path, opaque.filter(|_| *area == round(*area))) {
                (Some((bounds, corners)), _) => {
                    let path = rounded_rectangle(*bounds, *corners);
                    let Some(rows) = rows.clone() else {
                        pixels.fill_path(&path, &paint, FillRule::EvenOdd, transform, None);
                        continue;
                    };
                    let width = pixels.width() as usize;
                    let data = &mut pixels.data_mut()[rows.start * width * 4..rows.end * width * 4];
                    let Some(mut part) = PixmapMut::from_bytes(data, width as u32, rows.len() as u32) else {
                        continue;
                    };
                    let transform = transform.post_translate(0.0, -(rows.start as f32));
                    part.fill_path(&path, &paint, FillRule::EvenOdd, transform, None);
                }
                (None, Some(color)) => fill(pixels, *area, color),
                (None, None) => {
                    if let Background::Color(color) = background
                        && *area == round(*area)
                    {
                        blend_fill(pixels, *area, into_color(*color));
                        continue;
                    }
                    let rect = Rect::from_xywh(area.x, area.y, area.width, area.height);
                    if let Some(rect) = rect {
                        pixels.fill_rect(rect, &paint, Transform::identity(), None);
                    }
                }
            }
        }
        if border > 0.0 {
            let bounds = quad.bounds.shrink(border / 2.0);
            let limit = bounds.width.min(bounds.height) / 2.0;
            let corners = radii.map(|r| (r - border / 2.0).clamp(0.0, limit));
            let stroke = Stroke {
                width: border,
                ..Default::default()
            };
            let path = rounded_rectangle(bounds, corners);
            let paint = paint(Shader::SolidColor(into_color(quad.border.color)));
            pixels.stroke_path(&path, &paint, &stroke, transform, None);
        }
    });
}

// The frame has blue in the first byte and red in the third byte.
pub(crate) fn into_color(color: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba(color.b, color.g, color.r, color.a)
        .expect("Convert color from iced to tiny_skia")
}

pub(crate) fn into_pixel([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    match a {
        0 => [0; 4],
        255 => [b, g, r, 255],
        _ => bytemuck::cast(tiny_skia::ColorU8::from_rgba(b, g, r, a).premultiply()),
    }
}

pub(crate) fn into_transform(transformation: Transformation) -> Transform {
    let (scale, shift) = (transformation.scale_factor(), transformation.translation());
    Transform::from_row(scale, 0.0, 0.0, scale, shift.x, shift.y)
}

fn rounded_rectangle(bounds: Rectangle, [tl, tr, br, bl]: [f32; 4]) -> Path {
    let (x, y) = (bounds.x, bounds.y);
    if [tl, tr, br, bl] == [0.0; 4] {
        let rect = Rect::from_xywh(x, y, bounds.width, bounds.height);
        return PathBuilder::from_rect(rect.expect("Build quad rectangle"));
    }
    if [tr, br, bl] == [tl; 3] && tl == bounds.width / 2.0 && tl == bounds.height / 2.0 {
        return PathBuilder::from_circle(x + tl, y + tl, tl).expect("Build circle path");
    }
    let (right, bottom) = (x + bounds.width, y + bounds.height);
    let mut path = PathBuilder::new();
    path.move_to(x + tl, y);
    for (cx, cy, dx, dy, r) in [
        (right, y, 1.0, 0.0, tr),
        (right, bottom, 0.0, 1.0, br),
        (x, bottom, -1.0, 0.0, bl),
        (x, y, 0.0, -1.0, tl),
    ] {
        // The distance from the corner to the control points of a round arc.
        let near = r * 0.447_715_2;
        path.line_to(cx - dx * r, cy - dy * r);
        path.cubic_to(
            cx - dx * near,
            cy - dy * near,
            cx - dy * near,
            cy + dx * near,
            cx - dy * r,
            cy + dx * r,
        );
    }
    path.close();
    path.finish().expect("Build rounded rectangle path")
}
