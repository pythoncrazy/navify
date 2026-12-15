use crate::core::renderer::Quad;
use crate::core::{Background, Color, Gradient, Rectangle, Transformation};

pub(crate) type Area = [i32; 4];

// The pixels of the area that are inside the bounds. Each edge is rounded
// alone, so each damage area gives the same edge.
pub(crate) fn meet([x0, y0, x1, y1]: Area, b: Rectangle) -> Area {
    let edge = |v: f32, lo: i32, hi: i32| {
        v.max(lo as f32).min(hi as f32).round() as i32
    };
    [
        edge(b.x, x0, x1),
        edge(b.y, y0, y1),
        edge(b.x + b.width, x0, x1),
        edge(b.y + b.height, y0, y1),
    ]
}

pub(crate) fn round_out(b: Rectangle) -> Area {
    [
        b.x.floor() as i32,
        b.y.floor() as i32,
        (b.x + b.width).ceil() as i32,
        (b.y + b.height).ceil() as i32,
    ]
}

pub(crate) fn rectangle([x0, y0, x1, y1]: Area) -> Rectangle {
    Rectangle {
        x: x0 as f32,
        y: y0 as f32,
        width: (x1 - x0) as f32,
        height: (y1 - y0) as f32,
    }
}

pub(crate) fn touches(a: Area, b: Area) -> bool {
    a[0].max(b[0]) < a[2].min(b[2]) && a[1].max(b[1]) < a[3].min(b[3])
}

pub(crate) fn inside(a: Area, b: Area) -> bool {
    a[0] >= b[0] && a[1] >= b[1] && a[2] <= b[2] && a[3] <= b[3]
}

