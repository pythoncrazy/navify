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
    let [left, right] = [bounds.x, bounds.x + bounds.width].map(|v| v.clamp(0.0, w as f32) as usize);
    let [top, bottom] = [bounds.y, bounds.y + bounds.height].map(|v| v.clamp(0.0, h as f32) as usize);
    if left >= right || top >= bottom {
        return draw(pixels);
    }
    let [cx0, cx1] = [clip.x, clip.x + clip.width].map(|v| v.clamp(left as f32, right as f32) as usize);
    let [cy0, cy1] = [clip.y, clip.y + clip.height].map(|v| v.clamp(top as f32, bottom as f32) as usize);
    let (cx1, cy1) = (cx1.max(cx0), cy1.max(cy0));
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
pub(crate) fn clip_rect(
    pixels: &PixmapMut<'_>,
    x: i32,
    y: i32,
    iw: i32,
    ih: i32,
    clip: Rectangle,
) -> Option<(i32, i32, i32, i32)> {
    if iw <= 0 || ih <= 0 {
        return None;
    }
    let (w, h) = (pixels.width() as i32, pixels.height() as i32);
    let (right, bottom) = (clip.x + clip.width, clip.y + clip.height);
    let (x0, x1) = (
        x.max(0).max(clip.x as i32),
        x.saturating_add(iw).min(w).min(right as i32),
    );
    let (y0, y1) = (
        y.max(0).max(clip.y as i32),
        y.saturating_add(ih).min(h).min(bottom as i32),
    );
    (x0 < x1 && y0 < y1).then_some((x0, x1, y0, y1))
}

#[inline(always)]
pub(crate) fn blend_lanes(dst: &mut [u8; 4], s0: u32, s1: u32, keep: u32) {
    let old = u32::from_le_bytes(*dst);
    let mix = |src: u32, by: u32| {
        let over = (((old >> by) & 0x00ff_00ff) * keep + 0x00ff_00ff) >> 8;
        let sum = src + (over & 0x00ff_00ff);
        let carry = sum & 0x0100_0100;
        (sum | (carry - (carry >> 8))) & 0x00ff_00ff
    };
    *dst = (mix(s0, 0) | (mix(s1, 8) << 8)).to_le_bytes();
}

#[inline(always)]
pub(crate) fn blend_over(dst: &mut [u8; 4], src: [u8; 4], scale: u32) {
    let alpha = u32::from(src[3]);
    if alpha == 0 {
        return;
    }
    if alpha == 255 && scale == 256 {
        *dst = src;
        return;
    }
    let new = u32::from_le_bytes(src);
    let s0 = (((new & 0x00ff_00ff) * scale) >> 8) & 0x00ff_00ff;
    let s1 = ((((new >> 8) & 0x00ff_00ff) * scale) >> 8) & 0x00ff_00ff;
    blend_lanes(dst, s0, s1, 255 - ((alpha * scale) >> 8));
}

#[inline(always)]
pub(crate) fn circle_cov(d2: f32, r: f32) -> f32 {
    let inner = r - 0.5;
    if inner > 0.0 && d2 <= inner * inner {
        return 1.0;
    }
    let outer = r + 0.5;
    if d2 >= outer * outer {
        return 0.0;
    }
    (0.5 - (d2.sqrt() - r)).clamp(0.0, 1.0)
}

