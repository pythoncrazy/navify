use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::Instant;

use crate::core::renderer::Quad;
use crate::core::{Background, Color, Gradient, Rectangle, Transformation};
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, PixmapMut, Point, Shader,
    SpreadMode, Stroke, Transform,
};
use wide::{u8x16, u16x8};

pub(crate) fn edges(b: Rectangle, lo: fn(f32) -> f32, hi: fn(f32) -> f32) -> Rectangle {
    let (x, y) = (lo(b.x), lo(b.y));
    Rectangle::new(
        (x, y).into(),
        (hi(b.x + b.width) - x, hi(b.y + b.height) - y).into(),
    )
}

pub(crate) fn round(b: Rectangle) -> Rectangle {
    edges(b, f32::round, f32::round)
}

pub(crate) fn round_out(b: Rectangle) -> Rectangle {
    edges(b, f32::floor, f32::ceil)
}

pub(crate) fn now_sec() -> u32 {
    static START: OnceLock<Instant> = OnceLock::new();
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_secs()
        .min(u64::from(u32::MAX)) as u32
}

pub(crate) fn clipped(
    pixels: &mut PixmapMut<'_>,
    bounds: Rectangle,
    clip: Rectangle,
    draw: impl FnOnce(&mut PixmapMut<'_>),
) {
    let b = round_out(bounds);
    let (w, h) = (pixels.width() as usize, pixels.height() as usize);
    let clamp = |a: f32, len: f32, lo: usize, hi: usize| {
        [a, a + len].map(|v| v.clamp(lo as f32, hi as f32) as usize)
    };
    let [left, right] = clamp(b.x, b.width, 0, w);
    let [top, bottom] = clamp(b.y, b.height, 0, h);
    if left >= right || top >= bottom {
        return draw(pixels);
    }
    let [cx0, cx1] = clamp(clip.x, clip.width, left, right);
    let [cy0, cy1] = clamp(clip.y, clip.height, top, bottom);
    let (cx1, cy1) = (cx1.max(cx0), cy1.max(cy0));
    if (left, right, top, bottom) == (cx0, cx1, cy0, cy1) {
        return draw(pixels);
    }
    let strips = || {
        (top..cy0)
            .chain(cy1..bottom)
            .map(|y| (y, left, right))
            .chain((cy0..cy1).flat_map(|y| [(y, left, cx0), (y, cx1, right)]))
            .filter(|&(_, a, b)| a < b)
            .map(|(y, a, b)| (y * w + a) * 4..(y * w + b) * 4)
    };
    let mut saved = Vec::with_capacity(strips().map(|s| s.len()).sum());
    let data = pixels.data_mut();
    for span in strips() {
        saved.extend_from_slice(&data[span]);
    }
    draw(pixels);
    let (mut rest, data) = (&saved[..], pixels.data_mut());
    for span in strips() {
        let (row, next) = rest.split_at(span.len());
        data[span].copy_from_slice(row);
        rest = next;
    }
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
    (x, y): (i32, i32),
    (iw, ih): (i32, i32),
    opacity: f32,
    clip: Rectangle,
) -> Option<(u32, i32, i32, i32, i32)> {
    let scale = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
    if scale == 0 || iw <= 0 || ih <= 0 {
        return None;
    }
    let axis = |o: i32, len: i32, max: i32, c: f32, clen: f32| {
        (
            o.max(0).max(c as i32),
            o.saturating_add(len).min(max).min((c + clen) as i32),
        )
    };
    let (x0, x1) = axis(x, iw, pixels.width() as i32, clip.x, clip.width);
    let (y0, y1) = axis(y, ih, pixels.height() as i32, clip.y, clip.height);
    (x0 < x1 && y0 < y1).then_some((scale, x0, x1, y0, y1))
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

#[inline(always)]
pub(crate) fn scale_alpha(px: [u8; 4], cov: f32) -> [u8; 4] {
    if cov >= 1.0 {
        return px;
    }
    let k = (cov * 255.0).round() as u32;
    px.map(|v| ((u32::from(v) * k + 127) / 255) as u8)
}

fn non_neg(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

fn blend_span(span: &mut [u8], px: [u8; 4]) {
    let keep = 255 - u32::from(px[3]);
    let [p0, p1, p2, p3] = px.map(u16::from);
    let src_v = u16x8::from([p0, p1, p2, p3, p0, p1, p2, p3]);
    let (keep_v, c255) = (u16x8::splat(keep as u16), u16x8::splat(255));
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

pub(crate) fn paint_rect(
    pixels: &mut PixmapMut<'_>,
    area: Rectangle,
    color: tiny_skia::Color,
    blend: bool,
) {
    let width = pixels.width() as usize;
    let [left, right] = [area.x, area.x + area.width].map(|x| x.clamp(0.0, width as f32) as usize);
    let [top, bottom] =
        [area.y, area.y + area.height].map(|y| y.clamp(0.0, pixels.height() as f32) as usize);
    let px: [u8; 4] = bytemuck::cast(color.premultiply().to_color_u8());
    if left >= right || top >= bottom || (blend && px[3] == 0) {
        return;
    }
    let (opaque, l, r, stride) = (!blend || px[3] == 255, left * 4, right * 4, width * 4);
    let data = pixels.data_mut();
    if left == 0 && right == width {
        (if opaque { fill_span } else { blend_span })(&mut data[top * stride..bottom * stride], px);
    } else if opaque {
        let first = top * stride;
        fill_span(&mut data[first + l..first + r], px);
        if bottom > top + 1 {
            let (head, rest) = data.split_at_mut((top + 1) * stride);
            let src = &head[first + l..first + r];
            for row in rest.chunks_exact_mut(stride).take(bottom - top - 1) {
                row[l..r].copy_from_slice(src);
            }
        }
    } else {
        for y in top..bottom {
            blend_span(&mut data[y * stride + l..y * stride + r], px);
        }
    }
}

fn fill_rounded(
    pixels: &mut PixmapMut<'_>,
    b: Rectangle,
    [tl, tr, br, bl]: [f32; 4],
    color: tiny_skia::Color,
    clip: Rectangle,
) {
    let px: [u8; 4] = bytemuck::cast(color.premultiply().to_color_u8());
    let (pw, ph) = (pixels.width() as i32, pixels.height() as i32);
    let Some((_, cx0, cx1, cy0, cy1)) = (px[3] > 0)
        .then(|| round_out(b).intersection(&round_out(clip)))
        .flatten()
        .and_then(|a| clip_rect(pixels, (0, 0), (pw, ph), 1.0, a))
    else {
        return;
    };
    let (bx0, by0, bx1, by1) = (b.x, b.y, b.x + b.width, b.y + b.height);
    let axis = |lo: f32, hi: f32, p: i32| {
        ((hi - p as f32).min(1.0) - (lo - p as f32).max(0.0)).clamp(0.0, 1.0)
    };
    let clamp_x = |v: f32, lo: i32| v.clamp(lo as f32, cx1 as f32) as i32;
    let width = pw as usize;
    let data = pixels.data_mut().as_chunks_mut::<4>().0;
    for y in cy0..cy1 {
        let hy = axis(by0, by1, y);
        if hy <= 0.0 {
            continue;
        }
        let row = &mut data[y as usize * width..(y as usize + 1) * width];
        let py = y as f32 + 0.5;
        let corner = |top_r: f32, bot_r: f32| match () {
            _ if py < by0 + top_r => (top_r, by0 + top_r - py),
            _ if py > by1 - bot_r => (bot_r, py - (by1 - bot_r)),
            _ => (0.0, 0.0),
        };
        let ((lr, dy_l), (rr, dy_r)) = (corner(tl, bl), corner(tr, br));
        let l_end = clamp_x((bx0 + lr - 0.5).ceil().max(bx0.ceil()), cx0);
        let r_start = clamp_x((bx1 - rr + 0.5).floor().min(bx1.floor()), l_end);
        if l_end < r_start {
            let c = scale_alpha(px, hy);
            let span = bytemuck::cast_slice_mut(&mut row[l_end as usize..r_start as usize]);
            if c[3] == 255 {
                fill_span(span, c);
            } else if c[3] > 0 {
                blend_span(span, c);
            }
        }
        for (xs, cx, sign, r, dy) in [
            (cx0..l_end, bx0 + lr, -1.0, lr, dy_l),
            (r_start..cx1, bx1 - rr, 1.0, rr, dy_r),
        ] {
            let dy2 = dy * dy;
            for x in xs {
                let box_cov = axis(bx0, bx1, x) * hy;
                let dx = sign * (x as f32 + 0.5 - cx);
                let cov = if dy > 0.0 && dx > 0.0 {
                    circle_cov(dx * dx + dy2, r).min(box_cov)
                } else {
                    box_cov
                };
                if cov > 0.0 {
                    blend_over(&mut row[x as usize], scale_alpha(px, cov), 256);
                }
            }
        }
    }
}

pub(crate) fn rounded(
    pixels: &mut PixmapMut<'_>,
    bounds: Rectangle,
    [tl, tr, br, bl]: [f32; 4],
    clip: Rectangle,
    draw: impl FnOnce(&mut PixmapMut<'_>),
) {
    if [tl, tr, br, bl].iter().all(|&r| r <= 0.0) {
        return draw(pixels);
    }
    let (w, h) = (pixels.width() as i32, pixels.height() as i32);
    let Some((_, cx0, cx1, cy0, cy1)) = clip_rect(pixels, (0, 0), (w, h), 1.0, round_out(clip))
    else {
        return draw(pixels);
    };
    let [cx0, cx1, cy0, cy1] = [cx0, cx1, cy0, cy1].map(i64::from);
    let (left, top) = (bounds.x as i32 as i64, bounds.y as i32 as i64);
    let right = ((bounds.x + bounds.width) as i32).saturating_sub(1) as i64;
    let bottom = ((bounds.y + bounds.height) as i32).saturating_sub(1) as i64;
    thread_local! {
        static SAVED: RefCell<Vec<(usize, f32, [u8; 4])>> = const { RefCell::new(Vec::new()) };
    }
    let mut old = SAVED.with_borrow_mut(std::mem::take);
    old.clear();
    let data = pixels.data_mut().as_chunks_mut::<4>().0;
    for (r, ox, oy, dx, dy) in [
        (tl, left, top, 1, 1),
        (tr, right, top, -1, 1),
        (br, right, bottom, -1, -1),
        (bl, left, bottom, 1, -1),
    ] {
        let side = (r.max(0.0).ceil() as i32) as i64;
        let span = |o: i64, d: i64, c0: i64, c1: i64| {
            let (lo, hi) = if d > 0 {
                (c0 - o, c1 - o)
            } else {
                (o - c1 + 1, o - c0 + 1)
            };
            lo.clamp(0, side)..hi.clamp(0, side)
        };
        let xs = span(ox, dx, cx0, cx1);
        for j in span(oy, dy, cy0, cy1) {
            let b2 = (r - j as f32 - 0.5).powi(2);
            let row = (oy + dy * j) * i64::from(w);
            for i in xs.clone() {
                let a = r - i as f32 - 0.5;
                let cov = circle_cov(a * a + b2, r);
                if cov >= 1.0 {
                    if a >= 0.5 {
                        break;
                    }
                    continue;
                }
                let at = (row + ox + dx * i) as usize;
                old.push((at, cov, data[at]));
            }
        }
    }
    draw(pixels);
    let data = pixels.data_mut().as_chunks_mut::<4>().0;
    for &(at, cov, saved) in &old {
        if cov == 0.0 {
            data[at] = saved;
            continue;
        }
        data[at] = std::array::from_fn(|k| {
            (f32::from(saved[k]) * (1.0 - cov) + f32::from(data[at][k]) * cov).round() as u8
        });
    }
    old.clear();
    if old.capacity() <= 4096 {
        SAVED.with_borrow_mut(|slot| {
            if slot.capacity() < old.capacity() {
                *slot = old
            }
        });
    }
}

pub(crate) fn covers(quad: &Quad, bg: &Background, scale: Transformation, area: Rectangle) -> bool {
    let r = <[f32; 4]>::from(quad.border.radius)
        .into_iter()
        .map(non_neg)
        .fold(0.0, f32::max);
    let (b, c) = (quad.bounds * scale, r * scale.scale_factor());
    let inner = |x, y| {
        Rectangle::new(
            (b.x + x + 1.0, b.y + y + 1.0).into(),
            (b.width - 2.0 * x - 2.0, b.height - 2.0 * y - 2.0).into(),
        )
    };
    matches!(bg, Background::Color(col) if col.a >= 1.0 && col.a.is_finite())
        && (area.is_within(&inner(c, 0.0)) || area.is_within(&inner(0.0, c)))
}

pub(crate) fn draw_quad(
    quad: &Quad,
    background: &Background,
    scale: Transformation,
    pixels: &mut PixmapMut<'_>,
    clip: Rectangle,
) {
    let ok = |r: Rectangle| {
        [r.x, r.y, r.width, r.height]
            .into_iter()
            .all(f32::is_finite)
    };
    let b = quad.bounds;
    let phys = b * scale;
    if !ok(b)
        || !(b.width > 0.0 && b.height > 0.0)
        || !ok(phys)
        || !phys.expand(1.0).intersects(&clip)
    {
        return;
    }
    debug_assert_eq!(quad.shadow.color.a, 0.0, "Navify draws no widget shadows");
    let limit = b.width.min(b.height) / 2.0;
    let border = non_neg(quad.border.width).min(limit);
    let clear = matches!(background, Background::Color(c) if c.a == 0.0);
    if clear && border <= 0.0 {
        return;
    }
    let radii = <[f32; 4]>::from(quad.border.radius).map(non_neg);
    let corners = radii.map(|r| r.min(limit));
    let s = scale.scale_factor();
    if let Background::Color(color) = background {
        if !clear {
            let color = into_color(*color);
            if corners == [0.0; 4] && phys == round(phys) {
                if let Some(area) = phys.intersection(&clip) {
                    paint_rect(pixels, area, color, true);
                }
            } else {
                let lim = phys.width.min(phys.height) / 2.0;
                fill_rounded(pixels, phys, corners.map(|r| (r * s).min(lim)), color, clip);
            }
        }
        if border <= 0.0 {
            return;
        }
    }
    let tf = into_transform(scale);
    let paint = |shader| Paint {
        shader,
        ..Default::default()
    };
    clipped(pixels, phys.expand(1.0), clip, |pixels| {
        if let Background::Gradient(Gradient::Linear(g)) = background {
            let (from, to) = g.angle.to_distance(&b);
            let [from, to] = [from, to].map(|p| Point::from_xy(p.x, p.y));
            let stops = g
                .stops
                .iter()
                .flatten()
                .map(|s| GradientStop::new(non_neg(s.offset).min(1.0), into_color(s.color)))
                .collect();
            if let Some(sh) =
                LinearGradient::new(from, to, stops, SpreadMode::Pad, Transform::identity())
                && let Some(path) = rounded_rectangle(b, corners)
            {
                pixels.fill_path(&path, &paint(sh), FillRule::EvenOdd, tf, None);
            }
        }
        if border > 0.0 {
            let bounds = b.shrink(border / 2.0);
            let lim = (bounds.width.min(bounds.height) / 2.0).max(0.0);
            if let Some(path) =
                rounded_rectangle(bounds, radii.map(|r| (r - border / 2.0).clamp(0.0, lim)))
            {
                let stroke = Stroke {
                    width: border,
                    ..Default::default()
                };
                let paint = paint(Shader::SolidColor(into_color(quad.border.color)));
                pixels.stroke_path(&path, &paint, &stroke, tf, None);
            }
        }
    });
}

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

pub(crate) fn into_transform(tf: Transformation) -> Transform {
    let (s, t) = (tf.scale_factor(), tf.translation());
    Transform::from_row(s, 0.0, 0.0, s, t.x, t.y)
}

pub(crate) fn rounded_rectangle(b: Rectangle, [tl, tr, br, bl]: [f32; 4]) -> Option<Path> {
    if !(b.width > 0.0 && b.height > 0.0) {
        return None;
    }
    let (x, y, right, bottom) = (b.x, b.y, b.x + b.width, b.y + b.height);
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
            let n = r * 0.447_715_2;
            path.cubic_to(
                cx - dx * n,
                cy - dy * n,
                cx - dy * n,
                cy + dx * n,
                cx - dy * r,
                cy + dx * r,
            );
        }
    }
    path.close();
    path.finish()
}