// Draws without a mask and puts the pixels outside the clip area back. A
// partial redraw thus gives the same pixels as a full redraw.
pub(crate) fn clipped(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    bounds: Rectangle,
    clip: Area,
    draw: impl FnOnce(&mut tiny_skia::PixmapMut<'_>),
) {
    let bounds = round_out(bounds);
    if inside(bounds, clip) {
        return draw(pixels);
    }
    let width = pixels.width() as i32;
    let frame = [0, 0, width, pixels.height() as i32];
    let [x0, y0, x1, y1] = bounds;
    let [x0, x1] = [x0, x1].map(|x| x.clamp(frame[0], frame[2]));
    let [y0, y1] = [y0, y1].map(|y| y.clamp(frame[1], frame[3]));
    let spans = || {
        (y0..y1).flat_map(move |y| {
            let cut = match (clip[1]..clip[3]).contains(&y) {
                true => [clip[0], clip[2]].map(|x| x.clamp(x0, x1)),
                false => [x1; 2],
            };
            [(x0, cut[0]), (cut[1], x1)].map(|(a, b)| {
                (y * width + a) as usize * 4..(y * width + b) as usize * 4
            })
        })
    };
    let mut saved = Vec::new();
    spans().for_each(|s| saved.extend_from_slice(&pixels.data_mut()[s]));
    draw(pixels);
    let mut rest = &saved[..];
    for s in spans() {
        let (row, next) = rest.split_at(s.len());
        pixels.data_mut()[s].copy_from_slice(row);
        rest = next;
    }
}

// Draws an image and blends the old pixels back outside its round corners.
pub(crate) fn rounded(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    [x0, y0, x1, y1]: Area,
    radii: [f32; 4],
    draw: impl FnOnce(&mut tiny_skia::PixmapMut<'_>),
) {
    let (w, h) = (pixels.width() as i32, pixels.height() as i32);
    let mut old = Vec::new();
    for (n, r) in radii.into_iter().enumerate() {
        let side = r.ceil() as i32;
        for (i, j) in (0..side * side).map(|k| (k % side, k / side)) {
            let x = [x0 + i, x1 - 1 - i][usize::from(n == 1 || n == 2)];
            let y = [y0 + j, y1 - 1 - j][usize::from(n > 1)];
            let far = (r - i as f32 - 0.5).hypot(r - j as f32 - 0.5) - r;
            let cover = (0.5 - far).clamp(0.0, 1.0);
            if cover < 1.0 && (0..w).contains(&x) && (0..h).contains(&y) {
                let at = (y * w + x) as usize;
                old.push((at, cover, pixels.pixels_mut()[at]));
            }
        }
    }
    draw(pixels);
    for (at, cover, old) in old {
        let new = &mut pixels.data_mut()[at * 4..][..4];
        let old = [old.red(), old.green(), old.blue(), old.alpha()];
        for (new, old) in new.iter_mut().zip(old) {
            let mix = f32::from(old) * (1.0 - cover) + f32::from(*new) * cover;
            *new = mix.round() as u8;
        }
    }
}

impl super::Renderer {
    pub(crate) fn draw_quad(
        quad: &Quad,
        background: &Background,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip: Area,
    ) {
        let physical_bounds = quad.bounds * transformation;

        if !touches(round_out(physical_bounds.expand(1.0)), clip) {
            return;
        }

        let transform = into_transform(transformation);

        let limit = quad.bounds.width.min(quad.bounds.height) / 2.;
        let border_width = quad.border.width.min(limit);
        let radii = <[f32; 4]>::from(quad.border.radius);
        let fill_border_radius = radii.map(|r| r.min(limit));

        let flat = fill_border_radius == [0.0; 4];
        let solid = matches!(background, Background::Color(_)) && flat;

        debug_assert_eq!(
            quad.shadow.color.a, 0.0,
            "Navify draws no widget shadows"
        );

        let color = |c| tiny_skia::Shader::SolidColor(into_color(c));
        let shader = match background {
            Background::Color(c) if c.a == 0.0 => None,
            Background::Color(c) => Some(color(*c)),
            Background::Gradient(Gradient::Linear(g)) => {
                use tiny_skia::{
                    GradientStop, LinearGradient, Point, SpreadMode, Transform,
                };
                let (a, b) = g.angle.to_distance(&quad.bounds);
                let mut stops: Vec<_> = g
                    .stops
                    .iter()
                    .flatten()
                    .map(|s| GradientStop::new(s.offset, into_color(s.color)))
                    .collect();
                if stops.is_empty() {
                    stops.push(GradientStop::new(0., tiny_skia::Color::BLACK));
                }
                Some(
                    LinearGradient::new(
                        Point::from_xy(a.x, a.y),
                        Point::from_xy(b.x, b.y),
                        stops,
                        SpreadMode::Pad,
                        Transform::identity(),
                    )
                    .expect("Create linear gradient"),
                )
            }
        };
        let paint = shader.map(|shader| tiny_skia::Paint {
            shader,
            anti_alias: true,
            ..Default::default()
        });
        // A flat quad with one color and no border is drawn only near the clip
        // area. The margin keeps the edges of the cut outside the clip area.
        let near = [clip[0] - 2, clip[1] - 2, clip[2] + 2, clip[3] + 2];
        let drawn = match solid && border_width <= 0.0 {
            true => physical_bounds.intersection(&rectangle(near)),
            false => Some(physical_bounds),
        };
        let Some(drawn) = drawn else {
            return;
        };
        // The smooth edge of a path can go past the bounds by a fraction of a
        // pixel.
        clipped(pixels, drawn.expand(1.0), clip, |pixels| {
            if solid {
                let rect = tiny_skia::Rect::from_xywh(
                    drawn.x,
                    drawn.y,
                    drawn.width,
                    drawn.height,
                );
                if let Some((rect, paint)) = rect.zip(paint.as_ref()) {
                    let identity = tiny_skia::Transform::identity();
                    pixels.fill_rect(rect, paint, identity, None);
                }
            } else if let Some(paint) = &paint {
                pixels.fill_path(
                    &rounded_rectangle(quad.bounds, fill_border_radius),
                    paint,
                    tiny_skia::FillRule::EvenOdd,
                    transform,
                    None,
                );
            }

            if border_width > 0.0 {
                let inset = border_width / 2.;
                let border_bounds = quad.bounds.shrink(inset);
                let is_simple_border =
                    radii.iter().all(|&r| r == 0. || r > inset);
                let limit = border_bounds.width.min(border_bounds.height) / 2.;
                let border_radius = radii.map(|r| (r - inset).clamp(0., limit));

                let paint = tiny_skia::Paint {
                    shader: color(quad.border.color),
                    anti_alias: true,
                    ..tiny_skia::Paint::default()
                };
                let stroke = tiny_skia::Stroke {
                    width: border_width,
                    ..tiny_skia::Stroke::default()
                };

                // Stroking a path works well in this case
                if is_simple_border {
                    let border_path =
                        rounded_rectangle(border_bounds, border_radius);

                    pixels.stroke_path(
                        &border_path,
                        &paint,
                        &stroke,
                        transform,
                        None,
                    );
                } else {
                    // Draw corners that have too small border radii as having no border radius,
                    // but mask them with the rounded rectangle with the correct border radius.
                    let (w, h) = (
                        (quad.bounds.width as u32).max(1),
                        (quad.bounds.height as u32).max(1),
                    );
                    let Some(mut temp_pixmap) = tiny_skia::Pixmap::new(w, h)
                    else {
                        return;
                    };

                    let mut quad_mask = tiny_skia::Mask::new(w, h)
                        .expect("valid pixmap dimensions");

                    let zero_bounds = Rectangle::with_size(quad.bounds.size());
                    let path =
                        rounded_rectangle(zero_bounds, fill_border_radius);

                    quad_mask.fill_path(
                        &path,
                        tiny_skia::FillRule::EvenOdd,
                        true,
                        transform,
                    );
                    let path_bounds = zero_bounds.shrink(inset);

                    let border_radius_path =
                        rounded_rectangle(path_bounds, border_radius);

                    temp_pixmap.stroke_path(
                        &border_radius_path,
                        &paint,
                        &stroke,
                        transform,
                        Some(&quad_mask),
                    );

                    pixels.draw_pixmap(
                        quad.bounds.x as i32,
                        quad.bounds.y as i32,
                        temp_pixmap.as_ref(),
                        &tiny_skia::PixmapPaint::default(),
                        transform,
                        None,
                    );
                }
            }
        });
    }
}

pub fn into_color(color: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba(color.b, color.g, color.r, color.a)
        .expect("Convert color from iced to tiny_skia")
}

pub(crate) fn into_transform(
    transformation: Transformation,
) -> tiny_skia::Transform {
    let translation = transformation.translation();

    tiny_skia::Transform {
        sx: transformation.scale_factor(),
        kx: 0.0,
        ky: 0.0,
        sy: transformation.scale_factor(),
        tx: translation.x,
        ty: translation.y,
    }
}

fn rounded_rectangle(bounds: Rectangle, radii: [f32; 4]) -> tiny_skia::Path {
    let Rectangle {
        x,
        y,
        width,
        height,
    } = bounds;
    if radii == [0.0; 4] {
        let rect = tiny_skia::Rect::from_xywh(x, y, width, height)
            .expect("Build quad rectangle");
        return tiny_skia::PathBuilder::from_rect(rect);
    }
    let [tl, tr, br, bl] = radii;
    if radii == [tl; 4] && tl == width / 2.0 && tl == height / 2.0 {
        return tiny_skia::PathBuilder::from_circle(x + tl, y + tl, tl)
            .expect("Build circle path");
    }
    let (right, bottom) = (x + width, y + height);
    let mut path = tiny_skia::PathBuilder::new();
    path.move_to(x + tl, y);
    for (cx, cy, dx, dy, r) in [
        (right, y, 1.0, 0.0, tr),
        (right, bottom, 0.0, 1.0, br),
        (x, bottom, -1.0, 0.0, bl),
        (x, y, 0.0, -1.0, tl),
    ] {
        let (x0, y0) = (cx - dx * r, cy - dy * r);
        let (x1, y1) = (cx - dy * r, cy + dx * r);
        if path.last_point() != Some(tiny_skia::Point::from_xy(x0, y0)) {
            path.line_to(x0, y0);
        }
        if r <= 0.0 {
            continue;
        }
        let corner = kurbo::SvgArc {
            from: (x0 as f64, y0 as f64).into(),
            to: (x1 as f64, y1 as f64).into(),
            radii: (r as f64, r as f64).into(),
            x_rotation: 0.0,
            large_arc: false,
            sweep: true,
        };
        if let Some(arc) = kurbo::Arc::from_svg_arc(&corner) {
            arc.to_cubic_beziers(0.1, |a, b, p| {
                path.cubic_to(
                    a.x as f32, a.y as f32, b.x as f32, b.y as f32, p.x as f32,
                    p.y as f32,
                );
            });
        } else {
            path.line_to(x1, y1);
        }
    }
    path.finish().expect("Build rounded rectangle path")
}