fn non_neg(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

fn blend_span(span: &mut [u8], px: [u8; 4]) {
    let keep = 255 - u32::from(px[3]);
    let [p0, p1, p2, p3] = px.map(u16::from);
    let src_v = u16x8::from([p0, p1, p2, p3, p0, p1, p2, p3]);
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
    let (s0, s1) = (src & 0x00ff_00ff, (src >> 8) & 0x00ff_00ff);
    for dst in tail.as_chunks_mut::<4>().0 {
        blend_lanes(dst, s0, s1, keep);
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
    let (bx0, by0) = (bounds.x, bounds.y);
    let (bx1, by1) = (bounds.x + bounds.width, bounds.y + bounds.height);
    let cx0 = clip.x.floor().max(bx0.floor()).clamp(0.0, pw as f32) as i32;
    let cx1 = (clip.x + clip.width).ceil().min(bx1.ceil()).clamp(0.0, pw as f32) as i32;
    let cy0 = clip.y.floor().max(by0.floor()).clamp(0.0, ph as f32) as i32;
    let cy1 = (clip.y + clip.height).ceil().min(by1.ceil()).clamp(0.0, ph as f32) as i32;
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    let px: [u8; 4] = bytemuck::cast(color.premultiply().to_color_u8());
    if px[3] == 0 {
        return;
    }
    let scale_px = |cov: f32| {
        if cov >= 1.0 {
            return px;
        }
        let k = (cov * 255.0).round() as u32;
        px.map(|v| ((u32::from(v) * k + 127) / 255) as u8)
    };
    let paint_px = |dst: &mut [u8; 4], cov: f32| {
        if cov > 0.0 {
            blend_over(dst, scale_px(cov), 256);
        }
    };
    let paint_span = |dst: &mut [[u8; 4]], hy: f32| {
        let c = scale_px(hy);
        if c[3] == 255 {
            fill_span(bytemuck::cast_slice_mut(dst), c);
        } else if c[3] > 0 {
            blend_span(bytemuck::cast_slice_mut(dst), c);
        }
    };
    let axis_cov = |lo: f32, hi: f32, p: i32| {
        let f = p as f32;
        ((hi - f).min(1.0) - (lo - f).max(0.0)).clamp(0.0, 1.0)
    };
    let in_x0 = bx0.ceil().clamp(cx0 as f32, cx1 as f32) as i32;
    let in_x1 = bx1.floor().clamp(in_x0 as f32, cx1 as f32) as i32;
    let mid_top = by0.ceil().max((by0 + tl.max(tr) - 0.5).ceil()).clamp(cy0 as f32, cy1 as f32) as i32;
    let mid_bot = by1.floor().min((by1 - bl.max(br) + 0.5).floor()).clamp(mid_top as f32, cy1 as f32) as i32;
    let width = pw as usize;
    let data = pixels.data_mut().as_chunks_mut::<4>().0;
    for y in cy0..cy1 {
        let row = &mut data[y as usize * width..(y as usize + 1) * width];
        if y >= mid_top && y < mid_bot {
            if in_x0 < in_x1 {
                paint_span(&mut row[in_x0 as usize..in_x1 as usize], 1.0);
            }
            for x in (cx0..in_x0).chain(in_x1..cx1) {
                paint_px(&mut row[x as usize], axis_cov(bx0, bx1, x));
            }
            continue;
        }
        let hy = axis_cov(by0, by1, y);
        if hy <= 0.0 {
            continue;
        }
        let py = y as f32 + 0.5;
        let corner = |top_r: f32, bot_r: f32| {
            if py < by0 + top_r {
                (top_r, by0 + top_r - py)
            } else if py > by1 - bot_r {
                (bot_r, py - (by1 - bot_r))
            } else {
                (0.0, 0.0)
            }
        };
        let ((lr, dy_l), (rr, dy_r)) = (corner(tl, bl), corner(tr, br));
        let l_end = (bx0 + lr - 0.5).ceil().max(bx0.ceil()).clamp(cx0 as f32, cx1 as f32) as i32;
        let r_start = (bx1 - rr + 0.5).floor().min(bx1.floor()).clamp(l_end as f32, cx1 as f32) as i32;
        if l_end < r_start {
            paint_span(&mut row[l_end as usize..r_start as usize], hy);
        }
        let mut paint_edge = |xs: std::ops::Range<i32>, cx: f32, sign: f32, r: f32, dy: f32| {
            let dy2 = dy * dy;
            for x in xs {
                let box_cov = axis_cov(bx0, bx1, x) * hy;
                let dx = sign * (x as f32 + 0.5 - cx);
                let cov = if dy > 0.0 && dx > 0.0 {
                    circle_cov(dx * dx + dy2, r).min(box_cov)
                } else {
                    box_cov
                };
                paint_px(&mut row[x as usize], cov);
            }
        };
        paint_edge(cx0..l_end, bx0 + lr, -1.0, lr, dy_l);
        paint_edge(r_start..cx1, bx1 - rr, 1.0, rr, dy_r);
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
    if [top_left, top_right, bottom_right, bottom_left].iter().all(|&r| r <= 0.0) {
        return draw(pixels);
    }
    let (width, height) = (pixels.width() as i32, pixels.height() as i32);
    let Some((cx0, cx1, cy0, cy1)) = clip_rect(pixels, 0, 0, width, height, round_out(clip)) else {
        return draw(pixels);
    };
    let (left, top) = (bounds.x as i32, bounds.y as i32);
    let right = ((bounds.x + bounds.width) as i32).saturating_sub(1);
    let bottom = ((bounds.y + bounds.height) as i32).saturating_sub(1);
    thread_local! {
        static SAVED: RefCell<Vec<(usize, f32, [u8; 4])>> = const { RefCell::new(Vec::new()) };
    }
    let mut old = SAVED.with_borrow_mut(std::mem::take);
    old.clear();
    let step = |o: i32, d: i32, n: i32| if d > 0 { o.saturating_add(n) } else { o.saturating_sub(n) };
    let data = pixels.data_mut().as_chunks_mut::<4>().0;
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
        let axis = |o: i32, d: i32, c0: i32, c1: i32| {
            if d > 0 {
                (c0.saturating_sub(o).max(0), c1.saturating_sub(o).clamp(0, side))
            } else {
                (o.saturating_sub(c1 - 1).max(0), o.saturating_sub(c0).saturating_add(1).clamp(0, side))
            }
        };
        let ((i0, i1), (j0, j1)) = (axis(ox, dx, cx0, cx1), axis(oy, dy, cy0, cy1));
        if i0 >= i1 || j0 >= j1 {
            continue;
        }
        for j in j0..j1 {
            let y = step(oy, dy, j);
            if y < cy0 || y >= cy1 {
                continue;
            }
            let b = radius - j as f32 - 0.5;
            let b2 = b * b;
            let row = y * width;
            for i in i0..i1 {
                let a = radius - i as f32 - 0.5;
                let cover = circle_cov(a * a + b2, radius);
                if cover >= 1.0 {
                    if a >= 0.5 {
                        break;
                    }
                    continue;
                }
                let x = step(ox, dx, i);
                if x < cx0 || x >= cx1 {
                    continue;
                }
                let at = (row + x) as usize;
                old.push((at, cover, data[at]));
            }
        }
    }
    draw(pixels);
    let data = pixels.data_mut().as_chunks_mut::<4>().0;
    for &(at, cover, saved) in &old {
        data[at] = if cover == 0.0 {
            saved
        } else {
            let inv = 1.0 - cover;
            std::array::from_fn(|k| {
                (f32::from(saved[k]) * inv + f32::from(data[at][k]) * cover).round() as u8
            })
        };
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
    let radius = <[f32; 4]>::from(quad.border.radius)
        .into_iter()
        .map(non_neg)
        .fold(0.0, f32::max);
    let (bounds, corner) = (quad.bounds * scale, radius * scale.scale_factor());
    let inner = |x: f32, y: f32| Rectangle {
        x: bounds.x + x + 1.0,
        y: bounds.y + y + 1.0,
        width: bounds.width - 2.0 * x - 2.0,
        height: bounds.height - 2.0 * y - 2.0,
    };
    matches!(background, Background::Color(color) if color.a >= 1.0 && color.a.is_finite())
        && (area.is_within(&inner(corner, 0.0)) || area.is_within(&inner(0.0, corner)))
}

pub(crate) fn draw_quad(
    quad: &Quad,
    background: &Background,
    scale: Transformation,
    pixels: &mut PixmapMut<'_>,
    clip: Rectangle,
) {
    let finite = |r: Rectangle| [r.x, r.y, r.width, r.height].into_iter().all(f32::is_finite);
    let b = quad.bounds;
    if !finite(b) || !(b.width > 0.0 && b.height > 0.0) {
        return;
    }
    let physical = b * scale;
    if !finite(physical) || !physical.expand(1.0).intersects(&clip) {
        return;
    }
    debug_assert_eq!(quad.shadow.color.a, 0.0, "Navify draws no widget shadows");
    let transform = into_transform(scale);
    let limit = b.width.min(b.height) / 2.0;
    let border = non_neg(quad.border.width).min(limit);
    let clear = matches!(background, Background::Color(color) if color.a == 0.0);
    if clear && border <= 0.0 {
        return;
    }
    let radii = <[f32; 4]>::from(quad.border.radius).map(non_neg);
    let corners = radii.map(|r| r.min(limit));
    let solid = matches!(background, Background::Color(_)) && corners == [0.0; 4];
    let flat = matches!(background, Background::Color(_)) && border <= 0.0;
    let s = scale.scale_factor();
    if let Background::Color(color) = background
        && flat
        && clip == round(clip)
    {
        let color = into_color(*color);
        if solid && physical == round(physical) {
            if let Some(area) = physical.intersection(&clip) {
                blend_fill(pixels, area, color);
            }
        } else {
            let phys_limit = physical.width.min(physical.height) / 2.0;
            fill_rounded(
                pixels,
                physical,
                corners.map(|r| (r * s).min(phys_limit)),
                color,
                clip,
            );
        }
        return;
    }
    let (area, near) = if solid && flat {
        let Some(area) = physical.intersection(&clip.expand(2.0)) else {
            return;
        };
        (area, area)
    } else {
        (physical, physical.expand(1.0))
    };
    let paint = |shader| Paint {
        shader,
        ..Default::default()
    };
    clipped(pixels, near, clip, |pixels| {
        if !clear {
            let shader = match background {
                Background::Color(color) => Some(Shader::SolidColor(into_color(*color))),
                Background::Gradient(Gradient::Linear(gradient)) => {
                    let (from, to) = gradient.angle.to_distance(&b);
                    let [from, to] = [from, to].map(|p| Point::from_xy(p.x, p.y));
                    let stops = gradient
                        .stops
                        .iter()
                        .flatten()
                        .map(|s| GradientStop::new(non_neg(s.offset).min(1.0), into_color(s.color)))
                        .collect();
                    LinearGradient::new(from, to, stops, SpreadMode::Pad, Transform::identity())
                }
            };
            if let Some(shader) = shader {
                if solid {
                    if let Background::Color(color) = background
                        && area == round(area)
                    {
                        blend_fill(pixels, area, into_color(*color));
                    } else if let Some(rect) =
                        Rect::from_xywh(area.x, area.y, area.width, area.height)
                    {
                        pixels.fill_rect(rect, &paint(shader), Transform::identity(), None);
                    }
                } else if let Some(path) = rounded_rectangle(b, corners) {
                    pixels.fill_path(&path, &paint(shader), FillRule::EvenOdd, transform, None);
                }
            }
        }
        if border > 0.0 {
            let bounds = b.shrink(border / 2.0);
            let limit = (bounds.width.min(bounds.height) / 2.0).max(0.0);
            let corners = radii.map(|r| (r - border / 2.0).clamp(0.0, limit));
            if let Some(path) = rounded_rectangle(bounds, corners) {
                let stroke = Stroke {
                    width: border,
                    ..Default::default()
                };
                let paint = paint(Shader::SolidColor(into_color(quad.border.color)));
                pixels.stroke_path(&path, &paint, &stroke, transform, None);
            }
        }
    });
}

// The frame has blue in the first byte and red in the third byte.
pub(crate) fn into_color(color: Color) -> tiny_skia::Color {
    let c = |v: f32| non_neg(v).min(1.0);
    tiny_skia::Color::from_rgba(c(color.b), c(color.g), c(color.r), c(color.a))
        .unwrap_or(tiny_skia::Color::TRANSPARENT)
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

pub(crate) fn rounded_rectangle(bounds: Rectangle, [tl, tr, br, bl]: [f32; 4]) -> Option<Path> {
    let (x, y) = (bounds.x, bounds.y);
    if !(bounds.width > 0.0 && bounds.height > 0.0) {
        return None;
    }
    if [tl, tr, br, bl] == [0.0; 4] {
        return Rect::from_xywh(x, y, bounds.width, bounds.height).map(PathBuilder::from_rect);
    }
    if [tr, br, bl] == [tl; 3] && tl == bounds.width / 2.0 && tl == bounds.height / 2.0 {
        return PathBuilder::from_circle(x + tl, y + tl, tl);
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
        path.line_to(cx - dx * r, cy - dy * r);
        if r > 0.0 {
            // The distance from the corner to the control points of a round arc.
            let near = r * 0.447_715_2;
            path.cubic_to(
                cx - dx * near,
                cy - dy * near,
                cx - dy * near,
                cy + dx * near,
                cx - dy * r,
                cy + dx * r,
            );
        }
    }
    path.close();
    path.finish()
}
