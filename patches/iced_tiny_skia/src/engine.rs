use crate::core::renderer::Quad;
use crate::core::{
    Background, Color, Gradient, Rectangle, Size, Transformation,
};
use crate::graphics::Image;
use crate::text;

#[derive(Debug, Default)]
pub struct Engine {
    pub(crate) text_pipeline: text::Pipeline,

    #[cfg(feature = "image")]
    pub(crate) raster_pipeline: crate::raster::Pipeline,
}

impl Engine {
    pub fn draw_quad(
        &mut self,
        quad: &Quad,
        background: &Background,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut tiny_skia::Mask,
        clip_bounds: Rectangle,
    ) {
        let physical_bounds = quad.bounds * transformation;

        if !clip_bounds.intersects(&physical_bounds) {
            return;
        }

        let crosses = !physical_bounds.is_within(&clip_bounds);

        let transform = into_transform(transformation);

        let limit = quad.bounds.width.min(quad.bounds.height) / 2.;
        let border_width = quad.border.width.min(limit);
        let radii = <[f32; 4]>::from(quad.border.radius);
        let fill_border_radius = radii.map(|r| r.min(limit));

        let path = || rounded_rectangle(quad.bounds, fill_border_radius);

        // A flat quad with one color and no border is cut to the clip bounds,
        // so it needs no clip mask.
        let flat = fill_border_radius == [0.0; 4];
        let solid = matches!(background, Background::Color(_)) && flat;
        let clip_mask = (crosses && (!solid || border_width > 0.0))
            .then(|| clip(clip_mask, clip_bounds));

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
        if let Some(shader) = shader {
            let paint = tiny_skia::Paint {
                shader,
                anti_alias: true,
                ..Default::default()
            };
            if solid {
                let cut = if crosses {
                    physical_bounds.intersection(&snap(clip_bounds))
                } else {
                    Some(physical_bounds)
                };
                if let Some(r) = cut.and_then(|r| {
                    tiny_skia::Rect::from_xywh(r.x, r.y, r.width, r.height)
                }) {
                    pixels.fill_rect(
                        r,
                        &paint,
                        tiny_skia::Transform::identity(),
                        clip_mask,
                    );
                }
            } else {
                pixels.fill_path(
                    &path(),
                    &paint,
                    tiny_skia::FillRule::EvenOdd,
                    transform,
                    clip_mask,
                );
            }
        }

        if border_width > 0.0 {
            let inset = border_width / 2.;
            let border_bounds = quad.bounds.shrink(inset);
            let is_simple_border = radii.iter().all(|&r| r == 0. || r > inset);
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
                    clip_mask,
                );
            } else {
                // Draw corners that have too small border radii as having no border radius,
                // but mask them with the rounded rectangle with the correct border radius.
                let mut temp_pixmap = tiny_skia::Pixmap::new(
                    quad.bounds.width as u32,
                    quad.bounds.height as u32,
                )
                .unwrap();

                let mut quad_mask = tiny_skia::Mask::new(
                    quad.bounds.width as u32,
                    quad.bounds.height as u32,
                )
                .unwrap();

                let zero_bounds = Rectangle::with_size(quad.bounds.size());
                let path = rounded_rectangle(zero_bounds, fill_border_radius);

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
                    clip_mask,
                );
            }
        }
    }

    pub fn draw_image(
        &mut self,
        image: &Image,
        _transformation: Transformation,
        _pixels: &mut tiny_skia::PixmapMut<'_>,
        _clip_mask: &mut tiny_skia::Mask,
        _clip_bounds: Rectangle,
    ) {
        match image {
            #[cfg(feature = "image")]
            Image::Raster { image, bounds, .. } => {
                let physical_bounds = *bounds * _transformation;

                if !_clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&_clip_bounds))
                    .then_some((_clip_mask, _clip_bounds));

                let center = physical_bounds.center();
                let radians = f32::from(image.rotation);

                let transform = into_transform(_transformation).post_rotate_at(
                    radians.to_degrees(),
                    center.x,
                    center.y,
                );

                self.raster_pipeline.draw(
                    &image.handle,
                    image.filter_method,
                    *bounds,
                    image.opacity,
                    _pixels,
                    transform,
                    clip_mask,
                );
            }
            #[cfg(not(feature = "image"))]
            Image::Raster { .. } => {
                log::warn!(
                    "Unsupported primitive in `iced_tiny_skia`: {image:?}",
                );
            }
            Image::Vector { .. } => {
                unreachable!("only raster images enter the layer")
            }
        }
    }

    pub fn trim(&mut self) {
        self.text_pipeline.trim_cache();

        #[cfg(feature = "image")]
        self.raster_pipeline.trim_cache();
    }
}

pub fn into_color(color: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba(color.b, color.g, color.r, color.a)
        .expect("Convert color from iced to tiny_skia")
}

fn into_transform(transformation: Transformation) -> tiny_skia::Transform {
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

thread_local! {
    pub static MASK: std::cell::Cell<Option<Rectangle>> = const { std::cell::Cell::new(None) };
}

// The pixels whose centers are inside the bounds, as the clip mask has them.
pub(crate) fn snap(bounds: Rectangle) -> Rectangle {
    let [x0, y0, x1, y1] = area(bounds).map(|v| v as f32);
    Rectangle::new(crate::core::Point::new(x0, y0), Size::new(x1 - x0, y1 - y0))
}

pub(crate) fn area(bounds: Rectangle) -> [i32; 4] {
    let (x1, y1) = (bounds.x + bounds.width, bounds.y + bounds.height);
    [bounds.x, bounds.y, x1, y1].map(|v| v.round() as i32)
}

pub(crate) fn clip(
    mask: &mut tiny_skia::Mask,
    bounds: Rectangle,
) -> &tiny_skia::Mask {
    let old = MASK.replace(Some(bounds));
    if old != Some(bounds) {
        let (w, h) = (mask.width() as usize, mask.height() as usize);
        let mut fill = |r, value| {
            let [x0, y0, x1, y1] = area(r).map(|n| n.max(0) as usize);
            let data = mask.data_mut();
            for y in y0..y1.min(h) {
                data[y * w + x0.min(w)..y * w + x1.min(w)].fill(value);
            }
        };
        if let Some(old) = old {
            fill(old, 0);
        }
        fill(bounds, 255);
    }
    mask
}
